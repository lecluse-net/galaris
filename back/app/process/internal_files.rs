//! Native attachments are authorized by the parent run, even after completion.
use std::path::PathBuf;

use axum::{
    Extension, Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};
use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;

use super::variable_history::{Access, require_run};
use crate::core::{
    http::{
        ApiError, AppState,
        file_response::{self, Disposition, Representation},
    },
    storage::{self, DiskIdentity},
    user::Actor,
};

#[derive(Clone)]
struct Root(Option<PathBuf>);

pub(super) fn routes() -> Router<AppState> {
    with_root(storage::configured_file_root())
}

fn with_root(root: Option<PathBuf>) -> Router<AppState> {
    Router::new()
        .route(
            "/api/processes/internal/runs/{id}/files/{file_id}",
            get(download).patch(rename),
        )
        .layer(Extension(Root(root)))
}

#[derive(Deserialize)]
struct Viewer {
    agent_id: Option<i32>,
}

#[derive(Deserialize)]
struct Rename {
    name: String,
}

type Ids = Result<Path<(Uuid, Uuid)>, PathRejection>;
type Filters = Result<Query<Viewer>, QueryRejection>;

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Run attachment not found")
}

#[derive(sqlx::FromRow)]
struct Attachment {
    id: Uuid,
    name: String,
    media_type: String,
    size_bytes: i64,
    sha256: String,
}

async fn attachment(
    db: &mut PgConnection,
    actor: &Actor,
    headers: &HeaderMap,
    ids: Ids,
    filters: Filters,
    access: Access,
) -> Result<Attachment, ApiError> {
    let invalid = |_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid run attachment");
    let Path((run, file)) = ids.map_err(invalid)?;
    let Query(viewer) =
        filters.map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent"))?;
    let lock = if matches!(access, Access::Control) {
        "FOR NO KEY UPDATE OF f"
    } else {
        "FOR SHARE OF f"
    };
    require_run(db, actor, headers, run, viewer.agent_id, access).await?;
    let global = crate::core::authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = viewer.agent_id.is_none()
        && crate::core::authorize::check_any_in(&mut *db, actor, &["PROCESS_ADMIN"]).await?;
    let scope = super::run_access::file_scope();
    sqlx::query_as(&format!(
        "{scope} SELECT f.id,f.name,f.media_type,f.size_bytes,f.sha256
         FROM public.process_run_files link JOIN public.files f ON f.id=link.file_id
         WHERE link.id IN (SELECT id FROM readable_files) AND f.id=$6 AND link.uri COLLATE \"C\"=$7
           AND link.deleted_at IS NULL AND f.deleted_at IS NULL AND f.purged_at IS NULL
           AND f.backend='disk' AND f.storage_key=$8
         FOR SHARE OF link {lock}"
    ))
    .bind(run)
    .bind(actor.user.id).bind(global).bind(viewer.agent_id).bind(admin)
    .bind(file)
    .bind(format!("galaris://processes/runs/{run}/attachments/{file}"))
    .bind(storage::file_key(file))
    .fetch_optional(db)
    .await
    .map_err(|error| {
        if error
            .as_database_error()
            .and_then(|db| db.code())
            .as_deref()
            == Some("40001")
        {
            ApiError::new(
                StatusCode::CONFLICT,
                "Run attachment changed, retry the request",
            )
        } else {
            ApiError::from(error)
        }
    })?
    .ok_or_else(missing)
}

async fn download(
    State(state): State<AppState>,
    actor: Actor,
    Extension(Root(root)): Extension<Root>,
    headers: HeaderMap,
    ids: Ids,
    filters: Filters,
) -> Result<Response, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let item = attachment(&mut tx, &actor, &headers, ids, filters, Access::Read).await?;
    let size = u64::try_from(item.size_bytes).map_err(|_| missing())?;
    let disk = DiskIdentity::select(&mut tx, &root.ok_or_else(missing)?)
        .await
        .map_err(|_| missing())?;
    let handle = disk
        .open_for_stream(item.id, size)
        .await
        .map_err(|_| missing())?;
    tx.commit().await?;
    file_response::serve(
        tokio::fs::File::from_std(handle),
        Representation {
            name: &item.name,
            media_type: &item.media_type,
            size,
            sha256: &item.sha256,
            disposition: Disposition::Attachment,
            content_security_policy: None,
        },
        &headers,
    )
    .await
}

async fn rename(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    ids: Ids,
    filters: Filters,
    body: Result<Json<Rename>, JsonRejection>,
) -> Result<Json<()>, ApiError> {
    let name = body
        .ok()
        .and_then(|Json(data)| storage::display_name(&data.name))
        .ok_or_else(|| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid file name"))?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let item = attachment(&mut tx, &actor, &headers, ids, filters, Access::Control).await?;
    if item.name != name {
        sqlx::query("UPDATE public.files SET name=$2,updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1")
            .bind(item.id)
            .bind(name)
            .bind(actor.user.id)
            .execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Json(()))
}

#[cfg(test)]
mod tests;
