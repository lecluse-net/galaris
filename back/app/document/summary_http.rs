//! Native Document summary reads and optimistic regeneration.

use std::future::Future;

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::harness::contracts::InferenceError,
    core::{
        authorize,
        http::{ApiError, AppState},
        user::{Actor, lock_account_sharing},
        websocket,
    },
};

use super::{
    generate_summary,
    safety::safe_text,
    source,
    summary_source::{canonical_data, collapse, editorial_text},
};

mod manual;
#[cfg(test)]
mod tests;

const READ: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const EDIT: &[&str] = &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

pub(super) fn read_routes() -> Router<AppState> {
    Router::new().route("/api/documents/{id}/summary", get(read).put(manual::edit))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/{id}/summary/regenerate", post(regenerate))
}

#[derive(Deserialize)]
struct ReadQuery {
    agent_id: Option<i32>,
}

#[derive(Deserialize)]
struct EditQuery {
    actor_agent_id: Option<i32>,
}

#[derive(Deserialize)]
struct Regenerate {
    expected_lock_version: i32,
}

#[derive(sqlx::FromRow)]
struct SummaryRow {
    allowed: bool,
    can_write: bool,
    title: String,
    owner_agent_id: Option<i32>,
    revision: i32,
    lock_version: i32,
    document_format: String,
    content_hash: String,
    content: Option<String>,
    provider_code: String,
    resource_id: String,
    file_id: Option<Uuid>,
    media_type: String,
    summary_provider_code: String,
    summary_resource_id: String,
    summary_content: Option<String>,
    summary_media_type: String,
    summary_size_bytes: i64,
    detail: Value,
}

struct Generated {
    observed: SummaryRow,
    baseline: String,
    html: String,
    search: String,
}

impl SummaryRow {
    fn response(mut self) -> Result<Value, ApiError> {
        let body = if self.summary_resource_id.is_empty() || self.summary_size_bytes == 0 {
            String::new()
        } else if self.summary_provider_code == "native" {
            self.summary_content.take().ok_or_else(ApiError::internal)?
        } else {
            return Err(ApiError::internal());
        };
        source::normalize_dates(&mut self.detail)?;
        self.detail["provider_code"] = json!(self.summary_provider_code);
        self.detail["content_hash"] = json!(hex::encode(Sha256::digest(body.as_bytes())));
        self.detail["size_bytes"] = json!(body.len());
        self.detail["content_type"] = json!("text");
        self.detail["media_type"] = json!(self.summary_media_type);
        self.detail["content_profile"] = json!("rich-text");
        self.detail["content_profile_version"] = json!(1);
        self.detail["payload"] = json!({"text":body,"base64":null});
        Ok(self.detail)
    }
}

async fn load(
    db: &mut PgConnection,
    actor: &Actor,
    id: Uuid,
    agent: Option<i32>,
    include_source: bool,
) -> Result<SummaryRow, ApiError> {
    if agent.is_some_and(|agent| agent <= 0) {
        return Err(invalid("Invalid agent identity"));
    }
    let (global, process_admin) = source::scope(db, actor, agent, false).await?;
    let row = sqlx::query_as::<_, SummaryRow>(concat!(
        include_str!("access.sql"),
        " SELECT a.allowed,a.can_write,d.title,d.owner_agent_id,d.revision,d.lock_version,
                 d.document_format,d.content_hash,CASE WHEN $7 AND a.can_write THEN d.content END AS content,
                 d.provider_code,d.resource_id,d.file_id,d.media_type,
                 d.summary_provider_code,d.summary_resource_id,
                 CASE WHEN a.allowed THEN d.summary_content END AS summary_content,
                 d.summary_media_type,d.summary_size_bytes,",
        include_str!("public-fields.sql"),
        " || jsonb_build_object('source_refs', ARRAY(
            SELECT s.source_ref FROM public.document_sources s
            WHERE s.document_id=d.id ORDER BY s.created_at,s.id
          )) AS detail FROM access a JOIN public.documents d ON d.id=a.id"
    ))
    .bind(id).bind(actor.user.id).bind(agent).bind(process_admin).bind(global).bind(false).bind(include_source)
    .fetch_optional(&mut *db).await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Document not found."))?;
    if !row.allowed {
        return Err(denied());
    }
    Ok(row)
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(input): Query<ReadQuery>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let mut db = state.pool.acquire().await?;
    Ok(Json(
        load(&mut db, &actor, id, input.agent_id, false)
            .await?
            .response()?,
    ))
}

