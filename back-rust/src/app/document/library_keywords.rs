//! Replace keyword metadata across the selected Documents in one transaction.

use std::collections::{BTreeMap, HashSet};

use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use caseless::Caseless;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Postgres, Transaction, types::Json as DbJson};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
    websocket,
};

use super::{data_lifecycle::scoped_transaction, live_acl, safety::safe_text};

const EDIT: &[&str] = &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const MAX_DOCUMENTS: usize = 500;
const MAX_DOCUMENT_KEYWORDS: usize = 50;
const MAX_KEYWORD_CHARS: usize = 100;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/library/keywords", post(replace_keywords))
}

#[derive(Deserialize)]
struct Version {
    id: Uuid,
    expected_lock_version: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    documents: Vec<Version>,
    source_keywords: Vec<String>,
    keyword: Option<String>,
}

struct Batch {
    versions: BTreeMap<Uuid, i32>,
    sources: HashSet<String>,
    target: Option<String>,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

impl TryFrom<Request> for Batch {
    type Error = ApiError;

    fn try_from(request: Request) -> Result<Self, ApiError> {
        if !(1..=MAX_DOCUMENTS).contains(&request.documents.len())
            || request
                .documents
                .iter()
                .any(|entry| entry.expected_lock_version < 1)
        {
            return Err(invalid("Invalid document selection or lock version"));
        }
        if !(1..=MAX_DOCUMENT_KEYWORDS).contains(&request.source_keywords.len())
            || !request
                .source_keywords
                .iter()
                .all(|keyword| valid_keyword(keyword))
        {
            return Err(invalid("Invalid source keywords"));
        }
        if request
            .keyword
            .as_ref()
            .is_some_and(|keyword| !valid_keyword(keyword) || !safe_text(keyword))
        {
            return Err(invalid("Invalid replacement keyword"));
        }
        // Like the reference API, the last version for a duplicate UUID is
        // authoritative. The ordered map also fixes the resource lock order.
        Ok(Self {
            versions: request
                .documents
                .into_iter()
                .map(|entry| (entry.id, entry.expected_lock_version))
                .collect(),
            sources: request
                .source_keywords
                .iter()
                .map(|value| fold(value.trim()))
                .collect(),
            target: request.keyword.map(|value| value.trim().to_owned()),
        })
    }
}

fn valid_keyword(keyword: &str) -> bool {
    !keyword.contains('\0')
        && !keyword.trim().is_empty()
        && keyword.chars().count() <= MAX_KEYWORD_CHARS
}

fn fold(value: &str) -> String {
    value.chars().default_case_fold().collect()
}

fn replacement(prior: &[String], batch: &Batch) -> Result<Option<Vec<String>>, ApiError> {
    let mut proposed: Vec<String> = prior
        .iter()
        .filter(|value| !batch.sources.contains(&fold(value)))
        .cloned()
        .collect();
    if let Some(target) = &batch.target {
        let target_key = fold(target);
        if !proposed.iter().any(|value| fold(value) == target_key) {
            proposed.push(target.clone());
        }
    }
    if proposed.len() > MAX_DOCUMENT_KEYWORDS {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "A document cannot have more than 50 keywords",
        ));
    }
    if proposed == prior {
        return Ok(None);
    }

    // Normalize only on a real replacement, as for individual metadata edits.
    // A no-op never cleans up legacy keywords or advances the lock version.
    let mut seen = HashSet::new();
    let normalized = proposed
        .into_iter()
        .filter_map(|raw| {
            let keyword: String = raw.trim().chars().take(MAX_KEYWORD_CHARS).collect();
            (!keyword.is_empty() && seen.insert(fold(&keyword))).then_some(keyword)
        })
        .collect();
    Ok(Some(normalized))
}

#[derive(sqlx::FromRow)]
struct LockedDocument {
    id: Uuid,
    lock_version: i32,
    keywords: DbJson<Vec<String>>,
    can_write: bool,
}

#[derive(Serialize)]
struct Change {
    id: Uuid,
    keywords: Vec<String>,
}

async fn replace_keywords(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Json(input) = body.map_err(|_| invalid("Invalid document keyword replacement"))?;
    let batch = Batch::try_from(input)?;
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    replace_in(&mut tx, &actor, batch).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn replace_in(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    batch: Batch,
) -> Result<(), ApiError> {
    let global =
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let process_admin =
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["PROCESS_ADMIN"]).await?;
    let ids: Vec<_> = batch.versions.keys().copied().collect();
    let acl = live_acl::candidate_subquery();
    let sql = format!(
        "WITH candidate AS MATERIALIZED (
           SELECT d.id,d.keywords,d.lock_version,d.document_format,d.owner_user_id,
                  d.owner_agent_id,d.share_id,d.read_only,s.global_access,s.group_access,
                  d.document_format='process'
                    AND NOT EXISTS(SELECT FROM public.agents a WHERE a.id=d.owner_agent_id AND a.deleted_at IS NULL)
                    AND NOT EXISTS(SELECT FROM public.users u WHERE u.id=d.owner_user_id AND u.is_active) AS orphan_process
           FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
           WHERE d.id=ANY($1) AND d.deleted_at IS NULL AND s.deleted_at IS NULL
             AND s.resource_kind='document'
           ORDER BY d.id FOR UPDATE OF d,s
         )
         SELECT candidate.id,candidate.lock_version,candidate.keywords,access.can_write
         FROM candidate CROSS JOIN LATERAL ({acl}) access ORDER BY candidate.id"
    );
    let locked: Vec<LockedDocument> = sqlx::query_as(&sql)
        .bind(&ids)
        .bind(actor.user.id)
        .bind(None::<i32>)
        .bind(process_admin)
        .bind(global)
        .bind(true)
        .fetch_all(&mut **tx)
        .await?;
    // Match actor resolution in the reference: nonexistent, archived and
    // unwritable resources do not reveal their existence or current version.
    if locked.len() != ids.len() || locked.iter().any(|item| !item.can_write) {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Document not found"));
    }
    let mut changes = Vec::new();
    for item in locked {
        if item.lock_version != batch.versions[&item.id] {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Document changed; reload and retry",
            ));
        }
        if let Some(keywords) = replacement(&item.keywords.0, &batch)? {
            changes.push(Change {
                id: item.id,
                keywords,
            });
        }
    }
    if changes.is_empty() {
        return Ok(());
    }

    // Only keyword metadata changes. The canonical search vector follows
    // keywords automatically. Notify each changed identity after commit.
    let notices: Vec<Value> = sqlx::query_scalar(
        "UPDATE public.documents AS d SET keywords=c.keywords,
               lock_version=d.lock_version+1,updated_at=clock_timestamp(),updated_by=$2
         FROM jsonb_to_recordset($1::jsonb) AS c(id uuid,keywords jsonb) WHERE c.id=d.id
         RETURNING jsonb_build_object(
            'id',d.id,'node_kind','document','owner_agent_id',d.owner_agent_id,
            'owner_user_id',d.owner_user_id,'revision',d.revision,'lock_version',d.lock_version,
            'media_type',d.media_type,
            'content_profile',CASE WHEN d.deletion_protected THEN 'rich-text' ELSE 'document' END,
            'content_profile_version',d.content_profile_version
         )",
    )
    .bind(DbJson(changes))
    .bind(actor.user.id)
    .fetch_all(&mut **tx)
    .await?;
    for notice in notices {
        websocket::notify(tx, "document.update", None, notice).await?;
    }
    Ok(())
}
