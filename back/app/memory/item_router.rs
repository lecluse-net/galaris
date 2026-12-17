//! Memory reads, private forgetting and native rich-text writes.

mod forget;

use std::collections::{BTreeMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use caseless::Caseless;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    authorize,
    editorial::{
        fragment::{Profile, normalize_fragment, parse_fragment},
        safe_text,
    },
    http::{ApiError, AppState},
    user::Actor,
};

use super::{
    items::{self, Draft},
    privileges::READ,
    projection::{digest, strip},
};

const EDIT: &[&str] = &["MEMORY_EDIT"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/memory/items", post(create))
        .route("/api/memory/items/{id}", put(replace))
}

pub(super) fn coexist_routes() -> Router<AppState> {
    Router::new()
        .route("/api/memory/items/{id}/revisions", get(history))
        .route("/api/memory/items/{id}", get(detail).delete(forget::handle))
        .route("/api/memory/items/{id}/links", get(links))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    text: Option<String>,
    base64: Option<String>,
}

#[derive(Deserialize)]
struct Create {
    owner_agent_id: i32,
    payload: Payload,
    title: Option<String>,
    media_type: Option<String>,
    keywords: Option<Vec<String>>,
    #[serde(default)]
    read_only: bool,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Replace {
    expected_revision: Option<i32>,
    expected_lock_version: Option<i32>,
    payload: Option<Payload>,
    media_type: Option<String>,
    keywords: Option<Vec<String>>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct DetailQuery {
    agent_id: Option<i32>,
    revision: Option<i32>,
}

#[derive(Deserialize)]
struct HistoryQuery {
    agent_id: Option<i32>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Deserialize)]
struct ActorQuery {
    actor_agent_id: Option<i32>,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn unsupported() -> ApiError {
    ApiError::new(
        StatusCode::NOT_IMPLEMENTED,
        "This operation requires the canonical Memory backend.",
    )
}

fn forbidden() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Memory access denied.")
}

fn absent() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Memory not found.")
}

fn editorial_client(headers: &HeaderMap) -> Result<(), ApiError> {
    if headers
        .get("x-editorial-profile-version")
        .and_then(|value| value.to_str().ok())
        == Some("1")
    {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
    ))
}

fn create_options(input: &Create) -> bool {
    input.other.iter().all(|(key, value)| match key.as_str() {
        "node_kind" => value.as_str() == Some("memory"),
        "document_format" | "content_type" => value.as_str() == Some("text"),
        "provider_code" => value.as_str() == Some("native"),
        "visibility" => value.as_str() == Some("private"),
        "temporal" => true,
        "filename" | "source" | "valid_from" | "valid_until" => value.is_null(),
        "metadata" => value.as_object().is_some_and(serde_json::Map::is_empty),
        _ => false,
    })
}

fn temporal(input: Option<&Value>, current: Option<&Value>) -> Result<Option<Value>, ApiError> {
    match input {
        None => Ok(current.cloned()),
        Some(Value::Null) => Ok(None),
        Some(value) => {
            let canonical = super::canonical_anchor(value)
                .ok_or_else(|| invalid("Invalid Memory calendar components."))?;
            serde_json::from_str(&canonical)
                .map(Some)
                .map_err(|_| ApiError::internal())
        }
    }
}

async fn checked_draft(
    db: &mut sqlx::PgConnection,
    payload: Payload,
    media_type: Option<&str>,
    title: Option<&str>,
    keywords: Option<Vec<String>>,
) -> Result<Draft, ApiError> {
    let draft = prepare(&payload, media_type, title, keywords.as_deref())?;
    // Inspect both sides of normalization before embedding or recording a receipt.
    let mut fields = vec![
        payload.text.as_deref().unwrap_or_default(),
        draft.html.as_str(),
        draft.visible.as_str(),
        title.unwrap_or_default(),
    ];
    for words in [keywords.as_deref(), draft.keywords.as_deref()]
        .into_iter()
        .flatten()
    {
        fields.extend(words.iter().map(String::as_str));
    }
    // Discovery excludes reserved domains, but private notes must not copy
    // literal addresses even when the address book cannot import them.
    static ADDRESS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[^\s<>@]+@[^\s<>@]+").expect("literal address pattern")
    });
    if fields.iter().any(|field| ADDRESS.is_match(field))
        || crate::app::contact::acquisition::contains_coordinates(db, &fields).await?
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Contact coordinates belong in Contacts and cannot be copied into a personal memory.",
        ));
    }
    Ok(draft)
}

