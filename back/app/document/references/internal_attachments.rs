//! A reference grants neither access to the carrier nor to the source.
//! Resolve descriptors through File Share outside the document transaction.
use std::collections::{HashMap, HashSet};

use super::*;
use crate::app::{file_share, process::ProcessReference};
use crate::core::authorize;
use axum::extract::rejection::PathRejection;

const KEYS: [&str; 3] = [
    "resource_attachments",
    "dataset_attachments",
    "process_attachments",
];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/documents/{document_id}/internal-attachments",
        get(list).put(change),
    )
}

#[derive(Deserialize)]
struct Read {
    agent_id: Option<i32>,
    resource_agent_id: i32,
}

#[derive(Deserialize)]
struct Update {
    uris: Vec<String>,
    resource_agent_id: i32,
    expected_lock_version: i32,
    #[serde(default)]
    remove: bool,
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<Read>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Path(id) = path.map_err(|_| invalid())?;
    let Query(query) = query.map_err(|_| invalid())?;
    references(
        state,
        actor,
        headers,
        id,
        query.agent_id,
        query.resource_agent_id,
        None,
    )
    .await
}

async fn change(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<WriteQuery>, QueryRejection>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Path(id) = path.map_err(|_| invalid())?;
    let Query(query) = query.map_err(|_| invalid())?;
    let Json(update) = body.map_err(|_| invalid())?;
    if !(1..=150).contains(&update.uris.len())
        || update.expected_lock_version < 1
        || update.uris.iter().any(|uri| uri.chars().count() > 4096)
    {
        return Err(invalid());
    }
    // Reject a reader before looking up either the agent or the carrier.
    authorize::require_any(&state.pool, &actor, &headers, &["DOCUMENT_EDIT"]).await?;
    references(
        state,
        actor,
        headers,
        id,
        query.actor_agent_id,
        update.resource_agent_id,
        Some(update),
    )
    .await
}

fn manifest(document: &Carrier) -> Result<Vec<String>, ApiError> {
    let malformed = || ApiError::new(StatusCode::CONFLICT, "Invalid internal attachment manifest");
    if !document.metadata.is_object() {
        return Err(malformed());
    }
    let mut uris = Vec::new();
    for key in KEYS {
        for uri in document.manifest(key).map_err(|_| malformed())? {
            if uri.chars().count() > 4096 {
                return Err(malformed());
            }
            if !uris.iter().any(|item| item == uri) {
                uris.push(uri.to_owned());
            }
        }
    }
    Ok(uris)
}

fn family(uri: &str) -> &'static str {
    if uri
        .strip_prefix("data://")
        .is_some_and(|id| !id.contains('/'))
    {
        "dataset_attachments"
    } else if ProcessReference::parse(uri).is_some_and(|reference| reference.uri() == uri) {
        "process_attachments"
    } else {
        "resource_attachments"
    }
}

fn members<'a>(document: &'a mut Carrier, key: &str) -> Result<&'a mut Vec<Value>, ApiError> {
    document
        .metadata
        .as_object_mut()
        .ok_or_else(invalid)?
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(invalid)
}

fn apply(document: &mut Carrier, update: &Update) -> Result<Vec<Fact>, ApiError> {
    let current = manifest(document)?;
    // A legacy URI may occupy several slots or appear more than once in
    // the request. Confirm only one logical transition for each URI.
    let mut seen = HashSet::new();
    let delta = update.uris.iter()
        .filter(|uri| seen.insert(*uri) && current.contains(uri) == update.remove)
        .collect::<Vec<_>>();
    if delta.is_empty() {
        return Ok(Vec::new());
    }
    if document.lock_version != update.expected_lock_version {
        return Err(conflict());
    }
    // Display deduplicates legacy entries across families. Preserve unrelated
    // stored entries and count every slot when enforcing the per-family cap.
    if update.remove {
        for key in KEYS {
            let entries = members(document, key)?;
            entries.retain(|uri| !update.uris.iter().any(|target| uri == target.as_str()));
        }
    } else {
        for uri in &delta {
            let key = family(uri);
            let entries = members(document, key)?;
            if entries.len() >= 50 {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "A Document supports at most 50 attachments of each resource family",
                ));
            }
            entries.push(json!(uri));
        }
    }
    Ok(delta.into_iter().map(|uri| match (family(uri), update.remove) {
        ("dataset_attachments", false) => Fact::DocumentDataLinked,
        ("dataset_attachments", true) => Fact::DocumentDataUnlinked,
        ("process_attachments", false) => Fact::DocumentProcessLinked,
        ("process_attachments", true) => Fact::DocumentProcessUnlinked,
        (_, false) => Fact::DocumentReferenceAdded,
        (_, true) => Fact::DocumentReferenceRemoved,
    }).collect())
}

