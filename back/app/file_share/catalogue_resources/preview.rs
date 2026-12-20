//! Resolve only the exact live location of an owned Memory item. Provider
//! reads do not create new catalogue observations. Rebind before disclosure.
use super::*;
use crate::app::{
    console::ConsoleFiles,
    file_share::{self, ManagedDownload, connected, downloads},
};
use axum::{
    http::header,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Duration};
use tokio::{io::AsyncReadExt, sync::Semaphore, time::timeout};

const LIMIT: u64 = 512 * 1024 * 1024;
static SLOTS: Semaphore = Semaphore::const_new(2);

pub(super) fn routes() -> Router<AppState> {
    routes_at(cache::root())
}

#[derive(Clone)]
struct ThumbnailRoot(PathBuf);

fn routes_at(root: PathBuf) -> Router<AppState> {
    Router::new()
        .route(
            "/api/file-share/items/{item_id}/thumbnail",
            get(indexed_thumbnail),
        )
        .route(
            "/api/file-share/items/{item_id}/resources/{entry_id}/content",
            get(content),
        )
        .route(
            "/api/file-share/items/{item_id}/resources/{entry_id}/thumbnail",
            get(thumbnail),
        )
        .layer(axum::Extension(ThumbnailRoot(root)))
}

#[derive(Deserialize)]
struct Options {
    agent_id: i32,
    #[serde(default, deserialize_with = "boolean")]
    preview: Option<bool>,
    #[serde(default, deserialize_with = "boolean")]
    cached_only: Option<bool>,
}

fn boolean<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<bool>, D::Error> {
    let value = String::deserialize(input)?;
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" | "t" | "on" | "y" | "yes" => Ok(Some(true)),
        "false" | "0" | "f" | "off" | "n" | "no" => Ok(Some(false)),
        _ => Err(serde::de::Error::custom("Expected a boolean")),
    }
}

fn options(query: Result<Query<Options>, QueryRejection>) -> Result<Options, ApiError> {
    query
        .map(|Query(q)| q)
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid resource filters"))
}

#[derive(sqlx::FromRow, PartialEq)]
struct Location {
    connection_id: i32,
    binding_stamp: String,
    uri: String,
    generation: i32,
    file_sha256: Option<String>,
    fingerprint_version: Option<String>,
    source_version: Option<String>,
    journal: bool,
    protocol: Option<String>,
    service_id: i32,
    mail_stamp: Option<String>,
    descriptor: Value,
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Resource unavailable")
}

pub(crate) mod cache;
mod render;
pub(crate) use render::render_thumbnail;
mod providers;

use tokio::fs::File;
use tokio::io::AsyncSeekExt;

struct Request<'a> {
    state: &'a AppState,
    actor: &'a Actor,
    // Dream passes the exact revision previously admitted for a manual action.
    expected: Option<(&'a str, &'a str, &'a str)>,
    agent: i32,
    item: Uuid,
    entry: Option<Uuid>,
}

#[derive(PartialEq)]
struct Snapshot {
    location: Location,
    name: String,
    metadata: Value,
}

impl Location {
    fn key(&self, agent: i32, metadata: &Value) -> String {
        format!(
            "memory-file:v1:{agent}:{}:{}:{}:{}",
            self.binding_stamp,
            self.uri,
            self.file_sha256.as_deref().unwrap_or("None"),
            version(metadata)
        )
    }
    fn check(&self, metadata: &Value, limit: u64) -> Result<(), ApiError> {
        if metadata["size"].as_u64().is_some_and(|size| size > limit)
            || (self.file_sha256.is_some()
                && self.fingerprint_version.as_ref() != Some(&version(metadata)))
        {
            return Err(unavailable());
        }
        Ok(())
    }
}

// Graph navigation uses the authorized index, never inspect() or a provider.
// The detail routes still require a live check before opening a resource.
async fn indexed_thumbnail(
    State(state): State<AppState>,
    actor: Actor,
    axum::Extension(ThumbnailRoot(root)): axum::Extension<ThumbnailRoot>,
    Path(item): Path<Uuid>,
    query: Result<Query<Options>, QueryRejection>,
) -> Result<Response, ApiError> {
    let agent = options(query)?.agent_id;
    let request = Request {
        state: &state,
        actor: &actor,
        expected: None,
        agent,
        item,
        entry: None,
    };
    let (db, location) = request.locate().await?;
    db.commit().await?;
    location.check(&location.descriptor, LIMIT)?;
    if location.source_version.as_ref() != Some(&version(&location.descriptor)) {
        return Err(unavailable());
    }
    let Some(image) = cache::read(&root, &location.key(agent, &location.descriptor)).await else {
        return Ok((
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, "private, no-store")],
        )
            .into_response());
    };
    let (db, current) = request.locate().await?;
    db.commit().await?;
    if current != location {
        return Err(unavailable());
    }
    Ok(thumbnail_response(image))
}