fn prepare(
    payload: &Payload,
    media_type: Option<&str>,
    title: Option<&str>,
    keywords: Option<&[String]>,
) -> Result<Draft, ApiError> {
    let (Some(text), None) = (&payload.text, &payload.base64) else {
        return Err(unsupported());
    };
    if media_type != Some("text/html") || !strip(text).starts_with('<') || text.contains('\r') {
        return Err(unsupported());
    }
    let html = normalize_fragment(strip(text), Profile::RichText, true)
        .map_err(|_| invalid("Invalid Memory HTML."))?;
    let fragment = parse_fragment(&html, Profile::RichText, true)
        .map_err(|_| invalid("Invalid Memory HTML."))?;
    if fragment.has_resource_markup() {
        return Err(unsupported());
    }
    let visible = fragment
        .visible_text()
        .map_err(|_| invalid("Invalid Memory text."))?;
    if visible.trim().is_empty() {
        return Err(invalid("Memory text is required."));
    }
    let title = title.unwrap_or_default();
    let checked = [text.as_str(), html.as_str(), visible.as_str(), title];
    if checked.iter().any(|text| !safe_text(text)) {
        return Err(invalid(
            "Memory content contains credential-like material; redact it before storing.",
        ));
    }
    if title.contains('\0') || visible.contains("://") || visible.contains("![") {
        return Err(unsupported());
    }
    let keywords = keywords.map(|words| {
        if words.len() > 50 {
            return Err(invalid("At most 50 Memory keywords are allowed."));
        }
        let mut normalized = Vec::<String>::new();
        let mut seen = HashSet::new();
        for word in words {
            if !safe_text(word) {
                return Err(invalid("Memory content contains credential-like material; redact it before storing."));
            }
            if word.contains('\0') {
                return Err(unsupported());
            }
            let word: String = strip(word).chars().take(100).collect();
            if !word.is_empty() && seen.insert(word.chars().default_case_fold().collect::<String>()) {
                normalized.push(word);
            }
        }
        Ok(normalized)
    }).transpose()?;
    Ok(Draft {
        temporal: None,
        html,
        visible,
        keywords,
    })
}

