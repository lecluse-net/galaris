use std::collections::BTreeMap;

use axum::{
    Extension, Json, Router,
    extract::{
        Path, State,
        rejection::JsonRejection,
    },
    http::{HeaderMap, StatusCode},
    routing::put,
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};

use super::{Actor, PROFILE_COLUMNS, Profile, UserAccessObserver, normalized_email, notify_access_changed, password, sessions};
use crate::core::{
    store::Invalidation,
    http::{ApiError, AppState},
    params::{self, ALLOW_USER_REGISTRATION},
};

#[derive(Clone, Copy)]
pub struct AccountHooks {
    pub project_access: fn(&mut PgConnection, i32, bool) -> BoxFuture<'_, Result<(), sqlx::Error>>,
    pub notify_initial_teams: fn(&mut PgConnection) -> BoxFuture<'_, Result<(), sqlx::Error>>,
    pub settings: &'static [(&'static str, SettingsWriter)],
}

type SettingsWriter = for<'a> fn(
    &'a mut PgConnection,
    i32,
    Value,
    &'a HeaderMap,
) -> BoxFuture<'a, Result<(), ApiError>>;

impl AccountHooks {
    pub async fn write_settings(
        self,
        db: &mut PgConnection,
        id: i32,
        settings: BTreeMap<String, Value>,
        headers: &HeaderMap,
    ) -> Result<(), ApiError> {
        for (section, values) in settings {
            let write = self
                .settings
                .iter()
                .find(|(name, _)| *name == section)
                .map(|(_, write)| write)
                .ok_or_else(|| bad_request(format!("Unknown user settings section: {section}")))?;
            write(db, id, values, headers).await?;
        }
        Ok(())
    }
}

/// The status endpoint and both registration checks use the same live policy.
/// After the bootstrap lock the caller must read a new statement snapshot.
pub async fn registration_policy(
    db: impl PgExecutor<'_>,
) -> Result<super::RegistrationStatus, sqlx::Error> {
    let (initial_admin_required, signup): (bool, Option<String>) = sqlx::query_as(
        "SELECT NOT EXISTS(SELECT FROM public.users),
                (SELECT value FROM public.params WHERE name=$1)",
    )
    .bind(ALLOW_USER_REGISTRATION)
    .fetch_one(db)
    .await?;
    let registration_open = initial_admin_required || signup.is_some_and(|value| {
        matches!(value.to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on" | "y" | "t")
    });
    Ok(super::RegistrationStatus { initial_admin_required, registration_open })
}

pub async fn lock_registration(db: &mut PgConnection) -> Result<super::RegistrationStatus, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(20042655670611::bigint)")
        .execute(&mut *db)
        .await?;
    lock_sharing(db).await?;
    registration_policy(db).await
}

/// Runtime tools can already hold Agent locks. Do not invert the normal
/// sharing-before-agent ordering by waiting here for a membership writer.
pub async fn try_lock_sharing(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(1195656264,0)")
        .fetch_one(db)
        .await
}

pub async fn lock_sharing(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(1195656264, 0)")
        .execute(db)
        .await?;
    Ok(())
}

/// Protect the current sharing projection without serializing readers.
pub async fn lock_sharing_read(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared(1195656264, 0)")
        .execute(db)
        .await?;
    Ok(())
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    En,
    Fr,
    Zh,
}

impl Language {
    pub(super) fn preference(value: Option<&str>) -> Option<Self> {
        match value?
            .trim()
            .split('-')
            .next()?
            .to_ascii_lowercase()
            .as_str()
        {
            "en" => Some(Self::En),
            "fr" => Some(Self::Fr),
            "zh" => Some(Self::Zh),
            _ => None,
        }
    }

    pub(super) fn code(&self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Fr => "fr",
            Self::Zh => "zh",
        }
    }
}

pub async fn message_language(
    pool: &PgPool,
    preference: Option<&str>,
) -> Result<Language, ApiError> {
    if let Some(language) = Language::preference(preference) {
        return Ok(language);
    }
    let default = params::stored_value(pool, "DEFAULT_LANGUAGE").await?;
    Ok(Language::preference(default.as_deref()).unwrap_or(Language::En))
}

pub fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
pub fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}
pub(super) fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "User not found")
}

pub fn input<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(body)| body)
        .map_err(|_| invalid("Invalid user request"))
}

pub fn email(value: &str) -> Result<String, ApiError> {
    normalized_email(value).ok_or_else(|| invalid("Invalid email address"))
}

pub fn validate_name(value: Option<&str>) -> Result<(), ApiError> {
    if value.is_some_and(|name| name.chars().count() > 100 || name.contains('\0')) {
        return Err(invalid("Display name must contain at most 100 characters"));
    }
    Ok(())
}

