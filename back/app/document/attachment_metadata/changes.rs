//! Rename the canonical file, without rewriting revision manifests or blobs.
use super::*;
use crate::core::storage::display_name;
use axum::{extract::rejection::JsonRejection, routing::patch};

pub(in crate::app::document) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/documents/{document_id}/attachments/{attachment_id}",
        patch(rename),
    )
}

#[derive(Deserialize)]
struct Rename {
    name: String,
}

#[derive(Deserialize)]
pub(super) struct EditContext {
    pub(super) actor_agent_id: Option<i32>,
}

pub(super) async fn writable(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    document: Uuid,
    agent: Option<i32>,
    pasted: bool,
) -> Result<Value, ApiError> {
    if agent.is_some_and(|id| id < 1) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid agent identity",
        ));
    }
    let global = match agent {
        Some(id) => super::super::create::lock_managed_agent(tx, actor, id).await?,
        None => false,
    };
    let (can_write, accepts_paste, metadata): (bool, bool, Value) = sqlx::query_as(concat!(
        include_str!("../access.sql"),
        "SELECT a.can_write,NOT d.deletion_protected AND d.document_format NOT IN ('dataset','process'),
                d.metadata FROM access a JOIN public.documents d ON d.id=a.id FOR UPDATE OF d"
    )).bind(document).bind(actor.user.id).bind(agent).bind(false).bind(global).bind(false)
        .fetch_optional(&mut **tx).await?.ok_or_else(missing)?;
    if !can_write {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Document edit access denied.",
        ));
    }
    if pasted && !accepts_paste {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Document edit access required",
        ));
    }
    Ok(metadata)
}

async fn rename(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((document, attachment)): Path<(Uuid, Uuid)>,
    Query(scope): Query<EditContext>,
    body: Result<Json<Rename>, JsonRejection>,
) -> Result<Json<Entry>, ApiError> {
    let mut tx = super::super::data_lifecycle::scoped_transaction(
        &state,
        &actor,
        &headers,
        &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
        true,
    )
    .await?;
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid file name.");
    let input = body.map_err(|_| invalid())?.0;
    let name = display_name(&input.name).ok_or_else(invalid)?;
    let entry = rename_in(&mut tx, &actor, document, scope.actor_agent_id, attachment, name).await?;
    tx.commit().await?;
    Ok(Json(entry))
}

async fn rename_in(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    document: Uuid,
    agent: Option<i32>,
    attachment: Uuid,
    name: String,
) -> Result<Entry, ApiError> {
    let metadata = writable(tx, actor, document, agent, false).await?;
    let mut entry = entries(metadata.get("document_attachments").cloned())
        .find(|item| item.id == attachment)
        .ok_or_else(missing)?;
    // A forged pointer in a writable manifest must not rename another document's file.
    let (pointer, original): (Option<Uuid>, String) = sqlx::query_as(
        "SELECT a.memory_item_id,f.name FROM public.document_attachments a
         JOIN public.files f ON f.id=a.id AND f.deleted_at IS NULL AND f.purged_at IS NULL
         WHERE a.id=$1 AND a.document_id=$2 AND a.active FOR UPDATE OF a,f",
    )
    .bind(attachment)
    .bind(document)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(missing)?;
    if original != name {
        crate::core::storage::rename_file(tx, attachment, &name, actor.user.id).await?;
    }
    entry.name = name;
    entry.memory_item_id = pointer;
    Ok(entry)
}

// Standalone only. The coexistence host still owns the live preview producers.
#[cfg(target_os = "linux")]
pub(in crate::app::document) fn standalone() -> Router<AppState> {
    Router::new().route(
        "/api/documents/{document_id}/attachments/{attachment_id}",
        axum::routing::delete(detach),
    )
}

#[cfg(target_os = "linux")]
async fn detach(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((document, attachment)): Path<(Uuid, Uuid)>,
    Query(scope): Query<EditContext>,
) -> Result<StatusCode, ApiError> {
    let mut tx = super::super::data_lifecycle::scoped_transaction(
        &state,
        &actor,
        &headers,
        &["DOCUMENT_EDIT"],
        true,
    )
    .await?;
    let metadata = writable(&mut tx, &actor, document, scope.actor_agent_id, false).await?;
    detach_manifest(&state, &actor, tx, document, attachment, metadata).await
}

