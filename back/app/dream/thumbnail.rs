//! Foreground thumbnails. Commit a short lease before rendering and recheck
//! the permission and exact source again before publishing the derivative.
pub(super) mod render;
use super::{
    actions::{self, Item},
    findings::setting,
    manual,
};
use crate::{
    app::file_share,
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
        let lock = if publishing { "FOR UPDATE" } else { "" };
        let sql = format!(
            "SELECT content_hash,thumbnail_id FROM public.documents WHERE id=$1
           AND document_format IN ('text','html') AND deleted_at IS NULL AND revision=$2
           AND lock_version=$3 AND (owner_agent_id=$4 OR owner_user_id=$5) {lock}"
        );
        Ok(sqlx::query_as(&sql)
            .bind(self.id)
            .bind(snapshot["revision"].as_i64())
            .bind(snapshot["lock_version"].as_i64())
            .bind(self.agent)
            .bind(self.actor.user.id)
            .fetch_optional(&mut **db)
            .await?
            .ok_or_else(changed)?)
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
        sqlx::query("UPDATE public.documents SET thumbnail_id=$2 WHERE id=$1")
            .bind(self.id)
            .bind(thumbnail)
            .execute(&mut *db)
            .await?;
        db.commit().await?;
        if let Some(previous) = old.filter(|p| *p != thumbnail) {
            // A concurrent save may have selected the old thumbnail again.
            let mut db = self.state.pool.begin().await?;
            let active: Option<Uuid> = sqlx::query_scalar(
                "SELECT thumbnail_id FROM public.documents WHERE id=$1 FOR SHARE",
            )
            .bind(self.id)
            .fetch_optional(&mut *db)
            .await?
            .flatten();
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
        let mut db = self.state.pool.begin().await?;
        let settings = render::settings(&mut db).await?;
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
        let live = sqlx::query(
            "SELECT a.id FROM public.document_attachments a
            JOIN public.documents d ON d.id=a.document_id JOIN public.files f ON f.id=a.id
            WHERE a.id=$1 AND a.document_id=$2 AND a.memory_item_id=$3 AND a.active
            AND d.deleted_at IS NULL AND (d.owner_agent_id=$4 OR d.owner_user_id=$5)
            AND f.sha256=$6 AND f.deleted_at IS NULL AND f.purged_at IS NULL FOR SHARE",
        )
        .bind(id)
        .bind(parent)
        .bind(self.id)
        .bind(self.agent)
        .bind(self.actor.user.id)
        .bind(descriptor["sha256"].as_str())
        .fetch_optional(&mut *db)
        .await?;
        if live.is_none() {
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
    let id = request.id;
    let receipt = Uuid::new_v4();
    let budget = setting(&mut db, "DREAM_CLAIM_TIMEOUT_SECONDS")
        .await?
        .min((setting(&mut db, "DREAM_LEASE_SECONDS").await? - 60.0).max(5.0));
    sqlx::query("INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,attempts,prepared_payload,lease_expires_at)
        VALUES($1,'manual.memory.thumbnail','memory_item',$2,1,$3,clock_timestamp()+$4 * interval '1 second')")
        .bind(receipt).bind(format!("{id}:{}",Uuid::new_v4()))
        .bind(json!({"item_id":id,"agent_id":request.agent,"user_id":request.actor.user.id,"action":"thumbnail"}))
        .bind(budget+30.0).execute(&mut *db).await?;
    manual::commit_request(db, context, receipt).await?;
    // Complete the receipt even if the HTTP caller disconnects during capture.
    tokio::spawn(async move{
        let result=tokio::time::timeout(Duration::from_secs_f64(budget),request.render(node,snapshot)).await.unwrap_or_else(|_|Err(failed()));
        let ok=result.is_ok();
        let update=sqlx::query("UPDATE public.dream_receipts SET status=CASE WHEN $2 THEN 'success' ELSE 'error' END,
            result_count=CASE WHEN $2 THEN 1 ELSE 0 END,last_error=CASE WHEN NOT $2 THEN 'ThumbnailError' END,
            updated_at=clock_timestamp(),lease_expires_at=NULL WHERE id=$1 AND status='running'")
            .bind(receipt).bind(ok).execute(&request.state.pool).await?;
        if update.rows_affected()!=1{return Err(changed())}
        result?;
        Ok(Json(json!({"receipt_id":receipt,"result_count":1})))
    }).await.map_err(|_|failed())?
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
