use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State, rejection::{JsonRejection, QueryRejection}},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};

use crate::core::{
    authorize::{self, privileges::{MANAGE_ASSIGNMENT, READ_ASSIGNMENT}},
    http::{ApiError, AppState, localized, query_flag},
    store::Invalidation,
    user::{
        self, AccountHooks, Actor, LocalizedAccount, Profile, UserAccessObserver, WebAccount,
        accounts::{Language, Update, ProfileGuard, bad_request, change, email, input, insert,
            invalid, lock_registration, lock_sharing, message_language, registration_policy, validate_name},
        account_language, invitations::{self, Delivery, issue}, normalized_email, notify_access_changed,
        password, sessions, smtp::Transport,
    },
};
use super::directory;

const READ: &str = "READ_USER";
const CREATE: &str = "CREATE_USER";
const UPDATE: &str = "UPDATE_USER";
const DELETE: &str = "DELETE_USER";
const USERS: &[&str] = &[READ, CREATE, UPDATE, DELETE];
const TEAM: &str = "TEAM_ACCESS";
const TEAM_MEMBERS: &str = "TEAM_MEMBERS_EDIT";
const TEAM_EDIT: &str = "TEAM_EDIT";

pub fn directory_routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/users", get(list))
        .route("/api/auth/users/{id}", get(read))
}

pub fn routes(project: AccountHooks) -> Router<AppState> {
    directory_routes()
        .route("/api/auth/register", post(register))
        .route("/api/auth/me", axum::routing::delete(delete_me))
        .merge(user::accounts::profile_routes(profile_guard(), project))
        .route("/api/auth/users", post(create))
        .route("/api/auth/users/{id}", put(update).delete(remove))
        .merge(invitations::routes())
        .route("/api/auth/users/{id}/invitation", post(resend))
        .route("/api/auth/platform-smtp/test", post(smtp_test))
        .layer(Extension(project))
}

fn profile_guard() -> ProfileGuard {
    ProfileGuard(|db, id, headers| Box::pin(protect_administrator(db, id, headers)))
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
    WebAccount(actor, headers): WebAccount,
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
    user::get_by_id(&state.pool, id).await?.map(|user| Json((*user).clone())).ok_or_else(|| {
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

async fn update(
    State(state): State<AppState>,
    Extension(project): Extension<AccountHooks>,
    observer: Option<Extension<UserAccessObserver>>,
    WebAccount(actor, headers): WebAccount,
    Path(id): Path<i32>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Profile>, ApiError> {
    let body = input(body)?;
    authorize::require_any(&state.pool, &actor, &headers, &[UPDATE]).await?;
    change(
        profile_guard(),
        state,
        project,
        observer.map(|Extension(value)| value),
        actor,
        headers,
        Some((id, |tx, actor, headers| Box::pin(require_write(tx, actor, headers, UPDATE)))),
        body,
    )
    .await
}

async fn delete_me(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
) -> Result<StatusCode, ApiError> {
    let id = actor.user.id;
    delete(state, actor, headers, id, false).await
}

async fn remove(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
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
    user::accounts::delete_locked(&mut tx, id, language).await?;
    Invalidation::commit_all(tx, user::lifecycle::account_invalidations()).await?;
    Ok(StatusCode::NO_CONTENT)
}


async fn resend(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["UPDATE_USER"]).await?;
    let delivery = Delivery::load(&state).await?.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "Platform SMTP and the public URL must be configured",
                    "Configurez le serveur SMTP et l’URL publique",
                    "请配置平台 SMTP 和应用公开网址",
                ],
            ),
        )
    })?;
    let language = user::accounts::message_language(&state.pool, actor.user.language.as_deref()).await?;
    let mut tx = state.pool.begin().await?;
    user::accounts::lock_sharing(&mut tx).await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    require_write(&mut tx, &actor, &headers, "UPDATE_USER").await?;
    let invitation = issue(&mut tx, id).await?;
    // Keep an issued link valid if the SMTP relay accepts it but the response is lost.
    crate::core::store::Invalidation::tables(&["users"]).commit(tx).await?;
    if !delivery.send(invitation, language).await {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            localized(
                &headers,
                [
                    "The relay did not confirm delivery. Try again from the user account page.",
                    "Le serveur SMTP n’a pas confirmé l’envoi. Réessayez depuis la fiche utilisateur.",
                    "邮件服务器未确认发送。请从用户账户页面重试。",
                ],
            ),
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct TestMail {
    recipient: String,
}

async fn smtp_test(
    State(state): State<AppState>,
    WebAccount(actor, headers): WebAccount,
    body: Result<Json<TestMail>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["PARAMS_EDIT"]).await?;
    let body = user::accounts::input(body)?;
    let recipient = normalized_email(&body.recipient).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid recipient email address",
        )
    })?;
    let smtp = Transport::load(&state).await?.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "Save the platform SMTP settings before sending a test email",
                    "Enregistrez les réglages SMTP avant d’envoyer un e-mail de test",
                    "请先保存平台 SMTP 设置，再发送测试邮件",
                ],
            ),
        )
    })?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    require_write(&mut tx, &actor, &headers, "PARAMS_EDIT").await?;
    tx.commit().await?;
    let subject = localized(
        &headers,
        [
            "Galaris SMTP test",
            "Test SMTP de Galaris",
            "Galaris SMTP 测试",
        ],
    );
    let body = localized(
        &headers,
        [
            "This is a test message sent by Galaris through the platform SMTP relay.",
            "Voici un e-mail de test envoyé par Galaris via le serveur SMTP de la plateforme.",
            "这是一封由 Galaris 通过平台 SMTP 服务器发送的测试邮件。",
        ],
    );
    if !smtp.send(recipient, subject, body.to_owned()).await {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            localized(
                &headers,
                [
                    "The SMTP relay did not confirm submission",
                    "Le serveur SMTP n’a pas confirmé l’envoi",
                    "SMTP 服务器未确认发送",
                ],
            ),
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
#[path = "tests/accounts.rs"]
mod tests;