#[cfg(target_os = "linux")]
pub(crate) async fn detach_for_agent(
    state: &AppState,
    actor: &Actor,
    mut tx: Transaction<'_, Postgres>,
    agent: i32,
    document: Uuid,
    attachment: Uuid,
) -> Result<StatusCode, ApiError> {
    // Browser writes must come from this exact agent, never another human grant.
    let sql = format!("SELECT d.metadata FROM public.documents d JOIN ({}) acl ON acl.id=d.id
       WHERE d.id=$2 AND acl.node_kind='document' AND acl.can_write AND d.document_format NOT IN ('data','dataset','process')
         AND NOT (d.metadata ?| ARRAY['evidence_validator','source_evidence']) FOR UPDATE OF d",
        super::super::agent_graph_references_sql());
    let metadata: Value = sqlx::query_scalar(&sql)
        .bind(agent)
        .bind(document)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(missing)?;
    detach_manifest(state, actor, tx, document, attachment, metadata).await
}

#[cfg(target_os = "linux")]
async fn detach_manifest(
    state: &AppState,
    actor: &Actor,
    mut tx: Transaction<'_, Postgres>,
    document: Uuid,
    attachment: Uuid,
    mut metadata: Value,
) -> Result<StatusCode, ApiError> {
    use crate::core::storage::remove_thumbnail;
    let malformed = || ApiError::new(StatusCode::CONFLICT, "Invalid attachment manifest");
    let values = metadata.as_object_mut().ok_or_else(malformed)?;
    let active = values
        .get_mut("document_attachments")
        .and_then(Value::as_array_mut)
        .ok_or_else(missing)?;
    let key = attachment.to_string();
    let position = active
        .iter()
        .position(|v| v["id"].as_str() == Some(&key))
        .ok_or_else(missing)?;
    let removed = active.remove(position);
    if active.iter().any(|v| v["id"].as_str() == Some(&key)) {
        return Err(malformed());
    }
    if active.is_empty() {
        values.remove("document_attachments");
    }
    let retained = values
        .entry("retained_document_attachments")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(malformed)?;
    if !retained.iter().any(|v| v["id"].as_str() == Some(&key)) {
        retained.push(removed);
    }

    // The original file and its Memory companion remain linked for revisions.
    let updated = sqlx::query(
        "UPDATE public.document_attachments SET active=false
        WHERE id=$1 AND document_id=$2 AND active",
    )
    .bind(attachment)
    .bind(document)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(missing());
    }
    save(&mut tx, document, metadata, actor.user.id).await?;

    // Purge only rebuildable derivatives. An unavailable configured cache
    // must not leave the attachment detached when cleanup cannot complete.
    if let Some(root) = std::env::var_os("GALARIS_THUMBNAIL_ROOT") {
        let uri = format!("document://{document}/attachments/{attachment}");
        tokio::task::spawn_blocking(move || remove_thumbnail(std::path::Path::new(&root), &uri))
            .await
            .map_err(|_| ApiError::internal())?
            .map_err(|_| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Thumbnail storage unavailable",
                )
            })?;
    }
    crate::core::events::Fact::DocumentAttachmentRemoved.commit(tx).await?;
    super::super::after_document_updates(&state.pool, &[document], actor.user.id).await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(target_os = "linux")]
pub(super) async fn save(
    tx: &mut Transaction<'_, Postgres>,
    document: Uuid,
    metadata: Value,
    user: i32,
) -> Result<(), ApiError> {
    let result = sqlx::query(
        "UPDATE public.documents SET metadata=$2,lock_version=lock_version+1,
            updated_at=clock_timestamp(),updated_by=$3
         WHERE id=$1 AND lock_version<2147483647",
    )
    .bind(document)
    .bind(metadata)
    .bind(user)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Document lock exhausted",
        ));
    }
    super::super::realtime::publish_update(tx, document).await?;
    Ok(())
}
