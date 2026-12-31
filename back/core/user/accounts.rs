use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Extension, Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post, put},
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};

use super::invitations;
use super::{
    Actor, LocalizedAccount, PROFILE_COLUMNS, Profile, UserAccessObserver, account_language,
    directory, login::normalized_email, notify_access_changed, password, sessions,
};
use crate::core::{
    authorize::{
        self,
        privileges::{MANAGE_ASSIGNMENT, READ_ASSIGNMENT},
    },
    store::Invalidation,
    http::{ApiError, AppState, localized, query_flag},
    params::{self, ALLOW_USER_REGISTRATION},
};

#[derive(Clone, Copy)]
pub(crate) struct AccountHooks {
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
    async fn write_settings(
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

const READ: &str = "READ_USER";
const CREATE: &str = "CREATE_USER";
const UPDATE: &str = "UPDATE_USER";
const DELETE: &str = "DELETE_USER";
const USERS: &[&str] = &[READ, CREATE, UPDATE, DELETE];
const TEAM: &str = "TEAM_ACCESS";
const TEAM_MEMBERS: &str = "TEAM_MEMBERS_EDIT";
const TEAM_EDIT: &str = "TEAM_EDIT";

pub(crate) fn directory_routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/users", get(list))
        .route("/api/auth/users/{id}", get(read))
}

pub(crate) fn routes(project: AccountHooks) -> Router<AppState> {
    directory_routes()
        .route("/api/auth/register", post(register))
        .route("/api/auth/me", put(update_me).delete(delete_me))
        .route("/api/auth/users", post(create))
        .route("/api/auth/users/{id}", put(update).delete(remove))
        .merge(invitations::routes())
        .layer(Extension(project))
}

/// The status endpoint and both registration checks use the same live policy.
/// After the bootstrap lock the caller must read a new statement snapshot.
pub(super) async fn registration_policy(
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

async fn lock_registration(db: &mut PgConnection) -> Result<super::RegistrationStatus, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(20042655670611::bigint)")
        .execute(&mut *db)
        .await?;
    lock_sharing(db).await?;
    registration_policy(db).await
}

/// Runtime tools can already hold Agent locks. Do not invert the normal
/// sharing-before-agent ordering by waiting here for a membership writer.
pub(crate) async fn try_lock_sharing(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(1195656264,0)")
        .fetch_one(db)
        .await
}

pub(crate) async fn lock_sharing(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(1195656264, 0)")
        .execute(db)
        .await?;
    Ok(())
}

/// Protect the current sharing projection without serializing readers.
pub(crate) async fn lock_sharing_read(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared(1195656264, 0)")
        .execute(db)
        .await?;
    Ok(())
}

async fn protect_administrator(
    db: &mut PgConnection,
    id: i32,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    authorize::preserve_administrator(db, Some(id), None, headers).await
}

#[derive(Deserialize)]
struct NewAccount {
    email: String,
    display_name: Option<String>,
    language: Option<Language>,
    password: String,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Language {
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

pub(super) async fn message_language(
    pool: &PgPool,
    preference: Option<&str>,
) -> Result<Language, ApiError> {
    if let Some(language) = Language::preference(preference) {
        return Ok(language);
    }
    let default = params::stored_value(pool, "DEFAULT_LANGUAGE").await?;
    Ok(Language::preference(default.as_deref()).unwrap_or(Language::En))
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}
pub(super) fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "User not found")
}

pub(super) fn input<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(body)| body)
        .map_err(|_| invalid("Invalid user request"))
}

fn email(value: &str) -> Result<String, ApiError> {
    normalized_email(value).ok_or_else(|| invalid("Invalid email address"))
}

fn validate_name(value: Option<&str>) -> Result<(), ApiError> {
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

async fn insert(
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

async fn register(
    State(state): State<AppState>,
    Extension(project): Extension<AccountHooks>,
    observer: Option<Extension<UserAccessObserver>>,
    headers: HeaderMap,
    body: Result<Json<NewAccount>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    sessions::assert_same_origin(&headers)?;
    let headers = account_language(&state, None).await?;
    let body = input(body)?;
    let email = email(&body.email)?;
    validate_name(body.display_name.as_deref())?;
    password::validate(&body.password)?;
    // Reject closed registration before doing expensive work, then recheck
    // under the shared bootstrap lock before granting the first role.
    let ensure_open = || {
        ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Public registration is closed",
                    "L’inscription publique est fermée",
                    "公开注册已关闭",
                ],
            ),
        )
    };
    if !registration_policy(&state.pool).await?.registration_open {
        return Err(ensure_open());
    }
    let hash = password::hash(body.password).await?;
    let mut tx = state.pool.begin().await?;
    let policy = lock_registration(&mut tx).await?;
    if !policy.registration_open {
        return Err(ensure_open());
    }
    let account = insert(
        &mut tx,
        &email,
        body.display_name.as_deref(),
        body.language.as_ref(),
        &hash,
        true,
        false,
    )
    .await?;
    if policy.initial_admin_required {
        authorize::grant_bootstrap_role(&mut tx, account.id).await?;
    }
    (project.project_access)(&mut tx, account.id, true).await?;
    crate::core::store::Invalidation::tables(&["users"]).commit(tx).await?;
    notify_access_changed(
        observer.map(|Extension(value)| value),
        &state.pool,
        Some(account.id),
    )
    .await;
    Ok((StatusCode::CREATED, Json(account)))
}

