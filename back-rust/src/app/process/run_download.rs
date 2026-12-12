//! A machine capability identifies an input in one launch snapshot.
//! Keep Python serving coexistence until all external URI providers are available.
use std::path::PathBuf;

use axum::{
    Extension, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    app::file_share,
    core::{
        http::{
            ApiError, AppState,
            file_response::{self, Disposition, Representation},
            localized,
        },
        storage,
    },
};

const MAX_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone)]
struct Root(Option<PathBuf>);

pub(super) fn routes() -> Router<AppState> {
    with_root(storage::configured_file_root())
}

fn with_root(root: Option<PathBuf>) -> Router<AppState> {
    Router::new()
        .route("/api/processes/runs/{id}/files/{file_id}", get(download))
        .layer(Extension(Root(root)))
}

#[derive(Deserialize)]
struct Input {
    #[serde(alias = "path")]
    uri: String,
    filename: String,
    content_type: String,
    expires_at: DateTime<Utc>,
}

async fn download(
    State(state): State<AppState>,
    Extension(Root(root)): Extension<Root>,
    Path((run, file_id)): Path<(Uuid, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let mut tx = state.pool.begin().await?;
    let (agent, expected): (i32, String) = sqlx::query_as(
        "SELECT launcher_agent_id,callback_token FROM public.process_runs
         WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(run)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Run not found.", "Exécution introuvable.", "未找到运行。"],
            ),
        )
    })?;
    if !super::external_callback::authenticated(&mut tx, &headers, &expected).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Invalid file token.",
                    "Jeton de fichier invalide.",
                    "文件令牌无效。",
                ],
            ),
        ));
    }
    let sqlx::types::Json(input): sqlx::types::Json<Input> = sqlx::query_scalar(
        "SELECT item FROM public.process_runs r
         CROSS JOIN LATERAL jsonb_array_elements(
             CASE WHEN jsonb_typeof(launch_snapshot->'files')='array'
                  THEN launch_snapshot->'files' ELSE '[]'::jsonb END
         ) AS files(item)
         WHERE r.id=$1 AND coalesce(launch_snapshot->>'version','1')='1'
           AND item->>'id'=$2 AND coalesce(item->>'kind','galaris_file_ref')='galaris_file_ref'
         LIMIT 1",
    )
    .bind(run)
    .bind(file_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "This file does not belong to the run.",
                    "Ce fichier n’appartient pas à l’exécution.",
                    "此文件不属于该运行。",
                ],
            ),
        )
    })?;
    let check_expiry = || {
        if input.expires_at < Utc::now() {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                localized(
                    &headers,
                    [
                        "The file reference has expired.",
                        "La référence du fichier a expiré.",
                        "文件引用已过期。",
                    ],
                ),
            ))
        } else {
            Ok(())
        }
    };
    check_expiry()?;
    let unavailable = || ApiError::new(StatusCode::NOT_FOUND, "Run resource unavailable");
    let file = file_share::managed::file_id(&input.uri).ok_or_else(unavailable)?;
    let name = storage::display_name(&input.filename).ok_or_else(unavailable)?;
    // The launch capability never substitutes for live access to the source.
    sqlx::query(
        "SELECT a.id FROM public.agents a JOIN public.users u ON u.id=a.user_id
         WHERE a.id=$1 AND a.deleted_at IS NULL AND u.is_active FOR SHARE OF a,u",
    )
    .bind(agent)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(unavailable)?;
    let source =
        file_share::open_managed_file(&mut tx, &root.ok_or_else(unavailable)?, agent, file).await?;
    if source.size > MAX_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Resource exceeds the size limit",
        ));
    }
    check_expiry()?;
    tx.commit().await?;
    file_response::serve(
        source.file,
        Representation {
            name: &name,
            media_type: &input.content_type,
            size: source.size,
            sha256: &source.sha256,
            disposition: Disposition::Attachment,
            content_security_policy: None,
        },
        &headers,
    )
    .await
}

#[cfg(test)]
mod tests;
