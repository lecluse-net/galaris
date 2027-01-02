//! Private thumbnails of a specific editor snapshot or immutable attachment.
//! Rendering never holds a database connection. Publication reacquires the
//! original reader's rights and locks the resource against concurrent edits.
use crate::core::authorize::ActorGrants as _;
use super::{attachment_metadata, source};
use crate::{
    app::file_share::{self, thumbnail_cache as cache},
    core::{
        http::{ApiError, AppState, file_response},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::path::PathBuf;
use tokio::sync::Semaphore;
use uuid::Uuid;

pub(super) mod attachment;
type Render<'a, T> = crate::core::events::Reply<'a, Result<T, ApiError>>;

pub(crate) struct ThumbnailRenderer {
    pub document_id: fn(Uuid, &str, &str) -> Uuid,
    pub document: for<'a> fn(&'a str) -> Render<'a, Vec<u8>>,
    pub settings: for<'a> fn(&'a sqlx::PgPool) -> Render<'a, Value>,
    pub capture: for<'a> fn(Value, Value, Option<&'a str>, &'a [u8]) -> Render<'a, Vec<u8>>,
    pub target: fn(&[u8]) -> Option<String>,
}

pub(crate) static THUMBNAIL_RENDERER: std::sync::OnceLock<ThumbnailRenderer> =
    std::sync::OnceLock::new();

pub(super) fn renderer() -> &'static ThumbnailRenderer {
    #[cfg(test)]
    crate::bind_dream_consumers();
    THUMBNAIL_RENDERER.get().expect("Thumbnail renderer bound at startup")
}

#[cfg(test)]
#[path = "tests/thumbnail/mod.rs"]
mod tests;

const ACCESS: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const PRIVATE: &str = "private, no-store";
pub(super) static RENDERERS: Semaphore = Semaphore::const_new(2);
type Tx = Transaction<'static, Postgres>;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/documents/{document_id}/thumbnail",
            post(document)
                .get(current_thumbnail)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/documents/{document_id}/attachments/{attachment_id}/thumbnail",
            get(attachment::read),
        )
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid thumbnail request",
    )
}

fn response(bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/webp"),
            (header::CACHE_CONTROL, PRIVATE),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}

fn empty() -> Response {
    (StatusCode::NO_CONTENT, [(header::CACHE_CONTROL, PRIVATE)]).into_response()
}

#[derive(Deserialize)]
struct Context {
    agent_id: Option<i32>,
}

#[derive(Deserialize)]
struct Snapshot {
    html: String,
    revision: i32,
    lock_version: i32,
}

#[derive(sqlx::FromRow)]
struct Source {
    allowed: bool,
    agent_id: Option<i32>,
    document_format: String,
    revision: i32,
    lock_version: i32,
    content_hash: String,
    thumbnail_id: Option<Uuid>,
}

impl Snapshot {
    fn matches(&self, row: &Source) -> bool {
        (self.revision, self.lock_version) == (row.revision, row.lock_version)
    }
}

fn directory(document: Uuid) -> PathBuf {
    let key = document.to_string();
    cache::root()
        .join("documents")
        .join(&key[..2])
        .join(&key[2..4])
        .join(key)
}

fn path(document: Uuid, thumbnail: Uuid) -> PathBuf {
    directory(document).join(format!("{thumbnail}.webp"))
}

// Never scan a redirected directory when pruning a disposable cache.
fn ordinary_directory(path: &std::path::Path) -> bool {
    let root = cache::root();
    let Ok(relative) = path.strip_prefix(&root) else {
        return false;
    };
    let mut current = root;
    for part in relative {
        current.push(part);
        if !current.symlink_metadata().is_ok_and(|entry| entry.is_dir()) {
            return false;
        }
    }
    true
}

/// Called under the Document row lock. Leave unrelated previews intact.
pub(super) async fn cleanup(document: Uuid, keep: Option<Uuid>) {
    let legacy = cache::root().join("documents").join(document.to_string());
    let current = directory(document);
    let keep = keep.map(|id| format!("{id}.webp"));
    let _ = tokio::task::spawn_blocking(move || {
        for (dir, retained) in [(legacy, None), (current, keep)] {
            if !ordinary_directory(&dir) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if retained.as_deref() != Some(name)
                    && [".webp", ".png", ".revision.json"]
                        .iter()
                        .any(|suffix| name.ends_with(*suffix))
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
            let _ = std::fs::remove_dir(dir);
        }
    })
    .await;
}

struct Reader {
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    document: Uuid,
    agent: Option<i32>,
}