#[derive(Deserialize)]
struct AdminCreate {
    email: String,
    display_name: Option<String>,
    language: Option<Language>,
    password: Option<String>,
    #[serde(default)]
    invite: bool,
    #[serde(default = "default_true")]
    is_active: bool,
    #[serde(default)]
    role_ids: Vec<i32>,
    default_role_id: Option<i32>,
    #[serde(default)]
    team_ids: Vec<i32>,
    #[serde(default)]
    managed_team_ids: Vec<i32>,
    #[serde(default)]
    settings: BTreeMap<String, Value>,
}

fn default_true() -> bool {
    true
}

pub(super) async fn require_write(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &'static str,
) -> Result<(), ApiError> {
    if !authorize::lock_any(tx, actor.user.id, actor.role_id, &[privilege]).await? {
        return Err(authorize::missing_privileges(headers, &[privilege]));
    }
    Ok(())
}

async fn create(
    State(state): State<AppState>,
    Extension(project): Extension<AccountHooks>,
    observer: Option<Extension<UserAccessObserver>>,
    super::WebAccount(actor, headers): super::WebAccount,
    body: Result<Json<AdminCreate>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let grants = authorize::granted_codes_in(
        &state.pool,
        &actor,
        &[CREATE, UPDATE, MANAGE_ASSIGNMENT, TEAM, TEAM_MEMBERS, TEAM_EDIT],
    )
    .await?;
    authorize::require_all_codes(&grants, &headers, &[CREATE])?;
    let body = input(body)?;
    let email = email(&body.email)?;
    validate_name(body.display_name.as_deref())?;
    if body.invite == body.password.is_some() {
        return Err(invalid("Provide either a password or an invitation"));
    }
    let mut required = vec![CREATE];
    if !body.settings.is_empty() {
        required.push(UPDATE);
    }
    if !body.role_ids.is_empty() {
        required.push(MANAGE_ASSIGNMENT);
    }
    if !body.team_ids.is_empty() {
        actor.require_active_web_session(&headers)?;
        required.extend([TEAM, TEAM_MEMBERS]);
    }
    if !body.managed_team_ids.is_empty() {
        required.push(TEAM_EDIT);
    }
    authorize::require_all_codes(&grants, &headers, &required[1..])?;
    let delivery = if body.invite {
        let transport = invitations::Delivery::load(&state).await?.ok_or_else(||
            ApiError::new(StatusCode::SERVICE_UNAVAILABLE, localized(&headers, [
                "Configure platform SMTP and the public application URL before sending invitations",
                "Configurez le serveur SMTP et l’URL publique avant d’envoyer des invitations",
                "发送邀请前，请先配置平台 SMTP 和应用公开网址",
            ])))?;
        let language = message_language(&state.pool, actor.user.language.as_deref()).await?;
        Some((transport, language))
    } else {
        None
    };
    let role_ids: BTreeSet<_> = body.role_ids.into_iter().collect();
    let team_ids: BTreeSet<_> = body.team_ids.into_iter().collect();
    let managed: BTreeSet<_> = body.managed_team_ids.into_iter().collect();
    if role_ids.iter().chain(&team_ids).any(|id| *id < 1)
        || body
            .default_role_id
            .is_some_and(|id| !role_ids.contains(&id))
        || !managed.is_subset(&team_ids)
    {
        return Err(invalid("Invalid initial roles or teams"));
    }
    let active = body.is_active && !body.invite;
    if !managed.is_empty() && !active && !body.invite {
        return Err(bad_request("A team manager must be active or invited"));
    }
    let plain = if let Some(password) = body.password {
        password::validate(&password)?;
        password
    } else {
        password::random_token::<32>()?
    };
    let hash = password::hash(plain).await?;
    let mut tx = state.pool.begin().await?;
    lock_sharing(&mut tx).await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    authorize::lock_all(&mut tx, &actor, &headers, &required).await?;
    let account = insert(
        &mut tx,
        &email,
        body.display_name.as_deref(),
        body.language.as_ref(),
        &hash,
        active,
        body.invite,
    )
    .await?;
    let mut invalidations = vec![Invalidation::tables(&["users"])];
    authorize::assign_initial_roles(
        &mut tx,
        account.id,
        actor.user.id,
        &role_ids,
        body.default_role_id,
    ).await?;
    crate::core::user::team::assign_initial_teams(
        &mut tx,
        actor.user.id,
        &account,
        &team_ids,
        &managed,
        &mut invalidations,
    ).await?;
    if active {
        (project.project_access)(&mut tx, account.id, true).await?;
    }
    if !team_ids.is_empty() {
        (project.notify_initial_teams)(&mut tx).await?;
    }
    project
        .write_settings(&mut tx, account.id, body.settings, &headers)
        .await?;
    let invitation = if delivery.is_some() {
        Some(invitations::issue(&mut tx, account.id).await?)
    } else {
        None
    };
    crate::core::store::Invalidation::commit_all(tx, invalidations).await?;
    notify_access_changed(
        observer.map(|Extension(value)| value),
        &state.pool,
        Some(account.id),
    )
    .await;
    let invitation_sent =
        if let (Some((delivery, language)), Some(invitation)) = (delivery, invitation) {
            Some(delivery.send(invitation, language).await)
        } else {
            None
        };
    Ok((
        StatusCode::CREATED,
        Json(AdminCreated {
            account,
            invitation_sent,
        }),
    ))
}

