//! A machine capability identifies an input in one launch snapshot.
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
    app::process::capabilities::files::{FETCH, OPEN},
    core::{
        http::{
            ApiError, AppState,
            file_response::{self, Disposition, Representation},
            localized,
        },
        storage,
    },
};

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
    #[serde(default)]
    provider_resource: bool,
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
    let (agent, input) = Input::authorized(&mut tx, run, &file_id, &headers).await?;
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
    if input.provider_resource {
        let actor =
            super::external_admission::external_resources::actor(&mut tx, run, agent).await?;
        tx.commit().await?;
        let (_, response) = FETCH.emit((&state, Some(&actor), agent, input.uri.as_str()))
            .await.map_err(|_| ApiError::internal())??;
        // A provider may be slow. Recheck the token, expiry and scope
        // before any response bytes leave Galaris.
        let mut tx = state.pool.begin().await?;
        let (current, reference) = Input::authorized(&mut tx, run, &file_id, &headers).await?;
        if current != agent
            || reference.uri != input.uri
            || !reference.provider_resource
            || reference.expires_at < Utc::now()
        {
            return Err(unavailable());
        }
        super::external_admission::external_resources::actor(&mut tx, run, agent).await?;
        tx.commit().await?;
        check_expiry()?;
        return Ok(response);
    }
    let name = storage::display_name(&input.filename).ok_or_else(unavailable)?;
    // The launch capability never substitutes for live access to the source.
    crate::app::agent::lock_active_manager(&mut tx, agent)
        .await?
        .ok_or_else(unavailable)?;
    let root = root.ok_or_else(unavailable)?;
    let source = OPEN.emit((&mut tx, root.as_path(), agent, input.uri.as_str()))
        .await.map_err(|_| ApiError::internal())??.ok_or_else(unavailable)?;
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

impl Input {
    async fn authorized(
        db: &mut sqlx::PgConnection,
        run: Uuid,
        file_id: &str,
        headers: &HeaderMap,
    ) -> Result<(i32, Self), ApiError> {
        let (agent, expected, raw): (i32, String, Option<serde_json::Value>) = sqlx::query_as(
            "SELECT launcher_agent_id,callback_token,(
                 SELECT item FROM jsonb_array_elements(
                     CASE WHEN jsonb_typeof(launch_snapshot->'files')='array'
                          THEN launch_snapshot->'files' ELSE '[]'::jsonb END
                 ) AS files(item)
                 WHERE coalesce(launch_snapshot->>'version','1')='1' AND item->>'id'=$2
                   AND coalesce(item->>'kind','galaris_file_ref')='galaris_file_ref'
                 LIMIT 1
             )
             FROM public.process_runs WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(run)
        .bind(file_id)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(headers, ["Run not found.", "Exécution introuvable.", "未找到运行。"]),
            )
        })?;
        // Never disclose whether a slot exists or interpret its contents
        // until the capability for the locked run has been verified.
        if !super::external_callback::authenticated(db, headers, &expected).await? {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                localized(headers, [
                    "Invalid file token.",
                    "Jeton de fichier invalide.",
                    "文件令牌无效。",
                ]),
            ));
        }
        let raw = raw.ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                localized(headers, [
                    "This file does not belong to the run.",
                    "Ce fichier n’appartient pas à l’exécution.",
                    "此文件不属于该运行。",
                ]),
            )
        })?;
        let input = serde_json::from_value(raw).map_err(|_| ApiError::internal())?;
        Ok((agent, input))
    }
}

#[cfg(all(test, galaris_server))]
#[path = "tests/run_download/mod.rs"]
mod tests;