/// Check a role with live locks, then lock the requested agent. An explicit
/// agent always narrows access even for a global manager.
pub(super) async fn authorize_agent(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: Option<i32>,
    privileges: &[&str],
    serialize_creates: bool,
) -> Result<(), ApiError> {
    if !authorize::lock_any(tx, actor.user.id, actor.role_id, privileges).await? {
        return Err(forbidden());
    }
    let global =
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let Some(agent) = agent else {
        return if global { Ok(()) } else { Err(forbidden()) };
    };
    if agent <= 0 {
        return Err(invalid("Invalid Memory agent."));
    }
    let lock = if serialize_creates {
        "NO KEY UPDATE"
    } else {
        "SHARE"
    };
    let visible = sqlx::query_scalar::<_, i32>(&format!(
        "SELECT id FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR {lock}"
    ))
    .bind(agent)
    .bind(actor.user.id)
    .bind(global)
    .fetch_optional(&mut **tx)
    .await?;
    visible
        .map(|_| ())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Agent not found."))
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Create>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = state.pool.begin().await?;
    authorize_agent(&mut tx, &actor, Some(input.owner_agent_id), EDIT, true).await?;
    editorial_client(&headers)?;
    if !create_options(&input)
        || input
            .title
            .as_ref()
            .is_some_and(|title| title.chars().count() > 500)
    {
        return Err(unsupported());
    }
    let title = input.title.as_deref().map(strip).unwrap_or_default();
    let mut draft = checked_draft(
        &mut tx,
        input.payload,
        input.media_type.as_deref(),
        Some(title),
        input.keywords,
    )
    .await?;
    let mail = authorize::lock_any(
        &mut tx,
        actor.user.id,
        actor.role_id,
        &["MAIL_ACCESS", "MAIL_EDIT"],
    )
    .await?;
    draft.temporal = temporal(input.other.get("temporal"), None)?;
    let mut decision = None;
    let mut semantic_target = None;
    if draft.temporal.is_none()
        && let Some(model) = items::duplicate_probe(&mut tx, input.owner_agent_id).await?
        && !super::browse::semantic::duplicate_candidates(
            &mut tx,
            input.owner_agent_id,
            mail,
            &model.key(),
            None,
        )
        .await?
        .is_empty()
    {
        // Never hold the role, owner or profile locks during an external
        // embedding. An unavailable novelty check preserves the new fact.
        tx.rollback().await?;
        let vectors = model
            .embed(
                state.encryption.as_deref(),
                vec![draft.visible.trim().to_owned()],
                std::time::Duration::from_secs(5),
            )
            .await;
        tx = state.pool.begin().await?;
        authorize_agent(&mut tx, &actor, Some(input.owner_agent_id), EDIT, true).await?;
        let mail = authorize::lock_any(
            &mut tx,
            actor.user.id,
            actor.role_id,
            &["MAIL_ACCESS", "MAIL_EDIT"],
        )
        .await?;
        if let Some(active) = items::duplicate_probe(&mut tx, input.owner_agent_id).await? {
            if active.key() != model.key() {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "The embedding model changed. Retry.",
                ));
            }
            if let Ok(vectors) = vectors
                && let [vector] = vectors.as_slice()
            {
                let (candidates, threshold) = items::similar_notes(
                    &mut tx,
                    input.owner_agent_id,
                    mail,
                    &active.key(),
                    vector,
                )
                .await?;
                if !candidates.is_empty() {
                    if !super::deduplication::supported(&mut tx, input.owner_agent_id, &candidates)
                        .await?
                    {
                        return Err(unsupported());
                    }
                    tx.rollback().await?;
                    let result = super::deduplication::Decision::resolve(
                        &state,
                        &actor,
                        &headers,
                        input.owner_agent_id,
                        &draft.html,
                        candidates,
                        threshold,
                    )
                    .await?;
                    tx = state.pool.begin().await?;
                    authorize_agent(&mut tx, &actor, Some(input.owner_agent_id), EDIT, true)
                        .await?;
                    semantic_target = result.target(&mut tx, input.owner_agent_id).await?;
                    decision = Some(result);
                }
            }
        }
    }
    let (semantic_target, projection) = semantic_target.unzip();
    let projection = projection.flatten();
    let duplicate = match semantic_target {
        Some(target) => Some(target),
        None => {
            items::exact_duplicate(
                &mut tx,
                input.owner_agent_id,
                &digest(&draft.html),
                draft.temporal.as_ref(),
            )
            .await?
        }
    };
    let item = match duplicate {
        Some(id) if projection.is_some() => id,
        Some(id) => {
            if items::head(&mut tx, id, Some(input.owner_agent_id), true)
                .await?
                .is_none()
            {
                return Err(unsupported());
            }
            id
        }
        None => {
            items::create(
                &mut tx,
                input.owner_agent_id,
                actor.user.id,
                &draft,
                input.read_only,
            )
            .await?
        }
    };
    items::manual_acquisition(
        &mut tx,
        item,
        input.owner_agent_id,
        &draft,
        title,
        input.read_only,
        duplicate.is_some(),
        decision.as_ref().map(|value| (value, semantic_target)),
    )
    .await?;
    let body = match projection {
        Some(body) => body,
        None => items::public_item(&mut tx, item, true).await?,
    };
    crate::core::events::Fact::MemoryItemCreated.commit_if(tx, duplicate.is_none()).await?;
    Ok((StatusCode::CREATED, Json(body)))
}

async fn replace(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(item): Path<Uuid>,
    Query(query): Query<ActorQuery>,
    Json(input): Json<Replace>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    authorize_agent(&mut tx, &actor, query.actor_agent_id, EDIT, false).await?;
    let row = items::head(&mut tx, item, query.actor_agent_id, true)
        .await?
        .ok_or_else(absent)?;
    let global = query.actor_agent_id.is_none();
    if row.read_only && !global {
        return Err(forbidden());
    }
    if input.expected_revision.is_some_and(|version| version <= 0)
        || input
            .expected_lock_version
            .is_some_and(|version| version <= 0)
    {
        return Err(invalid("Invalid Memory revision."));
    }
    if input
        .expected_revision
        .is_some_and(|version| version != row.revision)
        || input
            .expected_lock_version
            .is_some_and(|version| version != row.lock_version)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The memory changed. Refresh and retry.",
        ));
    }
    let Some(payload) = input.payload else {
        return Err(unsupported());
    };
    editorial_client(&headers)?;
    if !row.can_replace_content
        || !input
            .other
            .iter()
            .all(|(key, value)| key == "temporal" || (key == "visibility" && value.is_null()))
    {
        return Err(unsupported());
    }
    let mut draft = checked_draft(
        &mut tx,
        payload,
        input.media_type.as_deref().or(Some("text/html")),
        None,
        input.keywords,
    )
    .await?;
    draft.temporal = temporal(input.other.get("temporal"), row.temporal.as_ref())?;
    let changed =
        items::replace(&mut tx, &row, actor.user.id, query.actor_agent_id, &draft).await?;
    let body = items::public_item(&mut tx, item, global || !row.read_only).await?;
    crate::core::events::Fact::MemoryItemUpdated.commit_if(tx, changed).await?;
    Ok(Json(body))
}

