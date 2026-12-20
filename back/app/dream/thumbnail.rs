//! Foreground thumbnails. Commit a short lease before rendering and recheck
//! the permission and exact source again before publishing the derivative.
pub(super) mod render;
use super::{
    actions::{self, Item},
    manual,
    receipts::{Manual, ManualState},
};
use crate::{
    app::{document::projection, file_share},
    core::{
        http::{ApiError, AppState},
        storage,
        user::Actor,
    },
};
use axum::{
    Json,
    http::{HeaderMap, StatusCode},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

type Tx = Transaction<'static, Postgres>;

pub(super) struct Request {
    pub(super) state: AppState,
    pub(super) actor: Actor,
    pub(super) headers: HeaderMap,
    pub(super) agent: i32,
    pub(super) id: Uuid,
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Action is unavailable for this node",
    )
}
fn changed() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Thumbnail source changed")
}
fn failed() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "Thumbnail rendering failed")
}

fn root() -> PathBuf {
    std::env::var_os("GALARIS_THUMBNAIL_ROOT")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/data/thumbnails"))
}

fn document_path(id: Uuid, thumbnail: Uuid) -> PathBuf {
    let key = id.to_string();
    root()
        .join("documents")
        .join(&key[..2])
        .join(&key[2..4])
        .join(key)
        .join(format!("{thumbnail}.webp"))
}

fn reference_path(reference: &str) -> PathBuf {
    let digest = hex::encode(Sha256::digest(reference));
    root()
        .join(&digest[..2])
        .join(&digest[2..4])
        .join(format!("{digest}.webp"))
}

pub(crate) fn document_thumbnail(id: Uuid, hash: &str, html: &str) -> Uuid {
    let digest = hex::encode(Sha256::digest(html));
    Uuid::new_v5(&id, format!("first-page-webp/{hash}/{digest}").as_bytes())
}

async fn publish(path: PathBuf, data: Vec<u8>) -> Result<(), ApiError> {
    if data.is_empty() || data.len() > 5 * 1024 * 1024 {
        return Err(failed());
    }
    tokio::task::spawn_blocking(move || file_share::publish_thumbnail(&path, &data))
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed())
}

impl Request {
    async fn current(&self, db: &mut Tx) -> Result<Item, ApiError> {
        manual::authorize(
            db,
            &self.state,
            &self.actor,
            &self.headers,
            self.agent,
            self.id,
        )
        .await
    }

    async fn document_source(
        &self,
        db: &mut Tx,
        snapshot: &Value,
        publishing: bool,
    ) -> Result<(String, Option<Uuid>), ApiError> {
        projection::thumbnail_source(
            db,
            self.id,
            snapshot["revision"].as_i64(),
            snapshot["lock_version"].as_i64(),
            self.agent,
            self.actor.user.id,
            publishing,
        )
        .await?
        .ok_or_else(changed)
    }

    async fn document(&self, snapshot: &Value) -> Result<(), ApiError> {
        let html = snapshot["html"].as_str().ok_or_else(unavailable)?;
        let mut db = self.state.pool.begin().await?;
        let (hash, _) = self.document_source(&mut db, snapshot, false).await?;
        db.commit().await?;
        let thumbnail = document_thumbnail(self.id, &hash, html);
        let image = render::document(html).await?;
        let mut db = self.state.pool.begin().await?;
        self.current(&mut db).await?;
        let (fresh, old) = self.document_source(&mut db, snapshot, true).await?;
        if fresh != hash {
            return Err(changed());
        }
        publish(document_path(self.id, thumbnail), image).await?;
        if old != Some(thumbnail) {
            projection::set_thumbnail(&mut db, self.id, thumbnail).await?;
        }
        db.commit().await?;
        if let Some(previous) = old.filter(|p| *p != thumbnail) {
            // A concurrent save may have selected the old thumbnail again.
            let mut db = self.state.pool.begin().await?;
            let active = projection::lock_thumbnail(&mut db, self.id).await?;
            if active != Some(previous) {
                let _ = tokio::fs::remove_file(document_path(self.id, previous)).await;
            }
        }
        Ok(())
    }