impl Reader {
    async fn lookup(&self, managed: bool, publishing: bool) -> Result<(Tx, Source), ApiError> {
        let mut tx = self.state.pool.begin().await?;
        self.actor
            .lock_grant(&mut tx, &self.headers, ACCESS)
            .await?;
        let missing = || ApiError::new(StatusCode::NOT_FOUND, "Document not found");
        if publishing {
            super::managed_write::lock_head(&mut tx, self.document).await?.ok_or_else(missing)?;
        }
        let (global, process_admin) =
            source::scope(&mut tx, &self.actor, self.agent, managed).await?;
        let row=sqlx::query_as::<_,Source>(concat!(
            include_str!("access.sql"),
            "SELECT a.allowed,a.agent_id,d.document_format,d.revision,d.lock_version,d.content_hash,d.thumbnail_id
             FROM access a JOIN public.documents d ON d.id=a.id"
        )).bind(self.document).bind(self.actor.user.id).bind(self.agent).bind(process_admin)
            .bind(global).bind(managed).fetch_optional(&mut *tx).await?.ok_or_else(missing)?;
        if !row.allowed {
            if managed {
                return Err(missing());
            }
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Document access denied",
            ));
        }
        Ok((tx, row))
    }

    async fn publish(
        &self,
        snapshot: &Snapshot,
        hash: &str,
        key: Uuid,
        bytes: Vec<u8>,
    ) -> Result<Response, ApiError> {
        let (mut tx, row) = self.lookup(false, true).await?;
        if !snapshot.matches(&row)
            || hash != row.content_hash
            || bytes.is_empty()
        {
            return Ok(empty());
        }
        let file = path(self.document, key);
        let bytes = tokio::task::spawn_blocking(move || {
            file_share::publish_thumbnail(&file, &bytes).map(|_| bytes)
        })
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|_| ApiError::internal())?;
        let publication = async {
            super::projection::set_thumbnail(&mut tx, self.document, key).await?;
            tx.commit().await
        }
        .await;
        // Also remove any unreferenced file after a failed pointer update.
        // A newer editor may already have published another version.
        if self.prune().await.is_err() {
            tracing::debug!("Document thumbnail cleanup unavailable");
        }
        publication?;
        Ok(response(bytes))
    }

    async fn prune(&self) -> Result<(), ApiError> {
        let mut tx = self.state.pool.begin().await?;
        let active:Option<Uuid>=sqlx::query_scalar(
            "SELECT thumbnail_id FROM public.documents WHERE id=$1 AND deleted_at IS NULL FOR UPDATE"
        ).bind(self.document).fetch_optional(&mut *tx).await?.flatten();
        cleanup(self.document, active).await;
        tx.commit().await?;
        Ok(())
    }
}

async fn current_thumbnail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    query: Result<Query<Context>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(context) = query.map_err(|_| invalid())?;
    let reader = Reader {
        state,
        actor,
        headers,
        document: id,
        agent: context.agent_id,
    };
    let (tx, row) = reader.lookup(reader.agent.is_none(), false).await?;
    tx.commit().await?;
    let Some(key) = row.thumbnail_id else {
        return Ok(empty());
    };
    let Some(bytes) = cached(id, key).await else {
        return Ok(empty());
    };
    let (tx, current) = reader.lookup(reader.agent.is_none(), false).await?;
    tx.commit().await?;
    if current.thumbnail_id != Some(key) || current.content_hash != row.content_hash {
        return Ok(empty());
    }
    Ok(response(bytes))
}

async fn document(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    query: Result<Query<Context>, QueryRejection>,
    body: Result<Json<Snapshot>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Query(context) = query.map_err(|_| invalid())?;
    let Json(snapshot) = body.map_err(|_| invalid())?;
    if snapshot.revision < 1
        || snapshot.lock_version < 1
        || snapshot.html.is_empty()
        || context.agent_id.is_some_and(|agent| agent < 1)
    {
        return Err(invalid());
    }
    let mut reader = Reader {
        state,
        actor,
        headers,
        document: id,
        agent: context.agent_id,
    };
    let (tx, row) = reader.lookup(reader.agent.is_none(), false).await?;
    tx.commit().await?;
    if row.document_format == "dataset" {
        return Ok(empty());
    }
    if !snapshot.matches(&row) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The document changed while preparing its thumbnail.",
        ));
    }
    reader.agent = row.agent_id;
    let key = (renderer().document_id)(id, &row.content_hash, &snapshot.html);
    if row.thumbnail_id == Some(key)
        && let Some(data) = cached(id, key).await
    {
        return Ok(response(data));
    }
    let _generation = cache::generation(&format!("document://{id}/thumbnail")).await;
    let Ok(_slot) = RENDERERS.acquire().await else {
        return Ok(empty());
    };
    let (tx, fresh) = reader.lookup(false, false).await?;
    tx.commit().await?;
    if !snapshot.matches(&fresh) || fresh.content_hash != row.content_hash {
        return Ok(empty());
    }
    if fresh.thumbnail_id == Some(key)
        && let Some(data) = cached(id, key).await
    {
        return Ok(response(data));
    }
    let Ok(bytes) = (renderer().document)(&snapshot.html).await else {
        return Ok(empty());
    };
    Ok(reader
        .publish(&snapshot, &row.content_hash, key, bytes)
        .await
        .unwrap_or_else(|_| empty()))
}

async fn cached(id: Uuid, key: Uuid) -> Option<Vec<u8>> {
    tokio::task::spawn_blocking(move || cache::bytes(&path(id, key)))
        .await
        .ok()
        .flatten()
}
