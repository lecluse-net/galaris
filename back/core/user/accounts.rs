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
use sqlx::{FromRow, PgConnection, PgExecutor, PgPool, Postgres, Transaction};

use super::invitations;
use super::{
    Actor, LocalizedAccount, PROFILE_COLUMNS, Profile, UserAccessObserver, account_language,
    login::normalized_email, notify_access_changed, password, sessions,
};
use crate::core::{
    authorize::{
        self,
        privileges::{MANAGE_ASSIGNMENT, READ_ASSIGNMENT},
    },
    events::{self, Fact},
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

pub(super) async fn public_signup(database: impl PgExecutor<'_>) -> Result<bool, sqlx::Error> {
    let value = sqlx::query_scalar::<_, Option<String>>("SELECT value FROM params WHERE name=$1")
        .bind(ALLOW_USER_REGISTRATION)
        .fetch_optional(database)
        .await?
        .flatten();
    Ok(value.is_some_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "on" | "y" | "t"
        )
    }))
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
fn missing() -> ApiError {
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
    sqlx::query_as(&sql)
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
    let check_empty = "SELECT NOT EXISTS(SELECT FROM users)";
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
    if !sqlx::query_scalar::<_, bool>(check_empty)
        .fetch_one(&state.pool)
        .await?
        && !public_signup(&state.pool).await?
    {
        return Err(ensure_open());
    }
    let hash = password::hash(body.password).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(20042655670611::bigint)")
        .execute(&mut *tx)
        .await?;
    lock_sharing(&mut tx).await?;
    let bootstrap = sqlx::query_scalar::<_, bool>(check_empty)
        .fetch_one(&mut *tx)
        .await?;
    if !bootstrap && !public_signup(&mut *tx).await? {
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
    if bootstrap {
        let role =
            sqlx::query_scalar::<_, i32>("SELECT id FROM roles WHERE code='admin' FOR KEY SHARE")
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(ApiError::internal)?;
        sqlx::query("INSERT INTO assignments (user_id, role_id, is_default) VALUES ($1,$2,true)")
            .bind(account.id)
            .bind(role)
            .execute(&mut *tx)
            .await?;
    }
    (project.project_access)(&mut tx, account.id, true).await?;
    crate::core::events::Fact::UserCreated.commit(tx).await?;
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
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!(
                "{}['{privilege}']",
                localized(
                    headers,
                    ["Missing privilege: ", "Privilège manquant : ", "缺少权限："]
                )
            ),
        ));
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
    authorize::require_any(&state.pool, &actor, &headers, &[CREATE]).await?;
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
    for privilege in &required[1..] {
        authorize::require_any(&state.pool, &actor, &headers, &[*privilege]).await?;
    }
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
    for privilege in required {
        require_write(&mut tx, &actor, &headers, privilege).await?;
    }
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
    let mut facts = vec![Fact::UserCreated];
    for role in role_ids {
        let found = sqlx::query_scalar::<_, i32>("SELECT id FROM roles WHERE id=$1 FOR KEY SHARE")
            .bind(role)
            .fetch_optional(&mut *tx)
            .await?;
        if found.is_none() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "Role not found"));
        }
        sqlx::query(
            "INSERT INTO assignments (user_id,role_id,is_default,created_by) VALUES ($1,$2,$3,$4)",
        )
        .bind(account.id)
        .bind(role)
        .bind(Some(role) == body.default_role_id)
        .bind(actor.user.id)
        .execute(&mut *tx)
        .await?;
        facts.push(Fact::RoleAssigned);
        if Some(role) == body.default_role_id {
            facts.push(Fact::RoleDefaultChanged);
        }
    }
    for &team in &team_ids {
        if crate::core::team::set_membership(&mut tx, actor.user.id, team, account.id, true).await?.is_some() {
            facts.push(Fact::TeamUserJoined);
        }
        if managed.contains(&team)
            && crate::core::team::assign_manager(&mut tx, actor.user.id, team, account.id).await?
        {
            facts.push(Fact::TeamUpdated);
        }
    }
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
        facts.push(Fact::InvitationCreated);
        Some(invitations::issue(&mut tx, account.id).await?)
    } else {
        None
    };
    events::commit(tx, facts).await?;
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

pub(crate) async fn profile(database: impl PgExecutor<'_>, id: i32) -> Result<Profile, ApiError> {
    let query = format!("SELECT {PROFILE_COLUMNS} FROM users WHERE id=$1");
    sqlx::query_as(&query)
        .bind(id)
        .fetch_optional(database)
        .await?
        .ok_or_else(missing)
}