async fn describe(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    uri: &str,
    local: &mut HashMap<String, Option<Value>>,
) -> Result<Value, ApiError> {
    let mut entry = match local.remove(uri) {
        Some(entry) => entry.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Internal attachment unavailable"))?,
        None => file_share::internal_attachment(state, actor, headers, agent, uri).await?,
    };
    if !entry["uri"]
        .as_str()
        .is_some_and(|u| !u.is_empty() && u.chars().count() <= 4096)
    {
        return Err(invalid());
    }
    entry["available"] = json!(true);
    Ok(entry)
}

async fn references(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: Uuid,
    agent: Option<i32>,
    resource_agent: i32,
    mut update: Option<Update>,
) -> Result<Json<Value>, ApiError> {
    if resource_agent < 1 {
        return Err(invalid());
    }
    let (tx, mut document, _) = Carrier::open(
        &state,
        &actor,
        &headers,
        id,
        agent,
        Some(resource_agent),
        false,
    )
    .await?;
    if update.is_some() && !document.can_write {
        return Err(denied(&headers));
    }
    tx.commit().await?;
    let existing = manifest(&document)?;
    let proposed = update.as_ref().filter(|change| !change.remove)
        .into_iter().flat_map(|change| &change.uris);
    let requested: Vec<_> = existing.iter().chain(proposed).map(String::as_str).collect();
    let mut local = file_share::internal_descriptors(
        &state, &actor, &headers, resource_agent, &requested,
    ).await?;

    let mut entries = HashMap::new();
    if let Some(change) = &mut update {
        if !change.remove {
            let mut seen = HashSet::new();
            let mut canonical = Vec::new();
            for uri in &change.uris {
                if !seen.insert(uri) {
                    continue;
                }
                let entry = describe(&state, &actor, &headers, resource_agent, uri, &mut local)
                    .await
                    .map_err(|error| match error.status() {
                        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => {
                            ApiError::new(StatusCode::NOT_FOUND, "Internal attachment unavailable")
                        }
                        _ => error,
                    })?;
                let key = entry["uri"].as_str().ok_or_else(invalid)?.to_owned();
                if entries.insert(key.clone(), entry).is_none() {
                    canonical.push(key);
                }
            }
            change.uris = canonical;
        }
        apply(&mut document, change)?;
    }
    let uris = manifest(&document)?;
    let mut items = Vec::with_capacity(uris.len());
    for uri in &uris {
        if let Some(entry) = entries.remove(uri) {
            items.push(entry);
            continue;
        }
        match describe(&state, &actor, &headers, resource_agent, uri, &mut local).await {
            Ok(entry) => items.push(entry),
            Err(error) if error.status() == StatusCode::INTERNAL_SERVER_ERROR => return Err(error),
            Err(_) => items.push(json!({"uri":uri,"name":null,"available":false})),
        }
    }

    // Remote providers may have outlived the initiating session or API token.
    // Recheck both principals and apply only the requested delta to the live carrier.
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::unauthenticated(&headers))?;
    let current = Actor::authenticate(&state, &headers, token).await?;
    if current.user.id != actor.user.id || current.role_id != actor.role_id {
        return Err(ApiError::unauthenticated(&headers));
    }
    let (mut tx, mut live, _) = Carrier::open(
        &state,
        &current,
        &headers,
        id,
        agent,
        Some(resource_agent),
        update.is_some(),
    )
    .await?;
    let facts = match update {
        Some(change) => apply(&mut live, &change)?,
        None => Vec::new(),
    };
    if manifest(&live)? != uris {
        return Err(conflict());
    }
    if !facts.is_empty() {
        live.save(&mut tx, actor.user.id).await?;
        events::commit(tx, facts).await?;
        super::super::after_document_updates(&state.pool, &[id], actor.user.id).await;
    } else {
        tx.commit().await?;
    }
    Ok(Json(
        json!({"items":items,"lock_version":live.lock_version}),
    ))
}
