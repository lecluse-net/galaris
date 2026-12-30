//! Memory reads, private forgetting and native rich-text writes.

mod binary;
mod forget;
mod write;

use std::collections::{BTreeMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use caseless::Caseless;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    editorial::{
        fragment::{Profile, normalize_fragment, parse_fragment},
        safe_text,
    },
    http::{ApiError, AppState},
    user::Actor,
};

use super::{
    access::{authorize_agent, require_read},
    items::{self, Draft},
    privileges::READ,
    projection::strip,
};

const EDIT: &[&str] = &["MEMORY_EDIT"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/memory/items", post(create))
        .route("/api/memory/items/{id}/revisions", get(history))
        .route("/api/memory/items/{id}", get(detail).put(replace).delete(forget::handle))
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

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Create>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = state.pool.begin().await?;
    let access = authorize_agent(&mut tx, &actor, Some(input.owner_agent_id), EDIT, true).await?;
    let request = write::Input {
        payload: Some(&input.payload),
        media_type: input.media_type.as_deref(),
        title: input.title.as_deref(),
        keywords: input.keywords.as_deref(),
        options: &input.other,
    };
    let draft = request.check(&mut tx, &headers, None).await?;
    let title = input.title.as_deref().map(strip).unwrap_or_default();
    let mut decision = None;
    let mut semantic_target = None;
    if draft.fields.editorial()
        && draft.temporal.is_none()
        && draft.fields.valid_from.is_none()
        && draft.fields.valid_until.is_none()
        && let Some(model) = items::duplicate_probe(&mut tx, input.owner_agent_id).await?
        && !super::browse::semantic::duplicate_candidates(
            &mut tx,
            input.owner_agent_id,
            access.mail,
            &model.key(),
            None,
        )
        .await?
        .is_empty()
    {
        tx.rollback().await?;
        let vectors = model
            .embed(
                state.encryption.as_deref(),
                vec![draft.visible.trim().to_owned()],
            )
            .await;
        tx = state.pool.begin().await?;
        let access = authorize_agent(&mut tx, &actor, Some(input.owner_agent_id), EDIT, true).await?;
        if let Some(active) = items::duplicate_probe(&mut tx, input.owner_agent_id).await?
            && active.key() == model.key()
            && let Ok(vectors) = vectors
            && let [vector] = vectors.as_slice()
        {
            let (candidates, threshold) = items::similar_notes(
                &mut tx,
                input.owner_agent_id,
                access.mail,
                &active.key(),
                vector,
            )
            .await?;
            let candidates =
                super::deduplication::supported(&mut tx, input.owner_agent_id, candidates).await?;
            if !candidates.is_empty() {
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
                .await;
                tx = state.pool.begin().await?;
                authorize_agent(&mut tx, &actor, Some(input.owner_agent_id), EDIT, true).await?;
                match result {
                    Ok(result) => {
                        semantic_target = result.target(&mut tx, input.owner_agent_id).await?;
                        decision = Some(result);
                    }
                    Err(error) if state.shutdown.is_cancelled() => return Err(error),
                    Err(error) => {
                        tracing::warn!(status = %error.status(), "Optional Memory comparison unavailable");
                    }
                }
            }
        }
    }
    let (semantic_target, projection) = semantic_target.unzip();
    let projection = projection.flatten();
    let duplicate = match semantic_target {
        Some(target) => Some(target),
        None => {
            items::exact_duplicate(&mut tx, input.owner_agent_id, &draft.hash(), &draft).await?
        }
    };
    let mut upload = None;
    let item = if let Some(id) = duplicate {
        id
    } else {
        upload = binary::stage(&mut tx, &draft, actor.user.id).await?;
        items::create(
            &mut tx,
            input.owner_agent_id,
            actor.user.id,
            &draft,
            input.read_only,
        )
        .await?
    };
    if matches!(draft.fields.body, items::Body::Inline) || draft.fields.source.is_some() {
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
    }
    let body = match projection {
        Some(body) => body,
        None => items::public_item(&mut tx, item, true).await?,
    };
    binary::finish(
        tx,
        upload,
        crate::core::events::Fact::MemoryItemCreated,
        duplicate.is_none(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(body)))
}

async fn replace(
    State(state): State<AppState>,
    snapshots: Option<axum::Extension<crate::app::documentation::Snapshots>>,
    actor: Actor,
    headers: HeaderMap,
    Path(item): Path<Uuid>,
    Query(query): Query<ActorQuery>,
    Json(input): Json<Replace>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    authorize_agent(&mut tx, &actor, query.actor_agent_id, EDIT, false).await?;
    let [scope] = items::item_scopes(&mut tx, [item])
        .await?
        .ok_or_else(absent)?;
    if scope.document || (scope.source_managed && !scope.catalogue) {
        return Err(absent());
    }
    if query
        .actor_agent_id
        .is_some_and(|agent| Some(agent) != scope.owner_agent_id)
    {
        return Err(absent());
    }
    if scope.live_source
        && let Some(agent) = query.actor_agent_id
    {
        tx = super::browse::authorize_item(
            &state,
            &actor,
            &headers,
            snapshots.as_ref().map(|s| &s.0),
            tx,
            agent,
            item,
        )
        .await?;
        authorize_agent(&mut tx, &actor, Some(agent), EDIT, false).await?;
        if items::item_scopes(&mut tx, [item])
            .await?
            .is_none_or(|[fresh]| fresh != scope)
        {
            return Err(forbidden());
        }
    }
    let row = items::editable(&mut tx, item, query.actor_agent_id)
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
    let draft = write::Input {
        payload: input.payload.as_ref(),
        media_type: input.media_type.as_deref(),
        title: None,
        keywords: input.keywords.as_deref(),
        options: &input.other,
    }
    .check(&mut tx, &headers, Some(&row))
    .await?;
    let content_changed = input.payload.is_some() && draft.hash() != row.content_hash;
    if !row.can_replace_content && !global && content_changed {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "An agent cannot rewrite an atomic fact as prose.",
        ));
    }
    let upload = if content_changed
        || row.content_type != draft.fields.content_type
        || row.media_type != draft.fields.media_type
    {
        binary::stage(&mut tx, &draft, actor.user.id).await?
    } else {
        None
    };
    let changed =
        items::replace(&mut tx, &row, actor.user.id, query.actor_agent_id, &draft).await?;
    let body = items::public_item(
        &mut tx,
        item,
        global || !draft.fields.read_only.unwrap_or(row.read_only),
    )
    .await?;
    binary::finish(
        tx,
        upload,
        crate::core::events::Fact::MemoryItemUpdated,
        changed,
    )
    .await?;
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
        let access = require_read(&mut tx, actor, headers, &["PROCESS_ADMIN"]).await?;
        (!access.global).then_some(access.process_admin)
    } else {
        authorize_agent(&mut tx, actor, agent, READ, false).await?;
        None
    };
    let [scope] = items::item_scopes(&mut tx, [item]).await?.ok_or_else(absent)?;
    if let Some(admin) = human {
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
            if items::item_scopes(&mut tx, [item])
                .await?
                .is_none_or(|[fresh]| fresh != scope)
            {
                return Err(forbidden());
            }
        }
        if scope.document {
            items::document_access(&mut tx, agent, &[item])
                .await?
                .remove(&item)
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
    if limit < 1 || offset < 0 {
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
#[path = "tests/item_router/mod.rs"]
mod tests;