fn write_error(error: sqlx::Error) -> ApiError {
    if let Some(error) = error.as_database_error() {
        if error.constraint() == Some("ix_users_email") {
            return bad_request("This email address is already in use");
        }
        if error.is_foreign_key_violation() {
            return ApiError::new(
                StatusCode::CONFLICT,
                "The account is still referenced by other resources",
            );
        }
    }
    error.into()
}

pub async fn insert(
    db: &mut PgConnection,
    email: &str,
    name: Option<&str>,
    language: Option<&Language>,
    hash: &str,
    active: bool,
    invited: bool,
) -> Result<Profile, ApiError> {
    let sql = format!(
        "INSERT INTO users (email, display_name, language, hashed_password, is_active, invitation_pending) VALUES ($1,$2,$3,$4,$5,$6) RETURNING {PROFILE_COLUMNS}"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(email)
        .bind(name)
        .bind(language.map(Language::code))
        .bind(hash)
        .bind(active)
        .bind(invited)
        .fetch_one(db)
        .await
        .map_err(write_error)
}


/// Called inside the profile transaction before an account is deactivated.
#[derive(Clone, Copy)]
pub struct ProfileGuard(pub for<'a> fn(
    &'a mut PgConnection, i32, &'a HeaderMap,
) -> BoxFuture<'a, Result<(), ApiError>>);

pub type CheckWrite = for<'a, 'tx> fn(
    &'a mut Transaction<'tx, Postgres>, &'a Actor, &'a HeaderMap,
) -> BoxFuture<'a, Result<(), ApiError>>;

pub fn profile_routes(guard: ProfileGuard, hooks: AccountHooks) -> Router<AppState> {
    Router::new()
        .route("/api/auth/me", put(update_me))
        .layer(Extension(guard))
        .layer(Extension(hooks))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum OpenMode {
    Split,
    Dialog,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum LibraryMode {
    Folders,
    Topics,
    Agents,
}

#[derive(Deserialize)]
pub struct Update {
    email: Option<String>,
    display_name: Option<String>,
    password: Option<String>,
    is_active: Option<bool>,
    language: Option<Language>,
    document_open_mode: Option<OpenMode>,
    document_library_mode: Option<LibraryMode>,
    #[serde(default)]
    settings: BTreeMap<String, Value>,
}

async fn update_me(
    Extension(guard): Extension<ProfileGuard>,
    State(state): State<AppState>,
    Extension(project): Extension<AccountHooks>,
    observer: Option<Extension<UserAccessObserver>>,
    super::WebAccount(actor, headers): super::WebAccount,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Profile>, ApiError> {
    change(
        guard,
        state,
        project,
        observer.map(|Extension(value)| value),
        actor,
        headers,
        None,
        input(body)?,
    )
    .await
}

pub async fn change(
    guard: ProfileGuard,
    state: AppState,
    project: AccountHooks,
    observer: Option<UserAccessObserver>,
    actor: Actor,
    headers: HeaderMap,
    managed_account: Option<(i32, CheckWrite)>,
    body: Update,
) -> Result<Json<Profile>, ApiError> {
    let admin = managed_account.is_some();
    let id = managed_account.map_or(actor.user.id, |(id, _)| id);
    let email = body.email.as_deref().map(email).transpose()?;
    validate_name(body.display_name.as_deref())?;
    let open_mode = body.document_open_mode.map(|mode| match mode {
        OpenMode::Split => "split",
        OpenMode::Dialog => "dialog",
    });
    let library_mode = body.document_library_mode.map(|mode| match mode {
        LibraryMode::Folders => "folders",
        LibraryMode::Topics => "topics",
        LibraryMode::Agents => "agents",
    });
    let hash = if let Some(plain) = body.password {
        password::validate(&plain)?;
        Some(password::hash(plain).await?)
    } else {
        None
    };
    let revoke = hash.is_some() || body.is_active == Some(false);
    let mut tx = state.pool.begin().await?;
    if body.is_active == Some(false) {
        (guard.0)(&mut tx, id, &headers).await?;
    }
    if admin || body.is_active.is_some() {
        lock_sharing(&mut tx).await?;
    }
    let previous: Profile = if id == actor.user.id {
        let locked = actor.pin_web_row(&mut tx, &headers, PROFILE_COLUMNS, true).await?;
        if let Some((_, check)) = managed_account {
            check(&mut tx, &actor, &headers).await?;
        }
        locked
    } else {
        actor.lock_web_session(&mut tx, &headers).await?;
        let (_, check) = managed_account.expect("another account requires an administrative check");
        check(&mut tx, &actor, &headers).await?;
        sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {PROFILE_COLUMNS} FROM users WHERE id=$1 FOR UPDATE")))
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(missing)?
    };
    if previous.invitation_pending && (body.is_active == Some(true) || hash.is_some()) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The account is awaiting invitation acceptance",
        ));
    }
    let language = body.language.as_ref().map(Language::code);
    let preferences_changed = language.is_some_and(|value| Some(value) != previous.language.as_deref())
        || open_mode.is_some_and(|value| value != previous.document_open_mode)
        || library_mode.is_some_and(|value| value != previous.document_library_mode);
    let active_changed = body.is_active.is_some_and(|value| value != previous.is_active);
    let changed = revoke || preferences_changed || active_changed
        || email.as_ref().is_some_and(|value| value != &previous.email)
        || body.display_name.as_ref().is_some_and(|value| Some(value) != previous.display_name.as_ref());
    let account: Profile = if changed {
        let sql = format!("UPDATE users SET email=COALESCE($2,email),display_name=COALESCE($3,display_name),hashed_password=COALESCE($4,hashed_password),
            is_active=COALESCE($5,is_active),language=COALESCE($6,language),document_open_mode=COALESCE($7,document_open_mode),
            document_library_mode=COALESCE($8,document_library_mode),auth_version=auth_version+($9::boolean)::integer,
            invitation_digest=CASE WHEN $2 IS NOT NULL AND $2<>email THEN NULL ELSE invitation_digest END,
            invitation_expires_at=CASE WHEN $2 IS NOT NULL AND $2<>email THEN NULL ELSE invitation_expires_at END WHERE id=$1 RETURNING {PROFILE_COLUMNS}");
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(email)
            .bind(body.display_name)
            .bind(hash)
            .bind(body.is_active)
            .bind(language)
            .bind(open_mode)
            .bind(library_mode)
            .bind(revoke)
            .fetch_one(&mut *tx)
            .await
            .map_err(write_error)?
    } else {
        previous
    };
    let mut invalidations = Vec::new();
    if active_changed {
        (project.project_access)(&mut tx, id, account.is_active).await?;
        invalidations.extend(super::lifecycle::account_invalidations());
    }
    if changed || preferences_changed || (admin && !body.settings.is_empty()) {
        invalidations.push(Invalidation::tables(&["users"]));
    }
    if admin {
        project
            .write_settings(&mut tx, id, body.settings, &headers)
            .await?;
    }
    if revoke {
        sessions::revoke_other_sessions(&mut tx, id, None).await?;
    }
    crate::core::store::Invalidation::commit_all(tx, invalidations).await?;
    if body.is_active.is_some() || body.language.is_some() {
        notify_access_changed(observer, &state.pool, Some(id)).await;
    }
    Ok(Json(account))
}

pub async fn delete_locked(
    tx: &mut PgConnection,
    id: i32,
    language: Language,
) -> Result<(), ApiError> {
    let deleted = sqlx::query("DELETE FROM users WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|error| delete_error(error, language))?;
    if deleted.rows_affected() == 0 {
        return Err(missing());
    }
    Ok(())
}

fn delete_error(error: sqlx::Error, language: Language) -> ApiError {
    if error
        .as_database_error()
        .is_some_and(|error| error.is_foreign_key_violation())
    {
        return ApiError::new(
            StatusCode::CONFLICT,
            match language {
                Language::En => {
                    "This account still owns resources, which may be archived. Reassign them before deleting it."
                }
                Language::Fr => {
                    "Ce compte possède encore des ressources, éventuellement archivées. Réaffectez-les avant de le supprimer."
                }
                Language::Zh => {
                    "此账户仍拥有资源，可能包括已归档的资源。请先重新分配这些资源，再删除账户。"
                }
            },
        );
    }
    error.into()
}

pub(super) async fn dismiss_help(
    State(state): State<AppState>,
    account: super::WebAccount,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    account.dismiss_help_key(&state.pool, &key).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Dismissals are private preferences. Pin writes to the authenticated
// browser owner, and always read back the current ordered set.
impl super::WebAccount {
    pub(super) async fn help_keys(&self, pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT help_key FROM public.user_help_dismissals WHERE user_id=$1 ORDER BY help_key",
        )
        .bind(self.0.user.id)
        .fetch_all(pool)
        .await
    }

    async fn dismiss_help_key(&self, pool: &PgPool, key: &str) -> Result<(), ApiError> {
        let alnum = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        if key.chars().count() > 100 {
            return Err(ApiError::path_validation(
                "help_key",
                "string_too_long",
                "String should have at most 100 characters",
            ));
        }
        if !key.bytes().next().is_some_and(alnum)
            || !key
                .bytes()
                .all(|byte| alnum(byte) || b"._-".contains(&byte))
        {
            return Err(ApiError::path_validation(
                "help_key",
                "string_pattern_mismatch",
                "String should match pattern '^[a-z0-9][a-z0-9._-]*$'",
            ));
        }
        let mut tx = pool.begin().await?;
        self.0.lock_web_session(&mut tx, &self.1).await?;
        sqlx::query("INSERT INTO public.user_help_dismissals(user_id,help_key) VALUES($1,$2) ON CONFLICT(user_id,help_key) DO NOTHING")
            .bind(self.0.user.id).bind(key).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
}