#[derive(Serialize)]
struct AdminCreated {
    #[serde(flatten)]
    account: Profile,
    #[serde(skip_serializing_if = "Option::is_none")]
    invitation_sent: Option<bool>,
}

async fn read(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<Json<Profile>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[READ, UPDATE, DELETE]).await?;
    super::get_by_id(&state.pool, id).await?.map(|user| Json((*user).clone())).ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    &headers,
                    ["User not found", "Utilisateur introuvable", "未找到用户"],
                ),
            )
    })
}

async fn list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    query: Result<Query<directory::List>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
    let grants = authorize::granted_codes_in(
        &mut *tx,
        &actor,
        &[READ, CREATE, UPDATE, DELETE, READ_ASSIGNMENT, MANAGE_ASSIGNMENT, TEAM],
    )
    .await?;
    if !USERS.iter().any(|code| grants.contains(*code)) {
        return Err(authorize::missing_privileges(&headers, USERS));
    }
    let Query(query) = query.map_err(|_| invalid("Invalid user search parameters"))?;
    let descending = query_flag(query.descending.as_deref())?.unwrap_or_default();
    let include_access = query_flag(query.include_access.as_deref())?.unwrap_or_default();
    let is_active = query_flag(query.is_active.as_deref())?;
    if query.skip < 0
        || query.limit < 1
        || query
            .search
            .as_ref()
            .is_some_and(|s| s.contains('\0'))
        || query.role_id.is_some_and(|id| id < 1)
        || query.team_id.is_some_and(|id| id < 1)
    {
        return Err(invalid("Invalid user search parameters"));
    }
    let role_privileges = [READ_ASSIGNMENT, MANAGE_ASSIGNMENT];
    let can_read_roles = role_privileges.iter().any(|code| grants.contains(*code));
    let can_read_teams = grants.contains(TEAM);
    if query.role_id.is_some() && !can_read_roles {
        return Err(authorize::missing_privileges(&headers, &role_privileges));
    }
    if query.team_id.is_some() && !can_read_teams {
        return Err(authorize::missing_privileges(&headers, &[TEAM]));
    }
    let (total, result) = directory::page(
        &mut tx,
        query,
        descending,
        is_active,
        include_access && can_read_roles,
        include_access && can_read_teams,
    ).await?;
    tx.commit().await?;
    Ok(([("x-total-count", total.to_string())], Json(result)))
}

#[derive(Deserialize)]
struct Update {
    email: Option<String>,
    display_name: Option<String>,
    password: Option<String>,
    is_active: Option<bool>,
    language: Option<Language>,
    document_open_mode: Option<String>,
    document_library_mode: Option<String>,
    #[serde(default)]
    settings: BTreeMap<String, Value>,
}