async fn read(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(id): Path<i32>,
) -> Result<Json<Profile>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[READ, UPDATE, DELETE]).await?;
    profile(&state.pool, id).await.map(Json).map_err(|error| {
        if error.status() == StatusCode::NOT_FOUND {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    &headers,
                    ["User not found", "Utilisateur introuvable", "未找到用户"],
                ),
            )
        } else {
            error
        }
    })
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Sort {
    #[default]
    Id,
    Email,
    DisplayName,
    IsActive,
    CreatedAt,
}

#[derive(Deserialize)]
struct List {
    #[serde(default)]
    skip: i64,
    #[serde(default = "page_size")]
    limit: i64,
    search: Option<String>,
    #[serde(default)]
    sort_by: Sort,
    descending: Option<String>,
    include_access: Option<String>,
    role_id: Option<i32>,
    team_id: Option<i32>,
    is_active: Option<String>,
}

fn page_size() -> i64 {
    50
}

#[derive(Serialize, FromRow)]
struct UserRole {
    #[serde(skip)]
    user_id: i32,
    id: i32,
    code: String,
    display_name: Option<String>,
}

#[derive(Serialize, FromRow)]
struct UserTeam {
    #[serde(skip)]
    user_id: i32,
    id: i32,
    name: String,
}

#[derive(Serialize)]
struct ListEntry {
    #[serde(flatten)]
    user: Profile,
    #[serde(skip_serializing_if = "Option::is_none")]
    assignments: Option<Vec<UserRole>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    teams: Option<Vec<UserTeam>>,
}

