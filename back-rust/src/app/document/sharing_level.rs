//! Mutate a Document's own sharing intent under one authorization and version check.

use axum::{
    Json, Router,
    extract::{
        Path, Query, State as AxumState,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::{patch, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::share_directory::directory,
        share::{Kind, Policy, Principal, SingleGrantUpdate, State, Update, UpdateError},
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
        websocket,
    },
};

use super::{
    data_lifecycle::scoped_transaction,
    managed_write,
    manager_projection::{
        SharingEdit, change_document_agent_grant, edit_document_intent, set_document_global_access,
    },
};

const EDIT: &[&str] = &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/{document_id}/sharing-level", put(replace))
        .route("/api/documents/{document_id}/sharing", put(set_grant))
        .route(
            "/api/documents/{document_id}/collaborators/{agent_id}",
            put(set_collaborator).delete(remove_collaborator),
        )
        .route(
            "/api/documents/{document_id}/global-access",
            patch(set_global_access),
        )
}

#[derive(sqlx::FromRow)]
struct Context {
    share_id: Uuid,
    owner_user_id: Option<i32>,
    owner_agent_id: Option<i32>,
    agent_manager: Option<i32>,
    live_agent: bool,
    orphan_process: bool,
    revision: i32,
    lock_version: i32,
}

impl Context {
    fn owner(&self) -> Option<Principal> {
        self.owner_agent_id
            .map(|id| (Kind::Agent, id))
            .or_else(|| self.owner_user_id.map(|id| (Kind::User, id)))
    }

    fn can_manage(&self, user: i32, writer: &managed_write::Writer, admin: bool) -> bool {
        if self.orphan_process {
            return writer.process_admin;
        }
        admin
            || self.owner_user_id == Some(user)
            || self.live_agent && (writer.global || self.agent_manager == Some(user))
    }

    fn check_version(
        &self,
        revision: Option<i32>,
        lock_version: Option<i32>,
    ) -> Result<(), ApiError> {
        if revision.is_some_and(|revision| revision != self.revision)
            || lock_version.is_some_and(|lock| lock != self.lock_version)
            || self.lock_version == i32::MAX
        {
            return Err(conflict());
        }
        Ok(())
    }

    fn manager(&self) -> Option<i32> {
        self.owner_user_id.or(self.agent_manager)
    }
}

#[derive(Deserialize)]
struct GlobalUpdate {
    expected_revision: i32,
    expected_lock_version: Option<i32>,
    global_access: i32,
}

async fn set_global_access(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<GlobalUpdate>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(update) = body.map_err(|_| invalid("Invalid document global access"))?;
    if !(0..=2).contains(&update.global_access)
        || update.expected_revision < 1
        || update
            .expected_lock_version
            .is_some_and(|version| version < 1)
    {
        return Err(invalid("Invalid document global access or version"));
    }
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    let (context, writer) = editable_document(&mut tx, &actor, id).await?;
    context.check_version(Some(update.expected_revision), update.expected_lock_version)?;
    set_document_global_access(&mut tx, id, context.manager(), update.global_access)
        .await
        .map_err(update_error)?;
    finish_public_write(tx, id, &writer, context.lock_version).await
}

#[derive(Deserialize)]
struct AgentGrant {
    can_write: bool,
    expected_lock_version: Option<i32>,
}

async fn set_collaborator(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, agent)): Path<(Uuid, i32)>,
    body: Result<Json<AgentGrant>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(update) = body.map_err(|_| invalid("Invalid document collaborator grant"))?;
    if update
        .expected_lock_version
        .is_some_and(|version| version < 1)
    {
        return Err(invalid("Invalid document version"));
    }
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    let (context, writer) = editable_document(&mut tx, &actor, id).await?;
    require_managed_agent(&mut tx, &writer, agent).await?;
    context.check_version(None, update.expected_lock_version)?;
    if context.owner_agent_id == Some(agent) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The owner already has direct access to this document",
        ));
    }
    change_document_agent_grant(
        &mut tx,
        id,
        context.manager(),
        agent,
        Some(update.can_write),
    )
    .await
    .map_err(update_error)?;
    finish_public_write(tx, id, &writer, context.lock_version).await
}

#[derive(Deserialize)]
struct AgentGrantRemoval {
    expected_lock_version: Option<i32>,
}

async fn remove_collaborator(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, agent)): Path<(Uuid, i32)>,
    query: Result<Query<AgentGrantRemoval>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(update) = query.map_err(|_| invalid("Invalid document version"))?;
    if update
        .expected_lock_version
        .is_some_and(|version| version < 1)
    {
        return Err(invalid("Invalid document version"));
    }
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    let (context, writer) = editable_document(&mut tx, &actor, id).await?;
    require_managed_agent(&mut tx, &writer, agent).await?;
    context.check_version(None, update.expected_lock_version)?;
    let effect = change_document_agent_grant(&mut tx, id, context.manager(), agent, None)
        .await
        .map_err(update_error)?;
    if effect.intent_changed {
        finish_public_write(tx, id, &writer, context.lock_version).await
    } else {
        finish_public_response(tx, id, &writer, effect.projection_changed).await
    }
}

async fn require_managed_agent(
    tx: &mut Transaction<'_, Postgres>,
    writer: &managed_write::Writer,
    agent: i32,
) -> Result<(), ApiError> {
    sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND ($2 OR user_id=$3) FOR SHARE",
    )
    .bind(agent)
    .bind(writer.global)
    .bind(writer.user)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Agent not found"))?;
    Ok(())
}