async fn update_me(
    State(state): State<AppState>,
    Extension(project): Extension<AccountHooks>,
    observer: Option<Extension<UserAccessObserver>>,
    super::WebAccount(actor, headers): super::WebAccount,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Profile>, ApiError> {
    change(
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

async fn update(
    State(state): State<AppState>,
    Extension(project): Extension<AccountHooks>,
    observer: Option<Extension<UserAccessObserver>>,
    super::WebAccount(actor, headers): super::WebAccount,
    Path(id): Path<i32>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Profile>, ApiError> {
    change(
        state,
        project,
        observer.map(|Extension(value)| value),
        actor,
        headers,
        Some(id),
        input(body)?,
    )
    .await
}

async fn change(
    state: AppState,
    project: AccountHooks,
    observer: Option<UserAccessObserver>,
    actor: Actor,
    headers: HeaderMap,
    managed_account: Option<i32>,
    body: Update,
) -> Result<Json<Profile>, ApiError> {
    let admin = managed_account.is_some();
    let id = managed_account.unwrap_or(actor.user.id);
    if admin {
        authorize::require_any(&state.pool, &actor, &headers, &[UPDATE]).await?;
    }
    let email = body.email.as_deref().map(email).transpose()?;
    validate_name(body.display_name.as_deref())?;
    if body
        .document_open_mode
        .as_deref()
        .is_some_and(|mode| !matches!(mode, "split" | "dialog"))
        || body
            .document_library_mode
            .as_deref()
            .is_some_and(|mode| !matches!(mode, "folders" | "topics" | "agents"))
    {
        return Err(invalid("Invalid document preference"));
    }
    let hash = if let Some(plain) = body.password {
        password::validate(&plain)?;
        Some(password::hash(plain).await?)
    } else {
        None
    };
    let revoke = hash.is_some() || body.is_active == Some(false);
    let mut tx = state.pool.begin().await?;
    if body.is_active == Some(false) {
        protect_administrator(&mut tx, id, &headers).await?;
    }
    if admin || body.is_active.is_some() {
        lock_sharing(&mut tx).await?;
    }
    let previous: Profile = if id == actor.user.id {
        let locked = actor.pin_web_row(&mut tx, &headers, PROFILE_COLUMNS, true).await?;
        if admin {
            require_write(&mut tx, &actor, &headers, UPDATE).await?;
        }
        locked
    } else {
        actor.lock_web_session(&mut tx, &headers).await?;
        require_write(&mut tx, &actor, &headers, UPDATE).await?;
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
        || body.document_open_mode.as_ref().is_some_and(|value| value != &previous.document_open_mode)
        || body.document_library_mode.as_ref().is_some_and(|value| value != &previous.document_library_mode);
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
            .bind(body.document_open_mode)
            .bind(body.document_library_mode)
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
        invalidations.push(Invalidation::listeners(&["users", "agents", "connections", "connection_params", "agent_groups", "agent_teams"]));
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

#[cfg(test)]
#[path = "tests/accounts/mod.rs"]
mod tests;

async fn delete_me(
    State(state): State<AppState>,
    super::WebAccount(actor, headers): super::WebAccount,
) -> Result<StatusCode, ApiError> {
    let id = actor.user.id;
    delete(state, actor, headers, id, false).await
}

async fn remove(
    State(state): State<AppState>,
    super::WebAccount(actor, headers): super::WebAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    delete(state, actor, headers, id, true).await
}

async fn delete(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    admin: bool,
) -> Result<StatusCode, ApiError> {
    if admin {
        authorize::require_any(&state.pool, &actor, &headers, &[DELETE]).await?;
    }
    let language = message_language(&state.pool, actor.user.language.as_deref()).await?;
    let mut tx = state.pool.begin().await?;
    protect_administrator(&mut tx, id, &headers).await?;
    lock_sharing(&mut tx).await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    if admin {
        require_write(&mut tx, &actor, &headers, DELETE).await?;
    }
    let deleted = sqlx::query("DELETE FROM users WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|error| delete_error(error, language))?;
    if deleted.rows_affected() == 0 {
        return Err(missing());
    }
    crate::core::store::Invalidation::listeners(&["users", "agents", "connections", "connection_params", "agent_groups", "agent_teams"]).commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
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
                    "This account still owns resources, including archived agents. Reassign them before deleting it."
                }
                Language::Fr => {
                    "Ce compte possède encore des ressources, y compris des agents archivés. Réaffectez-les avant de le supprimer."
                }
                Language::Zh => {
                    "此账户仍拥有资源，包括已归档的智能体。请先重新分配这些资源，再删除账户。"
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