    async fn attachment(&self, descriptor: &Value) -> Result<(), ApiError> {
        let id: Uuid =
            serde_json::from_value(descriptor["attachment_id"].clone()).map_err(|_| changed())?;
        let parent: Uuid =
            serde_json::from_value(descriptor["document_id"].clone()).map_err(|_| changed())?;
        let settings = render::settings(&self.state.pool).await?;
        let mut db = self.state.pool.begin().await?;
        let path = storage::configured_file_root().ok_or_else(failed)?;
        let bytes = storage::read_immutable_file(&mut db, &path, id)
            .await
            .map_err(|_| changed())?;
        db.commit().await?;
        let owner = if descriptor["agent_id"].is_null() {
            json!({"user_id":self.actor.user.id})
        } else {
            json!({"agent_id":self.agent})
        };
        let (image, url) = render::attachment(bytes, descriptor, settings, owner).await?;
        let mut db = self.state.pool.begin().await?;
        let current = self.current(&mut db).await?;
        if current.descriptor.as_ref() != Some(descriptor) {
            return Err(changed());
        }
        if !projection::lock_thumbnail_attachment(
            &mut db,
            id,
            parent,
            self.id,
            self.agent,
            self.actor.user.id,
            descriptor["sha256"].as_str(),
        )
        .await?
        {
            return Err(changed());
        }
        let key = url.unwrap_or_else(|| format!("document://{parent}/attachments/{id}"));
        publish(reference_path(&key), image).await?;
        db.commit().await?;
        Ok(())
    }

    async fn render(&self, node: Item, snapshot: Value) -> Result<(), ApiError> {
        static CAPTURES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _slot = CAPTURES.acquire().await.map_err(|_| failed())?;
        match node.node_kind.as_str() {
            "document" => self.document(&snapshot).await,
            "attachment" => self.attachment(&node.descriptor.ok_or_else(changed)?).await,
            "file" => {
                let entry = actions::catalogue(&self.state, &self.actor, self.agent, self.id)
                    .await?
                    .ok_or_else(changed)?;
                if !actions::media_actions(&entry.descriptor).contains(&"thumbnail") {
                    return Err(unavailable());
                }
                let expected = (
                    entry.source_version.as_deref().unwrap_or(""),
                    entry.binding_stamp.as_str(),
                    entry.file_sha256.as_deref().unwrap_or(""),
                );
                if !file_share::catalogue_thumbnail(
                    &self.state,
                    &self.actor,
                    self.agent,
                    self.id,
                    entry.location_id,
                    expected,
                    true,
                )
                .await?
                {
                    return Err(failed());
                }
                Ok(())
            }
            _ => Err(unavailable()),
        }
    }
}

pub(super) async fn run(
    request: Request,
    reservation: Manual,
    mut db: Tx,
    node: Item,
    snapshot: Value,
    context: super::events::Context,
) -> Result<Json<Value>, ApiError> {
    match node.node_kind.as_str() {
        "document" if matches!(node.document_format.as_deref(), Some("text" | "html")) => {
            if snapshot.is_null() {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "A saved document snapshot is required",
                ));
            }
        }
        "attachment"
            if node
                .descriptor
                .as_ref()
                .is_some_and(|d| actions::media_actions(d).contains(&"thumbnail")) => {}
        "file" => {}
        _ => return Err(unavailable()),
    }
    let budget = manual::budget_seconds(&mut db).await?;
    let receipt = reservation
        .commit(db, context, ManualState::Thumbnail { seconds: budget })
        .await?;
    // Complete the receipt even if the HTTP caller disconnects during capture.
    tokio::spawn(async move {
        let result = tokio::time::timeout(
            Duration::from_secs_f64(budget),
            request.render(node, snapshot),
        )
        .await
        .unwrap_or_else(|_| Err(failed()));
        if !Manual::finish_thumbnail(&request.state.pool, receipt, result.is_ok()).await? {
            return Err(changed());
        }
        result?;
        Ok(Json(json!({"receipt_id":receipt,"result_count":1})))
    })
    .await
    .map_err(|_| failed())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn submitted_html_and_persisted_content_are_part_of_the_cache_key() {
        let id = Uuid::new_v4();
        let key = document_thumbnail(id, "hash", "<p>First</p>");
        assert_eq!(key, document_thumbnail(id, "hash", "<p>First</p>"));
        assert_ne!(key, document_thumbnail(id, "hash", "<p>Second</p>"));
        assert_ne!(key, document_thumbnail(id, "other", "<p>First</p>"));
        assert!(document_path(id, key).ends_with(format!("{id}/{key}.webp")));
    }
}