impl Request<'_> {
    async fn locate(
        &self,
    ) -> Result<(sqlx::Transaction<'static, sqlx::Postgres>, Location), ApiError> {
        let privileges: &[&str] = if self.expected.is_some() {
            &["MEMORY_EDIT", "MEMORY_ADMIN"]
        } else {
            &["MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN"]
        };
        let (mut db, grants) = file_share::access::for_agent_with_grants(
            self.state,
            self.actor,
            &HeaderMap::new(),
            self.agent,
            privileges,
            &["MAIL_ACCESS", "MAIL_EDIT"],
        )
        .await?;
        let mail = file_share::access::any(&grants, &["MAIL_ACCESS", "MAIL_EDIT"]);
        static LOCATION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            let mail = include_str!("../mail_binding.sql")
                .replace("$5::boolean", "$4::boolean")
                .replace(
                    "coalesce(s.file_share_config->>'service','mail')='mail'",
                    "source.mail_prefix=CASE WHEN coalesce(s.file_share_config->>'service','mail')='mail' THEN '' ELSE 'mail/' END",
                );
            concat!(include_str!("../live_bindings.sql"), include_str!("preview/location.sql"))
                .replace("/* mail binding */", &mail)
        });
        let location = sqlx::query_as::<_, Location>(&LOCATION)
            .bind(self.agent)
            .bind(self.item)
            .bind(self.entry)
            .bind(mail)
            .fetch_optional(&mut *db)
            .await?
            .ok_or_else(unavailable)?;
        // Never initiate external archive verification from a graph read.
        if self.entry.is_none()
            && location.journal
            && !crate::app::messenger::check_archive(
                &mut db,
                self.agent,
                location.connection_id,
                &location.uri,
                self.state.encryption.as_deref(),
                &[],
            )
            .await?
        {
            return Err(unavailable());
        }
        if let Some(expected) = self.expected
            && expected
                != (
                    location.source_version.as_deref().unwrap_or(""),
                    location.binding_stamp.as_str(),
                    location.file_sha256.as_deref().unwrap_or(""),
                )
        {
            return Err(unavailable());
        }
        Ok((db, location))
    }

    async fn inspect(
        &self,
        download: bool,
        limit: u64,
    ) -> Result<(Snapshot, Option<File>), ApiError> {
        let (db, location) = self.locate().await?;
        let (name, metadata, file) =
            providers::source(self, db, &location, download, limit).await?;
        let snapshot = Snapshot {
            location,
            name,
            metadata,
        };
        snapshot.location.check(&snapshot.metadata, limit)?;
        Ok((snapshot, file))
    }

    async fn recheck(&self, first: &Snapshot) -> Result<(), ApiError> {
        let (current, _) = self.inspect(false, LIMIT).await?;
        if &current != first {
            return Err(unavailable());
        }
        // Reconfirm the human grant and binding after the last remote probe.
        let (db, last) = self.locate().await?;
        if last != first.location {
            return Err(unavailable());
        }
        db.commit().await?;
        Ok(())
    }

    async fn load(&self, limit: u64) -> Result<(Snapshot, ManagedDownload), ApiError> {
        let (snapshot, source) = self.inspect(true, limit).await?;
        let mut file = source.ok_or_else(unavailable)?;
        let size = file.metadata().await.map_err(|_| unavailable())?.len();
        if size > limit
            || snapshot.metadata["size"]
                .as_u64()
                .is_some_and(|n| n != size)
        {
            return Err(unavailable());
        }
        file.rewind().await.map_err(|_| unavailable())?;
        let mut hash = Sha256::new();
        let mut buf = vec![0; 65536];
        let mut count = 0;
        loop {
            let n = file.read(&mut buf).await.map_err(|_| unavailable())?;
            if n == 0 {
                break;
            }
            count += n as u64;
            if count > size {
                return Err(unavailable());
            }
            hash.update(&buf[..n]);
        }
        let sha256 = hex::encode(hash.finalize());
        if count != size
            || snapshot
                .location
                .file_sha256
                .as_ref()
                .is_some_and(|expected| expected != &sha256)
        {
            return Err(unavailable());
        }
        file.rewind().await.map_err(|_| unavailable())?;
        let source = ManagedDownload {
            file,
            name: snapshot.name.clone(),
            media_type: snapshot.metadata["media_type"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_owned(),
            size,
            sha256,
        };
        self.recheck(&snapshot).await?;
        Ok((snapshot, source))
    }

    async fn image(
        &self,
        root: &std::path::Path,
        cached_only: bool,
        force: bool,
    ) -> Result<Option<Vec<u8>>, ApiError> {
        let (snapshot, _) = self.inspect(false, LIMIT).await?;
        let key = snapshot.location.key(self.agent, &snapshot.metadata);
        let _guard = cache::generation(&key).await;
        if !force && let Some(data) = cache::read(root, &key).await {
            self.recheck(&snapshot).await?;
            return Ok(Some(data));
        }
        if cached_only {
            return Ok(None);
        }
        let (current, file) = self.load(LIMIT).await?;
        if snapshot != current {
            return Err(unavailable());
        }
        let image = timeout(Duration::from_secs(130), render_thumbnail(file))
            .await
            .ok()
            .flatten();
        self.recheck(&snapshot).await?;
        if let Some(data) = image.as_ref() {
            if !cache::write(root, &key, data).await && self.expected.is_some() {
                return Err(ApiError::internal());
            }
        }
        Ok(image)
    }
}
// Match the historical JSON separators and sorted scalar fields.
fn version(v: &Value) -> String {
    let fields = [
        "checksum",
        "etag",
        "is_collection",
        "media_type",
        "modified_at",
        "revision",
        "size",
    ]
    .map(|k| format!("\"{k}\": {}", v[k]));
    hex::encode(Sha256::digest(format!("{{{}}}", fields.join(", "))))
}