fn regenerate(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<EditQuery>,
    body: Result<Json<Regenerate>, JsonRejection>,
) -> impl Future<Output = Result<Json<Value>, ApiError>> + Send {
    regenerate_document(state, actor, headers, id, query.actor_agent_id, body)
}

async fn regenerate_document(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: Uuid,
    agent: Option<i32>,
    body: Result<Json<Regenerate>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let Json(input) = body.map_err(|_| invalid("Invalid document summary request"))?;
    if input.expected_lock_version < 1 {
        return Err(invalid("Invalid document lock version"));
    }
    let (observed, baseline, search_source) = {
        let mut db = state.pool.acquire().await?;
        let mut observed = load(&mut db, &actor, id, agent, true).await?;
        require_write_version(&observed, input.expected_lock_version)?;
        let (baseline, search_source) = project_source(&mut db, &mut observed).await?;
        (observed, baseline, search_source)
    };
    if !safe_text(&baseline) {
        return Err(invalid(
            "The document source contains unsupported sensitive text",
        ));
    }
    let description = generate_summary(
        &state,
        actor.user.id,
        observed.owner_agent_id,
        &observed.title,
        &baseline,
    )
    .await
    .map_err(inference_error)?;
    let html = paragraph(&description)?;
    let search = format!("{search_source}\n{}", collapse(&description));
    let generated = Generated {
        observed,
        baseline,
        html,
        search,
    };
    publish(&state, &actor, &headers, id, agent, generated).await
}

async fn project_source(
    db: &mut PgConnection,
    observed: &mut SummaryRow,
) -> Result<(String, String), ApiError> {
    // A disabled file format may still have a readable synthesis. Never try to
    // interpret its binary source as UTF-8 or reconstruct it from search_text.
    if !matches!(observed.document_format.as_str(), "text" | "data" | "mindmap") {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Document format unavailable: {}", observed.document_format),
        ));
    }
    let bytes = source::read_content(
        db,
        Some(&observed.provider_code),
        Some(&observed.resource_id),
        observed.content.take(),
        observed.file_id,
    )
    .await?;
    if hex::encode(Sha256::digest(&bytes)) != observed.content_hash {
        return Err(conflict());
    }
    let raw =
        std::str::from_utf8(&bytes).map_err(|_| invalid("The document source is not UTF-8"))?;
    let projected = match observed.document_format.as_str() {
        "text" => {
            let visible = editorial_text(raw).map_err(invalid)?;
            (
                collapse(&visible),
                if observed.media_type == "text/html" {
                    visible
                } else {
                    raw.to_owned()
                },
            )
        }
        "data" => (canonical_data(raw).map_err(invalid)?, raw.to_owned()),
        "mindmap" => {
            let visible = super::mindmap_summary::extract(raw).map_err(invalid)?;
            (collapse(&visible), visible)
        }
        _ => unreachable!("checked native format before reading bytes"),
    };
    let (baseline, source) = projected;
    Ok((baseline, source.chars().take(2_000_000).collect()))
}