async fn list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    query: Result<Query<List>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, USERS).await?;
    let Query(query) = query.map_err(|_| invalid("Invalid user search parameters"))?;
    let descending = query_flag(query.descending.as_deref())?.unwrap_or_default();
    let include_access = query_flag(query.include_access.as_deref())?.unwrap_or_default();
    let is_active = query_flag(query.is_active.as_deref())?;
    if query.skip < 0
        || !(1..=500).contains(&query.limit)
        || query
            .search
            .as_ref()
            .is_some_and(|s| s.contains('\0') || s.chars().count() > 200)
        || query.role_id.is_some_and(|id| id < 1)
        || query.team_id.is_some_and(|id| id < 1)
    {
        return Err(invalid("Invalid user search parameters"));
    }
    let role_privileges = [READ_ASSIGNMENT, MANAGE_ASSIGNMENT];
    if query.role_id.is_some() {
        authorize::require_any(&state.pool, &actor, &headers, &role_privileges).await?;
    }
    if query.team_id.is_some() {
        authorize::require_any(&state.pool, &actor, &headers, &[TEAM]).await?;
    }
    let show_roles =
        include_access && authorize::check_any(&state.pool, &actor, &role_privileges).await?;
    let show_teams = include_access && authorize::check_any(&state.pool, &actor, &[TEAM]).await?;
    let search = query
        .search
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));
    let filter = "FROM users WHERE ($1::text IS NULL OR email ILIKE $1 OR display_name ILIKE $1)
        AND ($2::integer IS NULL OR EXISTS (SELECT FROM assignments a WHERE a.user_id=users.id AND a.role_id=$2 AND a.deleted_at IS NULL))
        AND ($3::integer IS NULL OR EXISTS (SELECT FROM team_users m JOIN agent_groups t ON t.id=m.team_id WHERE m.user_id=users.id AND t.id=$3 AND t.deleted_at IS NULL))
        AND ($4::boolean IS NULL OR is_active=$4)";
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let total: i64 = sqlx::query_scalar(&format!("SELECT count(*) {filter}"))
        .bind(&search)
        .bind(query.role_id)
        .bind(query.team_id)
        .bind(is_active)
        .fetch_one(&mut *tx)
        .await?;
    let sort = match query.sort_by {
        Sort::Id => "id",
        Sort::Email => "email",
        Sort::DisplayName => "display_name",
        Sort::IsActive => "is_active",
        Sort::CreatedAt => "created_at",
    };
    let order = if descending { "DESC" } else { "ASC" };
    let users: Vec<Profile> = sqlx::query_as(&format!("SELECT {PROFILE_COLUMNS} {filter} ORDER BY users.{sort} {order},users.id LIMIT $5 OFFSET $6"))
        .bind(&search).bind(query.role_id).bind(query.team_id).bind(is_active).bind(query.limit).bind(query.skip).fetch_all(&mut *tx).await?;
    let ids: Vec<_> = users.iter().map(|user| user.id).collect();
    let mut roles = BTreeMap::<i32, Vec<UserRole>>::new();
    let mut teams = BTreeMap::<i32, Vec<UserTeam>>::new();
    if show_roles {
        let rows: Vec<UserRole> = sqlx::query_as("SELECT a.user_id,r.id,r.code,r.display_name FROM assignments a JOIN roles r ON r.id=a.role_id WHERE a.user_id=ANY($1) AND a.deleted_at IS NULL ORDER BY r.code,r.id")
            .bind(&ids).fetch_all(&mut *tx).await?;
        for role in rows {
            roles.entry(role.user_id).or_default().push(role);
        }
    }
    if show_teams {
        let rows: Vec<UserTeam> = sqlx::query_as("SELECT m.user_id,t.id,t.name FROM team_users m JOIN agent_groups t ON t.id=m.team_id WHERE m.user_id=ANY($1) AND t.deleted_at IS NULL ORDER BY t.\"order\",t.name,t.id")
            .bind(&ids).fetch_all(&mut *tx).await?;
        for team in rows {
            teams.entry(team.user_id).or_default().push(team);
        }
    }
    tx.commit().await?;
    let result: Vec<_> = users
        .into_iter()
        .map(|user| ListEntry {
            assignments: show_roles.then(|| roles.remove(&user.id).unwrap_or_default()),
            teams: show_teams.then(|| teams.remove(&user.id).unwrap_or_default()),
            user,
        })
        .collect();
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
    actor.lock_web_session(&mut tx, &headers).await?;
    if admin {
        require_write(&mut tx, &actor, &headers, UPDATE).await?;
    }
    let previous: Profile =
        sqlx::query_as(&format!("SELECT {PROFILE_COLUMNS} FROM users WHERE id=$1 FOR UPDATE"))
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(missing)?;
    if previous.invitation_pending && (body.is_active == Some(true) || hash.is_some()) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The account is awaiting invitation acceptance",
        ));
    }
    let sql = format!("UPDATE users SET email=COALESCE($2,email),display_name=COALESCE($3,display_name),hashed_password=COALESCE($4,hashed_password),
        is_active=COALESCE($5,is_active),language=COALESCE($6,language),document_open_mode=COALESCE($7,document_open_mode),
        document_library_mode=COALESCE($8,document_library_mode),auth_version=auth_version+($9::boolean)::integer,
        invitation_digest=CASE WHEN $2 IS NOT NULL AND $2<>email THEN NULL ELSE invitation_digest END,
        invitation_expires_at=CASE WHEN $2 IS NOT NULL AND $2<>email THEN NULL ELSE invitation_expires_at END WHERE id=$1 RETURNING {PROFILE_COLUMNS}");
    let account: Profile = sqlx::query_as(&sql)
        .bind(id)
        .bind(email)
        .bind(body.display_name)
        .bind(hash)
        .bind(body.is_active)
        .bind(body.language.as_ref().map(Language::code))
        .bind(body.document_open_mode)
        .bind(body.document_library_mode)
        .bind(revoke)
        .fetch_one(&mut *tx)
        .await
        .map_err(write_error)?;
    let mut facts = vec![Fact::UserUpdated];
    if previous.is_active != account.is_active {
        (project.project_access)(&mut tx, id, account.is_active).await?;
        facts.push(if account.is_active { Fact::UserActivated } else { Fact::UserDeactivated });
    }
    if previous.language != account.language
        || previous.document_open_mode != account.document_open_mode
        || previous.document_library_mode != account.document_library_mode
    {
        facts.push(Fact::UserPreferencesChanged);
    }
    if admin {
        project
            .write_settings(&mut tx, id, body.settings, &headers)
            .await?;
    }
    if revoke {
        sessions::revoke_other_sessions(&mut tx, id, None).await?;
    }
    events::commit(tx, facts).await?;
    if body.is_active.is_some() || body.language.is_some() {
        notify_access_changed(observer, &state.pool, Some(id)).await;
    }
    Ok(Json(account))
}

#[cfg(test)]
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
    crate::core::events::Fact::UserDeleted.commit(tx).await?;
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
    super::WebAccount(actor, headers): super::WebAccount,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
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
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    sqlx::query("INSERT INTO user_help_dismissals(user_id,help_key) VALUES($1,$2) ON CONFLICT(user_id,help_key) DO NOTHING")
        .bind(actor.user.id).bind(key).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