fn slot() -> Result<tokio::sync::SemaphorePermit<'static>, ApiError> {
    SLOTS
        .try_acquire()
        .map_err(|_| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Busy"))
}

async fn content(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((item, entry)): Path<(Uuid, Uuid)>,
    query: Result<Query<Options>, QueryRejection>,
) -> Result<Response, ApiError> {
    let q = options(query)?;
    let request = Request {
        state: &state,
        actor: &actor,
        expected: None,
        agent: q.agent_id,
        item,
        entry: Some(entry),
    };
    let _slot = slot()?;
    let (_, file) = timeout(Duration::from_secs(120), request.load(LIMIT))
        .await
        .map_err(|_| unavailable())??;
    // Catalogue media types are consumed by the Memory viewer, including
    // text/vnd.galaris.mail and formats not previewable by the file browser.
    use crate::core::http::file_response::{self, Disposition, Representation};
    let media = if file.media_type.starts_with("text/")
        && !file.media_type.to_ascii_lowercase().contains("charset=")
    {
        format!("{}; charset=utf-8", file.media_type)
    } else {
        file.media_type
    };
    file_response::serve(
        file.file,
        Representation {
            name: &file.name,
            media_type: &media,
            size: file.size,
            sha256: &file.sha256,
            disposition: if q.preview.unwrap_or(true) {
                Disposition::Inline
            } else {
                Disposition::Attachment
            },
            content_security_policy: Some("sandbox; default-src 'none'"),
        },
        &headers,
    )
    .await
}

async fn thumbnail(
    State(state): State<AppState>,
    actor: Actor,
    axum::Extension(ThumbnailRoot(root)): axum::Extension<ThumbnailRoot>,
    Path((item, entry)): Path<(Uuid, Uuid)>,
    query: Result<Query<Options>, QueryRejection>,
) -> Result<Response, ApiError> {
    let q = options(query)?;
    let request = Request {
        state: &state,
        actor: &actor,
        expected: None,
        agent: q.agent_id,
        item,
        entry: Some(entry),
    };
    let _slot = slot()?;
    let image = timeout(
        Duration::from_secs(150),
        request.image(&root, q.cached_only.unwrap_or(false), false),
    )
    .await
    .map_err(|_| unavailable())??
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Thumbnail unavailable"))?;
    Ok(thumbnail_response(image))
}

fn thumbnail_response(image: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/webp"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        image,
    )
        .into_response()
}

pub(crate) async fn catalogue_thumbnail(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    item: Uuid,
    entry: Uuid,
    expected: (&str, &str, &str),
    force: bool,
) -> Result<bool, ApiError> {
    let request = Request {
        state,
        actor,
        expected: Some(expected),
        agent,
        item,
        entry: Some(entry),
    };
    let _slot = slot()?;
    Ok(timeout(
        Duration::from_secs(150),
        request.image(&cache::root(), false, force),
    )
    .await
    .map_err(|_| unavailable())??
    .is_some())
}

#[test]
fn descriptor_version_ignores_display_names_but_tracks_changes() {
    let mut value = json!({"name":"Before","etag":"v1","size":12,"media_type":"text/plain","is_collection":false});
    let before = version(&value);
    value["name"] = json!("After");
    assert_eq!(version(&value), before);
    value["etag"] = json!("v2");
    assert_ne!(version(&value), before);
}

pub(crate) fn publish_thumbnail(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    cache::publish(path, data, true)
}

#[cfg(test)]
mod tests;

pub(in crate::app::file_share) async fn indexed_descriptor(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    item: Uuid,
    entry: Uuid,
    uri: &str,
    fingerprint: &str,
) -> Option<(String, Value)> {
    let request = Request {
        state,
        actor,
        expected: None,
        agent,
        item,
        entry: Some(entry),
    };
    let Ok((snapshot, _)) = request.inspect(false, u64::MAX).await else {
        return None;
    };
    (snapshot.location.uri == uri
        && snapshot.location.source_version.as_deref() == Some(fingerprint)
        && version(&snapshot.metadata) == fingerprint)
        .then_some((snapshot.name, snapshot.metadata))
}