async fn publish(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    agent: Option<i32>,
    generated: Generated,
) -> Result<Json<Value>, ApiError> {
    let Generated {
        observed,
        baseline,
        html,
        search,
    } = generated;
    // The request may have outlived its credential and all its initial rights.
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::unauthenticated(headers))?;
    let current_actor = Actor::authenticate(state, headers, token).await?;
    if current_actor.user.id != actor.user.id || current_actor.role_id != actor.role_id {
        return Err(ApiError::unauthenticated(headers));
    }
    let mut tx = lock_summary_write(state, &current_actor, headers, id).await?;
    let current = load(&mut tx, &current_actor, id, agent, false).await?;
    require_write_version(&current, observed.lock_version)?;
    if current.revision != observed.revision
        || current.content_hash != observed.content_hash
        || current.owner_agent_id != observed.owner_agent_id
        || current.document_format != observed.document_format
    {
        return Err(conflict());
    }
    let hash = hex::encode(Sha256::digest(html.as_bytes()));
    let changed = sqlx::query_scalar::<_, i32>(
        "UPDATE public.documents SET summary_content=$2,summary_provider_code='native',
         summary_resource_id=CASE WHEN summary_content_hash IS DISTINCT FROM $3 OR summary_resource_id='' THEN $4 ELSE summary_resource_id END,
         summary_content_hash=$3,summary_media_type='text/html',summary_size_bytes=$5,
         summary_generated=true,summary_pending=false,summary_source_text=$6,search_text=$7,
         lock_version=lock_version+1,updated_at=clock_timestamp()
         WHERE id=$1 AND (summary_content IS DISTINCT FROM $2 OR summary_content_hash IS DISTINCT FROM $3
            OR summary_resource_id='' OR summary_media_type<>'text/html' OR NOT summary_generated
            OR summary_pending OR summary_source_text IS DISTINCT FROM $6) RETURNING lock_version"
    ).bind(id).bind(&html).bind(hash).bind(Uuid::new_v4().to_string()).bind(html.len() as i64)
     .bind(baseline).bind(search).fetch_optional(&mut *tx).await?;
    finish_summary_write(state, tx, &current_actor, id, agent, changed).await
}

async fn lock_summary_write(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut tx = state.pool.begin().await?;
    lock_account_sharing(&mut tx).await?;
    actor.lock_grant(&mut tx, headers, EDIT).await?;
    // Share mutations take the same document/share row locks before editing grants.
    sqlx::query(
        "SELECT d.id FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
         WHERE d.id=$1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL FOR UPDATE OF d,s",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Document not found."))?;
    Ok(tx)
}

async fn finish_summary_write(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    actor: &Actor,
    id: Uuid,
    agent: Option<i32>,
    changed: Option<i32>,
) -> Result<Json<Value>, ApiError> {
    let updated = load(&mut tx, actor, id, agent, false).await?;
    let notice = changed.map(|lock| json!({"id":id,"node_kind":"document",
        "owner_agent_id":updated.detail["owner_agent_id"],"owner_user_id":updated.detail["owner_user_id"],
        "revision":updated.revision,"lock_version":lock,"media_type":updated.media_type,
        "content_profile":updated.detail["content_profile"],"content_profile_version":updated.detail["content_profile_version"]}));
    let response = updated.response()?;
    if let Some(notice) = notice {
        websocket::notify(&mut tx, "document.update", None, notice).await?;
    }
    tx.commit().await?;
    // "index" and "content" refresh Memory without bumping a tracking Goal.
    if changed.is_some()
        && crate::app::memory::enqueue_document_projections(&state.pool, &[id], &[])
            .await
            .is_err()
    {
        tracing::warn!("Memory Document summary observer failed");
    }
    Ok(Json(response))
}

fn require_write_version(row: &SummaryRow, expected_lock_version: i32) -> Result<(), ApiError> {
    if !row.can_write {
        return Err(denied());
    }
    if row.lock_version != expected_lock_version {
        return Err(conflict());
    }
    if row.summary_provider_code != "native" {
        return Err(invalid("Document summary storage is not available"));
    }
    Ok(())
}

fn paragraph(description: &str) -> Result<String, ApiError> {
    if !safe_text(description) || description.contains('\0') {
        return Err(invalid(
            "The document summary contains unsupported sensitive text",
        ));
    }
    let mut html = String::from("<p>");
    for character in description.chars() {
        match character {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            _ => html.push(character),
        }
    }
    html.push_str("</p>");
    Ok(html)
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Document edit access denied.")
}
fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Document or synthesis changed; reload and retry",
    )
}

fn inference_error(error: InferenceError) -> ApiError {
    match error {
        InferenceError::InvalidRequest(detail) | InferenceError::InvalidOutput(detail) => {
            invalid(detail)
        }
        InferenceError::Unavailable("No Dream model is configured for this resource.")
        | InferenceError::ModelNotFound => {
            invalid("No Dream model is configured for this resource")
        }
        InferenceError::Forbidden | InferenceError::SubscriptionDenied => denied(),
        InferenceError::BudgetExhausted => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "The available inference budget is exhausted.",
        ),
        InferenceError::Cancelled => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Document summary did not complete",
        ),
        _ => ApiError::new(StatusCode::BAD_GATEWAY, "Document summary did not complete"),
    }
}
