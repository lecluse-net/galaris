use std::path::PathBuf;

use axum::{
    Extension, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{
        ApiError, AppState,
        file_response::{self, Disposition, Representation},
        localized,
    },
    storage::configured_file_root,
    user::Actor,
};

use super::managed::{self, ManagedError};

pub(super) fn routes() -> Router<AppState> {
    routes_with_root(configured_file_root())
}

#[derive(Clone)]
struct StorageRoot(Option<PathBuf>);

fn routes_with_root(root: Option<PathBuf>) -> Router<AppState> {
    Router::new()
        .route("/api/file-share/files/{file_id}/content", get(download))
        .layer(Extension(StorageRoot(root)))
}

#[derive(Deserialize)]
struct AgentQuery {
    agent_id: i32,
}

async fn download(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(file_id): Path<String>,
    Query(query): Query<AgentQuery>,
    Extension(StorageRoot(root)): Extension<StorageRoot>,
) -> Result<Response, ApiError> {
    let mut db = state.pool.begin().await?;
    if !authorize::lock_any(
        &mut db,
        actor.user.id,
        actor.role_id,
        &["FILE_ACCESS", "FILE_EDIT"],
    )
    .await?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "File privilege required",
                    "Privilège Fichiers requis",
                    "需要文件访问权限",
                ],
            ),
        ));
    }
    let file_id = Uuid::parse_str(&file_id)
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid file UUID"))?;
    let global =
        authorize::lock_any(&mut db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    if sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(query.agent_id)
    .bind(actor.user.id)
    .bind(global)
    .fetch_optional(&mut *db)
    .await?
    .is_none()
    {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Agent not found", "Agent introuvable", "找不到智能体"],
            ),
        ));
    }
    let root = root.ok_or_else(|| unavailable(&headers))?;
    let file = managed::open_owned(&mut db, &root, query.agent_id, file_id)
        .await
        .map_err(|error| match error {
            ManagedError::Database(cause) => cause.into(),
            ManagedError::Storage(cause) => {
                tracing::warn!(error_kind = ?std::mem::discriminant(&cause), "Managed file could not be opened");
                unavailable(&headers)
            }
            ManagedError::Invalid | ManagedError::Unavailable => unavailable(&headers),
        })?;
    db.commit().await?;
    file_response::serve(
        file.file,
        Representation {
            name: &file.name,
            media_type: &file.media_type,
            size: file.size,
            sha256: &file.sha256,
            disposition: Disposition::Attachment,
            content_security_policy: None,
        },
        &headers,
    )
    .await
}

fn unavailable(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Managed file unavailable",
                "Fichier géré indisponible",
                "托管文件不可用",
            ],
        ),
    )
}

#[cfg(test)]
mod tests;
