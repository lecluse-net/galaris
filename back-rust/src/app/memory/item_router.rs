//! HTTP lifecycle for native paragraph-only personal memories.

use std::{
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use caseless::Caseless;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    authorize,
    editorial::{paragraph, safe_text},
    http::{ApiError, AppState},
    user::Actor,
};

use super::{
    items::{self, Draft, Head},
    projection::{digest, strip},
};

const READ: &[&str] = &["MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN"];
const EDIT: &[&str] = &["MEMORY_EDIT"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/memory/items", post(create))
        .route("/api/memory/items/{id}", get(detail).put(replace))
        .route("/api/memory/items/{id}/revisions", get(history))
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
struct ReplaceQuery {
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
        "filename" | "source" | "temporal" | "valid_from" | "valid_until" => value.is_null(),
        "metadata" => value.as_object().is_some_and(serde_json::Map::is_empty),
        _ => false,
    })
}

// Until the canonical multilingual detector is ported, accept only prose
// without coordinate cues rather than silently storing an unclassified copy.
static CONTACT_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:adresse(?:\s+postale)?|(?:postal\s+)?address|telegram|signal|discord|matrix|whatsapp|one_?bot|nextcloud(?:\s+talk)?|pseudo|identifiant|username|handle)\s*(?::|=|\best\b|\bis\b)").expect("fixed labels")
});
static MESSAGING_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:t\.me|telegram\.me|wa\.me|signal\.me|matrix\.to|discord(?:app)?\.com)/")
        .expect("fixed messaging domains")
});

fn unsupported_coordinates(text: &str) -> bool {
    text.contains('@')
        || text.contains("://")
        || text.chars().any(char::is_numeric)
        || CONTACT_LABEL.is_match(text)
        || MESSAGING_LINK.is_match(text)
}

fn prepare(
    payload: Payload,
    media_type: Option<&str>,
    title: Option<&str>,
    keywords: Option<Vec<String>>,
) -> Result<Draft, ApiError> {
    let (Some(text), None) = (payload.text, payload.base64) else {
        return Err(unsupported());
    };
    if media_type != Some("text/html") || !strip(&text).starts_with('<') || text.contains('\r') {
        return Err(unsupported());
    }
    let content = paragraph(strip(&text)).ok_or_else(unsupported)?;
    let title = title.unwrap_or_default();
    let checked = [text.as_str(), content.visible.as_str(), title];
    if checked.iter().any(|text| !safe_text(text)) {
        return Err(invalid(
            "Memory content contains credential-like material; redact it before storing.",
        ));
    }
    if title.contains('\0')
        || [content.visible.as_str(), title]
            .iter()
            .any(|text| unsupported_coordinates(text))
    {
        return Err(unsupported());
    }
    let keywords = keywords.map(|words| {
        if words.len() > 50 {
            return Err(invalid("At most 50 Memory keywords are allowed."));
        }
        let mut normalized = Vec::<String>::new();
        let mut seen = HashSet::new();
        for word in words {
            if !safe_text(&word) {
                return Err(invalid("Memory content contains credential-like material; redact it before storing."));
            }
            if word.contains('\0') || unsupported_coordinates(&word) {
                return Err(unsupported());
            }
            let word: String = strip(&word).chars().take(100).collect();
            if !word.is_empty() && seen.insert(word.chars().default_case_fold().collect::<String>()) {
                normalized.push(word);
            }
        }
        Ok(normalized)
    }).transpose()?;
    Ok(Draft {
        html: content.html,
        visible: content.visible,
        keywords,
    })
}

/// Check a role with live locks, then lock the requested agent. An explicit
/// agent always narrows access even for a global manager.
async fn authorize_agent(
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
    let draft = prepare(
        input.payload,
        input.media_type.as_deref(),
        Some(title),
        input.keywords,
    )?;
    if items::any_vector_candidates(&mut tx, input.owner_agent_id).await? {
        return Err(unsupported());
    }
    let duplicate =
        items::exact_duplicate(&mut tx, input.owner_agent_id, &digest(&draft.html)).await?;
    let item = match duplicate {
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
    )
    .await?;
    let body = items::public_item(&mut tx, item, true).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(body)))
}

async fn replace(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(item): Path<Uuid>,
    Query(query): Query<ReplaceQuery>,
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
        || !input.other.iter().all(|(key, value)| {
            matches!(key.as_str(), "temporal" | "visibility") && value.is_null()
        })
    {
        return Err(unsupported());
    }
    let draft = prepare(
        payload,
        input.media_type.as_deref().or(Some("text/html")),
        None,
        input.keywords,
    )?;
    items::replace(&mut tx, &row, actor.user.id, query.actor_agent_id, &draft).await?;
    let body = items::public_item(&mut tx, item, global || !row.read_only).await?;
    tx.commit().await?;
    Ok(Json(body))
}

fn detail_text(row: Head, revision: Option<Value>, output: &mut Value) -> Result<(), ApiError> {
    let content = if let Some(revision) = revision {
        let text = revision["text"]
            .as_str()
            .ok_or_else(unsupported)?
            .to_owned();
        for key in ["revision", "title", "keywords", "content_hash", "temporal"] {
            output[key] = revision[key].clone();
        }
        output["size_bytes"] = json!(text.len());
        text
    } else {
        row.content.ok_or_else(unsupported)?
    };
    if output["content_hash"].as_str() != Some(digest(&content).as_str()) {
        return Err(ApiError::internal());
    }
    output["payload"] = json!({"text":content,"base64":null});
    Ok(())
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    Path(item): Path<Uuid>,
    Query(query): Query<DetailQuery>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    authorize_agent(&mut tx, &actor, query.agent_id, READ, false).await?;
    if query.revision.is_some_and(|revision| revision <= 0) {
        return Err(invalid("Invalid Memory revision."));
    }
    let row = items::head(&mut tx, item, query.agent_id, false)
        .await?
        .ok_or_else(absent)?;
    let selected = match query.revision {
        Some(revision) if revision != row.revision => Some(
            items::revision(&mut tx, item, revision)
                .await?
                .ok_or_else(absent)?,
        ),
        _ => None,
    };
    let can_write = query.agent_id.is_none() || !row.read_only;
    let mut output = items::public_item(&mut tx, item, can_write).await?;
    detail_text(row, selected, &mut output)?;
    output["source_refs"] = json!(items::source_refs(&mut tx, item).await?);
    tx.commit().await?;
    Ok(Json(output))
}

async fn history(
    State(state): State<AppState>,
    actor: Actor,
    Path(item): Path<Uuid>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let limit = query.limit.unwrap_or(50);
    let offset = query.offset.unwrap_or_default();
    if !(1..=500).contains(&limit) || offset < 0 {
        return Err(invalid("Invalid Memory revision pagination."));
    }
    let mut tx = state.pool.begin().await?;
    authorize_agent(&mut tx, &actor, query.agent_id, READ, false).await?;
    items::head(&mut tx, item, query.agent_id, false)
        .await?
        .ok_or_else(absent)?;
    let history = items::revisions(&mut tx, item, limit, offset).await?;
    tx.commit().await?;
    Ok(Json(history))
}

#[cfg(test)]
mod tests;
