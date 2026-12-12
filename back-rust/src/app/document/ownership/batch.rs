//! Batch ownership uses one authorization snapshot and one final ACL projection.

use std::collections::{BTreeMap, BTreeSet};

use axum::{extract::DefaultBodyLimit, routing::post};

use super::*;
use crate::app::document::live_acl;

const MAX_DOCUMENTS: usize = 5_000;
// Match the normal /api/ gateway allowance for the full selection and keywords.
const BODY_LIMIT: usize = 16 * 1024 * 1024;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/library/owners", post(change_owners))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

#[derive(Deserialize)]
struct Batch {
    documents: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    document_id: Uuid,
    #[serde(flatten)]
    update: Update,
}

impl Batch {
    fn checked(self) -> Result<BTreeMap<Uuid, Update>, ApiError> {
        if !(1..=MAX_DOCUMENTS).contains(&self.documents.len()) {
            return Err(invalid("Select between one and 5000 documents."));
        }
        let mut updates = BTreeMap::new();
        for entry in self.documents {
            if updates
                .insert(entry.document_id, entry.update.checked()?)
                .is_some()
            {
                return Err(invalid("Duplicate documents."));
            }
        }
        Ok(updates)
    }
}

#[derive(sqlx::FromRow)]
struct Locked {
    #[sqlx(flatten)]
    head: Head,
    editor_agent_id: Option<i32>,
}

async fn change_owners(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Batch>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Json(batch) = body.map_err(|error| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Document ownership batch is too large.",
            )
        } else {
            invalid("Invalid document ownership update.")
        }
    })?;
    let updates = batch.checked()?;
    let ids: Vec<_> = updates.keys().copied().collect();
    let keywords: Vec<_> = updates.iter()
        .filter_map(|(&id, update)| update.keywords.is_some().then_some(id)).collect();
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    let prepared = prepare_batch(&mut tx, &actor, updates).await?;
    if !prepared.is_empty() {
        apply_changes(&mut tx, actor.user.id, &prepared).await?;
        // A single invalidation also reaches former readers, without exposing
        // identities or writing thousands of notifications in the transaction.
        websocket::notify(&mut tx, "document.invalidate", None, json!({})).await?;
    }
    if !keywords.is_empty() {
        crate::app::memory::stage_document_structure(&mut tx, &keywords, &[]).await?;
    }
    tx.commit().await?;
    super::super::after_document_updates(&state.pool, &ids, actor.user.id).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn prepare_batch(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    mut updates: BTreeMap<Uuid, Update>,
) -> Result<Vec<Prepared>, ApiError> {
    let user = actor.user.id;
    let global = authorize::lock_any(tx, user, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let process_admin = authorize::lock_any(tx, user, actor.role_id, &["PROCESS_ADMIN"]).await?;
    let admin = authorize::lock_any(tx, user, actor.role_id, &["DOCUMENT_ADMIN"]).await?;
    let ids: Vec<_> = updates.keys().copied().collect();
    let acl = live_acl::candidate_editor_subquery();
    let sql = format!(
        "WITH candidate AS MATERIALIZED (
           SELECT d.id,d.revision,d.lock_version,d.owner_user_id,d.owner_agent_id,d.keywords,
                  a.user_id AS agent_manager,a.id IS NOT NULL AS live_agent,
                  COALESCE(d.metadata->>'goal_document_kind' IN ('description','tracking'),false) AS goal_managed,
                  d.document_format,d.share_id,d.read_only,s.global_access,s.group_access,
                  d.document_format='process' AND a.id IS NULL
                    AND NOT EXISTS(SELECT FROM public.users u WHERE u.id=d.owner_user_id AND u.is_active)
                      AS orphan_process
           FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
           LEFT JOIN public.agents a ON a.id=d.owner_agent_id AND a.deleted_at IS NULL
           WHERE d.id=ANY($1) AND d.deleted_at IS NULL AND s.deleted_at IS NULL AND s.resource_kind='document'
           ORDER BY d.id FOR UPDATE OF d,s
         )
         SELECT candidate.*,editor.agent_id AS editor_agent_id
         FROM candidate CROSS JOIN LATERAL ({acl}) editor ORDER BY candidate.id"
    );
    let locked: Vec<Locked> = sqlx::query_as(&sql)
        .bind(&ids)
        .bind(user)
        .bind(None::<i32>)
        .bind(process_admin)
        .bind(global)
        .bind(true)
        .fetch_all(&mut **tx)
        .await?;
    if locked.len() != ids.len() {
        return Err(not_found());
    }
    if !admin
        && locked
            .iter()
            .any(|entry| !entry.head.owned_by(user, global))
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Only the document owner can transfer ownership.",
        ));
    }
    let recipients = recipients(tx, actor, global, updates.values()).await?;
    let mut prepared = Vec::new();
    for entry in locked {
        let update = updates.remove(&entry.head.id).ok_or_else(not_found)?;
        entry.head.check_version(&update)?;
        let next = match update.kind {
            OwnerKind::User => DocumentOwner::User(update.id),
            OwnerKind::Agent => DocumentOwner::Agent {
                id: update.id,
                manager: recipients[&update.id],
            },
        };
        let editor = entry
            .editor_agent_id
            .map_or((Kind::User, user), |id| (Kind::Agent, id));
        if let Some(change) = entry.head.prepare(update, next, editor)? {
            prepared.push(change);
        }
    }
    Ok(prepared)
}

async fn recipients<'a>(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    global: bool,
    updates: impl Iterator<Item = &'a Update>,
) -> Result<BTreeMap<i32, Option<i32>>, ApiError> {
    let mut users = BTreeSet::new();
    let mut agents = BTreeSet::new();
    for update in updates {
        match update.kind {
            OwnerKind::User => users.insert(update.id),
            OwnerKind::Agent => agents.insert(update.id),
        };
    }
    let user = actor.user.id;
    if users.iter().any(|&id| id != user)
        && !authorize::lock_any(tx, user, actor.role_id, &["DOCUMENT_ASSIGN_ALL_USERS"]).await?
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "User owner denied"));
    }
    if !users.is_empty() {
        let active: Vec<i32> = sqlx::query_scalar(
            "SELECT id FROM public.users WHERE id=ANY($1) AND is_active ORDER BY id FOR SHARE",
        )
        .bind(users.iter().copied().collect::<Vec<_>>())
        .fetch_all(&mut **tx)
        .await?;
        if active.len() != users.len() {
            return Err(invalid("User owner not found."));
        }
    }
    if agents.is_empty() {
        return Ok(BTreeMap::new());
    }
    let active: Vec<(i32, Option<i32>)> = sqlx::query_as(
        "SELECT id,user_id FROM public.agents
         WHERE id=ANY($1) AND deleted_at IS NULL AND ($2 OR user_id=$3) ORDER BY id FOR SHARE",
    )
    .bind(agents.iter().copied().collect::<Vec<_>>())
    .bind(global)
    .bind(user)
    .fetch_all(&mut **tx)
    .await?;
    if active.len() != agents.len() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Agent not found"));
    }
    Ok(active.into_iter().collect())
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Document not found")
}