type Snapshot = Transaction<'static, Postgres>;

/// Read-only Memory detail also permits a direct human Document reader.
/// Revision and link listings require an explicit agent or global management.
async fn read_scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    snapshots: Option<&crate::app::documentation::Snapshots>,
    item: Uuid,
    agent: Option<i32>,
    allow_human: bool,
) -> Result<(Snapshot, items::ItemScope, bool), ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let human = if allow_human && agent.is_none() {
        super::router::require_read(&mut tx, actor, headers).await?;
        !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?
    } else {
        authorize_agent(&mut tx, actor, agent, READ, false).await?;
        false
    };
    let scope = items::item_scope(&mut tx, item).await?.ok_or_else(absent)?;
    if human {
        let admin =
            authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["PROCESS_ADMIN"]).await?;
        let write = crate::app::document::human_memory_access(&mut tx, actor.user.id, admin, item)
            .await?
            .ok_or_else(forbidden)?;
        return Ok((tx, scope, write));
    }
    if scope.orphan_process {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "An orphan Process is accessible only to human administrators",
        ));
    }
    let write = if let Some(agent) = agent {
        if scope.live_source {
            tx = super::browse::authorize_item(state, actor, headers, snapshots, tx, agent, item)
                .await?;
            // A provider probe can reopen the transaction. A document newly
            // mapped to this UUID must never expose old private revisions.
            if items::item_scope(&mut tx, item).await?.as_ref() != Some(&scope) {
                return Err(forbidden());
            }
        }
        if scope.document {
            items::document_access(&mut tx, agent, item)
                .await?
                .ok_or_else(forbidden)?
        } else if scope.owner_agent_id == Some(agent) {
            !scope.read_only
        } else if scope.public_projection || scope.structural {
            false
        } else {
            return Err(forbidden());
        }
    } else {
        !scope.source_managed || scope.catalogue
    };
    Ok((tx, scope, write))
}

async fn detail(
    State(state): State<AppState>,
    snapshots: Option<axum::Extension<crate::app::documentation::Snapshots>>,
    actor: Actor,
    headers: HeaderMap,
    Path(item): Path<Uuid>,
    query: Result<Query<DetailQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid("Invalid Memory detail query."))?;
    if query.revision.is_some_and(|revision| revision <= 0) {
        return Err(invalid("Invalid Memory revision."));
    }
    let (mut tx, scope, write) = read_scope(
        &state,
        &actor,
        &headers,
        snapshots.as_ref().map(|s| &s.0),
        item,
        query.agent_id,
        true,
    )
    .await?;
    let output = items::detail(&mut tx, item, &scope, write, query.revision).await?;
    tx.commit().await?;
    Ok(Json(output))
}

async fn history(
    State(state): State<AppState>,
    snapshots: Option<axum::Extension<crate::app::documentation::Snapshots>>,
    actor: Actor,
    headers: HeaderMap,
    Path(item): Path<Uuid>,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid("Invalid Memory revision query."))?;
    let limit = query.limit.unwrap_or(50);
    let offset = query.offset.unwrap_or_default();
    if !(1..=500).contains(&limit) || offset < 0 {
        return Err(invalid("Invalid Memory revision pagination."));
    }
    let (mut tx, scope, _) = read_scope(
        &state,
        &actor,
        &headers,
        snapshots.as_ref().map(|s| &s.0),
        item,
        query.agent_id,
        false,
    )
    .await?;
    let history = if scope.document {
        Vec::new()
    } else {
        items::revisions(&mut tx, item, limit, offset).await?
    };
    tx.commit().await?;
    Ok(Json(history))
}

async fn links(
    State(state): State<AppState>,
    snapshots: Option<axum::Extension<crate::app::documentation::Snapshots>>,
    actor: Actor,
    headers: HeaderMap,
    Path(item): Path<Uuid>,
    query: Result<Query<ActorQuery>, QueryRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid("Invalid Memory link query."))?;
    let (mut tx, _, _) = read_scope(
        &state,
        &actor,
        &headers,
        snapshots.as_ref().map(|s| &s.0),
        item,
        query.actor_agent_id,
        false,
    )
    .await?;
    let mut links = items::links(&mut tx, item).await?;
    if let Some(agent) = query.actor_agent_id
        && !links.is_empty()
    {
        let ids = links.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        let visible =
            super::browse::visible_neighbors(&mut tx, &state, &actor, agent, item, &ids).await?;
        links.retain(|(id, _)| visible.contains(id));
    }
    tx.commit().await?;
    Ok(Json(links.into_iter().map(|(_, edge)| edge).collect()))
}

#[cfg(test)]
mod tests;
