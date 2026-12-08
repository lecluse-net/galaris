//! Read the same effective policy displayed by the shared permissions editor.

use axum::{
    Json, Router,
    extract::{Path, State as AxumState},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    app::{
        agent::share_directory,
        share::{Kind, Policy, Principal, State},
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

use super::{agent_library::read_scope, source};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/{document_id}/sharing", get(document))
        .route("/api/documents/tags/{tag_id}/sharing", get(folder))
}

fn unavailable(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Document or folder not found.",
                "Document ou dossier introuvable.",
                "未找到文档或文件夹。",
            ],
        ),
    )
}

#[derive(sqlx::FromRow)]
struct Context {
    share_id: Uuid,
    owner_agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    lock_version: i32,
    can_manage: bool,
}

async fn document(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<State>, ApiError> {
    let (mut tx, _) = read_scope(&state, &actor, &headers).await?;
    let (global, process_admin) = source::scope(&mut tx, &actor, None, true).await?;
    let admin = authorize::check_any_in(&mut *tx, &actor, &["DOCUMENT_ADMIN"]).await?;
    let context: Context = sqlx::query_as(concat!(
        include_str!("access.sql"),
        "SELECT a.share_id,a.owner_agent_id,a.owner_user_id,d.lock_version,
           NOT a.read_only AND CASE WHEN a.orphan_process THEN $4 ELSE
             ($7 OR COALESCE(a.owner_user_id=$2,false) OR EXISTS (
               SELECT FROM candidates WHERE agent_id=a.owner_agent_id
             )) END AS can_manage
         FROM access a JOIN public.documents d ON d.id=a.id WHERE a.allowed"
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(None::<i32>)
    .bind(process_admin)
    .bind(global)
    .bind(true)
    .bind(admin)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| unavailable(&headers))?;
    let owner = context
        .owner_agent_id
        .map(|id| (Kind::Agent, id))
        .or_else(|| context.owner_user_id.map(|id| (Kind::User, id)));
    let output = policy(
        &mut tx,
        context.share_id,
        owner,
        context.can_manage,
        context.lock_version,
        &headers,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(output))
}

async fn folder(
    AxumState(state): AxumState<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<State>, ApiError> {
    let (mut tx, _) = read_scope(&state, &actor, &headers).await?;
    // Sharing a collection never grants authority to administer its policy.
    let (share, version): (Uuid, i32) = sqlx::query_as(
        "SELECT share_id,lock_version FROM public.document_tags
         WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(actor.user.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| unavailable(&headers))?;
    let output = policy(
        &mut tx,
        share,
        Some((Kind::User, actor.user.id)),
        true,
        version,
        &headers,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(output))
}

async fn policy(
    db: &mut PgConnection,
    share: Uuid,
    owner: Option<Principal>,
    manage: bool,
    version: i32,
    headers: &HeaderMap,
) -> Result<State, ApiError> {
    let policy = Policy::read(db, share, "document")
        .await?
        .ok_or_else(|| unavailable(headers))?;
    let directory = share_directory::directory(db).await?;
    Ok(policy.state(&directory, owner, manage, version))
}
