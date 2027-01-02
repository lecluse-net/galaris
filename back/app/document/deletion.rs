//! Administrative and owner deletion under the same lock as grants and placements.
use super::{create, data_lifecycle, manager_projection, thumbnail};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    storage,
    user::Actor,
    websocket,
};
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::delete,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[cfg(test)]
#[path = "tests/deletion/mod.rs"]
mod tests;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/{document_id}", delete(remove))
}

#[derive(Deserialize)]
struct Scope {
    actor_agent_id: Option<i32>,
}

#[derive(sqlx::FromRow)]
struct Target {
    share_id: Uuid,
    document_format: String,
    owner_agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    revision: i32,
    lock_version: i32,
    deletion_protected: bool,
    can_write: bool,
    allowed: bool,
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<Scope>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Path(id) = path.map_err(|_| {
        ApiError::path_validation(
            "document_id",
            "uuid_parsing",
            "Input should be a valid UUID",
        )
    })?;
    let Query(scope) = query
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent identity"))?;
    let mut tx =
        data_lifecycle::scoped_transaction(&state, &actor, &headers, &["DOCUMENT_EDIT"], true)
            .await?;
    if !actor.web_session {
        actor.lock_identity(&mut tx, &headers).await?;
    }
    retire(&mut tx, &actor, id, scope.actor_agent_id).await?;
    tx.commit().await?;
    Ok(Json(json!({"document_id":id,"resources_deleted":0})))
}

/// Authorize, revoke and retire the source under the same sharing lock.
/// The HTTP adapter owns request validation and the final event commit.
async fn retire(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    agent: Option<i32>,
) -> Result<(), ApiError> {
    let (global, data_admin) = match agent {
        Some(id) if id <= 0 => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid agent identity",
            ));
        }
        Some(id) => (create::lock_managed_agent(tx, actor, id).await?, false),
        None => {
            let grants = authorize::lock_granted_codes_in(
                tx, actor.user.id, actor.role_id,
                &["AGENT_MANAGE_ALL", "DOCUMENT_ADMIN", "DATASET_ADMIN"],
            ).await?;
            (grants.contains("AGENT_MANAGE_ALL"),
             grants.contains("DOCUMENT_ADMIN") || grants.contains("DATASET_ADMIN"))
        }
    };
    // Selecting an Agent always binds deletion to that principal, even for
    // someone with global management rights.
    let administrative = agent.is_none() && global;
    let sql = concat!(
        include_str!("access.sql"),
        " SELECT d.share_id,d.document_format,d.owner_agent_id,d.owner_user_id,d.revision,d.lock_version,
           (d.deletion_protected OR (d.document_format='process' AND coalesce(d.metadata->>'process_code','')<>'')) AS deletion_protected,
           a.allowed,a.can_write
          FROM access a JOIN public.documents d ON d.id=a.id WHERE d.deleted_at IS NULL FOR UPDATE OF d"
    );
    let target: Target = sqlx::query_as(sql)
        .bind(id)
        .bind(actor.user.id)
        .bind(agent)
        .bind(false)
        .bind(global)
        .bind(false)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Document not found"))?;
    let owner = match agent {
        Some(agent) => target.owner_agent_id == Some(agent),
        None => target.owner_user_id == Some(actor.user.id),
    };
    let data = target.document_format == "data" && !administrative;
    if data {
        if !(owner || data_admin && target.allowed) {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "Dataset not found or unavailable",
            ));
        }
        if target.deletion_protected {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "A managed Document cannot be deleted",
            ));
        }
        data_lifecycle::retire_data(tx, id, target.share_id, actor.user.id).await?;
    } else {
        if !administrative && !target.can_write {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Document access denied",
            ));
        }
        if target.deletion_protected {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "This document is owned by another Galaris resource and cannot be forgotten.",
            ));
        }
        if !administrative && !owner {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Only the owner can delete a document",
            ));
        }
        manager_projection::revoke_document(tx, id, target.share_id).await?;
        forget(tx, id, actor.user.id).await?;
        crate::app::document::memory_port::stage_document_structure(tx, &[id], &[]).await?;
    }
    websocket::notify(tx,crate::app::document::events::DELETED,None,json!({
        "id":id,"node_kind":"document","owner_agent_id":target.owner_agent_id,
        "owner_user_id":target.owner_user_id,"revision":target.revision,"lock_version":target.lock_version
    })).await?;
    websocket::notify(tx, crate::app::document::events::INVALIDATED, None, json!({})).await?;
    Ok(())
}

async fn forget(tx: &mut Transaction<'_, Postgres>, id: Uuid, user: i32) -> Result<(), ApiError> {
    let mut retired = Vec::new();
    let prefixes = ["attachments", "content-revisions"]
        .map(|collection| format!("document://{id}/{collection}/"));
    for prefix in storage::alias_prefixes(tx, &prefixes).await? {
        let root = storage::configured_file_root().ok_or_else(ApiError::internal)?;
        retired.extend(
            storage::retire_file_references(tx, &root, &prefix, Some(user))
                .await
                .map_err(|error| match error {
                    storage::PurgeError::Database(cause) => ApiError::from(cause),
                    _ => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Document storage unavailable"),
                })?,
        );
    }
    // A provider pointer can occur in multiple revisions. Preserve one
    // durable cleanup intent per distinct pointer before erasing the rows.
    let queued = sqlx::query(include_str!("deletion/cleanup.sql"))
        .bind(id)
        .bind(&retired)
        .execute(&mut **tx)
        .await?;
    if queued.rows_affected() > 0 {
        websocket::notify(tx, "document.cleanup", None, serde_json::Value::Null).await?;
    }
    sqlx::query("DELETE FROM public.document_revisions WHERE document_id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|db| db.is_foreign_key_violation())
            {
                ApiError::new(
                    StatusCode::CONFLICT,
                    "Document revisions are still referenced",
                )
            } else {
                ApiError::from(e)
            }
        })?;
    sqlx::query("DELETE FROM public.document_sources WHERE document_id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    let attachments: Vec<Uuid> = sqlx::query_scalar(
        "WITH retired AS (
            UPDATE public.document_attachments SET active=false WHERE document_id=$1 AND active
         ) SELECT id FROM public.document_attachments WHERE document_id=$1",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    sqlx::query("UPDATE public.documents SET deleted_at=clock_timestamp(),deleted_by=$2,
        updated_at=clock_timestamp(),updated_by=$2,content='',summary_content='',summary_source_text=NULL,
        summary_pending=false,file_id=NULL,storage_kind='text',thumbnail_id=NULL,
        resource_id='',summary_resource_id='',content_hash=$3,summary_content_hash=$3,
        size_bytes=0,summary_size_bytes=0,metadata='{}',keywords='[]',search_text='' WHERE id=$1")
        .bind(id).bind(user).bind(hex::encode(Sha256::digest(b""))).execute(&mut **tx).await?;
    // Publication acquires this same row lock and rechecks liveness after
    // rendering. Only rebuildable previews are removed before commit.
    thumbnail::cleanup(id, None).await;
    if !attachments.is_empty() {
        let root = crate::app::file_share::thumbnail_cache::root();
        tokio::task::spawn_blocking(move || {
            for attachment in attachments {
                let uri = format!("document://{id}/attachments/{attachment}");
                if storage::remove_thumbnail(&root, &uri).is_err() {
                    tracing::warn!("Failed to remove retired Document attachment preview");
                }
            }
        })
        .await
        .map_err(|_| ApiError::internal())?;
    }
    Ok(())
}