async fn finish_public_write(
    mut tx: Transaction<'_, Postgres>,
    id: Uuid,
    writer: &managed_write::Writer,
    previous_version: i32,
) -> Result<Json<Value>, ApiError> {
    advance_version(&mut tx, writer.user, id, previous_version).await?;
    finish_public_response(tx, id, writer, true).await
}

async fn finish_public_response(
    mut tx: Transaction<'_, Postgres>,
    id: Uuid,
    writer: &managed_write::Writer,
    notify: bool,
) -> Result<Json<Value>, ApiError> {
    let response = writer.public_if_visible(&mut tx, id).await?;
    if notify && let Some(document) = &response {
        websocket::notify(
            &mut tx,
            "document.update",
            None,
            json!({
                "id":id, "node_kind":"document", "owner_agent_id":document["owner_agent_id"],
                "owner_user_id":document["owner_user_id"], "revision":document["revision"],
                "lock_version":document["lock_version"], "media_type":document["media_type"],
                "content_profile":document["content_profile"],
                "content_profile_version":document["content_profile_version"],
            }),
        )
        .await?;
    }
    if notify {
        websocket::notify(&mut tx, "document.invalidate", None, json!({})).await?;
    }
    // An authorized revocation can remove the writer's only read path.
    // Commit the policy, but do not return a Document they can no longer read.
    tx.commit().await?;
    response.map(Json).ok_or_else(unavailable)
}

async fn replace(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<State>, ApiError> {
    let Json(update) = body.map_err(|_| invalid("Invalid sharing request"))?;
    write(&state, &actor, &headers, id, SharingEdit::Replace(update)).await
}

async fn set_grant(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<SingleGrantUpdate>, JsonRejection>,
) -> Result<Json<State>, ApiError> {
    let Json(update) = body.map_err(|_| invalid("Invalid sharing request"))?;
    write(&state, &actor, &headers, id, SharingEdit::SetGrant(update)).await
}

async fn write(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    edit: SharingEdit,
) -> Result<Json<State>, ApiError> {
    if !edit.valid_input() {
        return Err(invalid("Invalid sharing request"));
    }
    let mut tx = scoped_transaction(state, actor, headers, EDIT, true).await?;
    let response = edit_in(&mut tx, actor, id, edit).await?;
    tx.commit().await?;
    response.map(Json).ok_or_else(unavailable)
}

async fn editable_document(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
) -> Result<(Context, managed_write::Writer), ApiError> {
    let context: Context = sqlx::query_as(
        "SELECT d.share_id,d.owner_user_id,d.owner_agent_id,d.revision,d.lock_version,
                a.user_id AS agent_manager,a.id IS NOT NULL AS live_agent,
                d.document_format='process' AND a.id IS NULL
                  AND NOT EXISTS (SELECT FROM public.users u WHERE u.id=d.owner_user_id AND u.is_active)
                    AS orphan_process
         FROM public.documents d
         JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document'
         LEFT JOIN public.agents a ON a.id=d.owner_agent_id AND a.deleted_at IS NULL
         WHERE d.id=$1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL FOR UPDATE OF d,s",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(denied)?;
    let writer = managed_write::find(tx, actor, id, true)
        .await?
        .ok_or_else(denied)?;
    let admin = authorize::lock_any(tx, actor.user.id, actor.role_id, &["DOCUMENT_ADMIN"]).await?;
    if !context.can_manage(actor.user.id, &writer, admin) {
        return Err(denied());
    }
    Ok((context, writer))
}

async fn edit_in(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    edit: SharingEdit,
) -> Result<Option<State>, ApiError> {
    let (context, writer) = editable_document(tx, actor, id).await?;
    context.check_version(None, Some(edit.expected_version()))?;
    let owner = context.owner();
    let policy = Policy::read(tx, context.share_id, "document")
        .await?
        .ok_or_else(unavailable)?;
    let candidates = directory(tx).await?;
    let current = policy.state(&candidates, owner, true, context.lock_version);
    edit_document_intent(tx, id, context.manager(), &current, edit)
        .await
        .map_err(update_error)?;
    // The projector consumes a version for effective changes. A successful
    // command also advances the source version when its effect is masked.
    let version = advance_version(tx, actor.user.id, id, context.lock_version).await?;
    websocket::notify(tx, "document.invalidate", None, json!({})).await?;

    // An administrator acting through a write grant can revoke their own
    // read path. Commit the change without returning the revoked policy.
    let readable: bool = sqlx::query_scalar(concat!(
        include_str!("access.sql"),
        "SELECT allowed FROM access",
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(None::<i32>)
    .bind(writer.process_admin)
    .bind(writer.global)
    .bind(true)
    .fetch_one(&mut **tx)
    .await?;
    if !readable {
        return Ok(None);
    }
    let policy = Policy::read(tx, context.share_id, "document")
        .await?
        .ok_or_else(unavailable)?;
    Ok(Some(policy.state(&candidates, owner, true, version)))
}

async fn advance_version(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    id: Uuid,
    version: i32,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE public.documents SET lock_version=greatest(lock_version,$2::integer+1),
                updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1 RETURNING lock_version",
    )
    .bind(id)
    .bind(version)
    .bind(user)
    .fetch_one(&mut **tx)
    .await
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Document not found")
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Only the owner can manage sharing")
}

fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Document sharing changed; reload and retry",
    )
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn update_error(error: UpdateError) -> ApiError {
    match error {
        UpdateError::NotManager => denied(),
        UpdateError::Conflict => conflict(),
        UpdateError::UnknownRecipient => {
            ApiError::new(StatusCode::NOT_FOUND, "Collaborator not found")
        }
        UpdateError::Invalid(message) => invalid(message),
        UpdateError::Database(cause) => cause.into(),
    }
}
