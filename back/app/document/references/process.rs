use super::*;
use crate::app::process::{ProcessReference, reference_titles};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/{document_id}/process-attachments", get(list).put(change))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    uri: String,
    expected_lock_version: i32,
    #[serde(default)]
    remove: bool,
}

async fn list(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path(id): Path<Uuid>,
    query: Result<Query<ReadQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid())?;
    references(state, actor, headers, id, query.agent_id, None).await
}

async fn change(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path(id): Path<Uuid>,
    query: Result<Query<WriteQuery>, QueryRejection>, body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid())?;
    let Json(data) = body.map_err(|_| invalid())?;
    if data.expected_lock_version < 1 {
        return Err(invalid());
    }
    let target = ProcessReference::parse(&data.uri).ok_or_else(invalid)?;
    references(state, actor, headers, id, query.actor_agent_id,
        Some((target, data.expected_lock_version, data.remove))).await
}

async fn references(
    state: AppState, actor: Actor, headers: HeaderMap, id: Uuid, agent: Option<i32>,
    change: Option<(ProcessReference, i32, bool)>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let mut document = Carrier::load(&mut tx, &actor, &headers, id, agent, change.is_some()).await?;
    let mut targets = Vec::new();
    for uri in document.manifest("process_attachments")? {
        let target = ProcessReference::parse(uri)
            .filter(|reference| reference.uri() == uri)
            .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Invalid Process attachment reference"))?;
        targets.push(target);
    }
    let mutation = change.filter(|(target, _, remove)| targets.contains(target) == *remove);
    if let Some((target, version, remove)) = &mutation {
        if *version != document.lock_version {
            return Err(conflict());
        }
        if *remove {
            targets.retain(|entry| entry != target);
        } else {
            targets.push(target.clone());
        }
    }
    let (global, admin) = source::scope(&mut tx, &actor, agent, true).await?;
    let titles = reference_titles(&mut tx, &targets, actor.user.id, global, agent, admin).await?;
    if let Some((target, _, remove)) = &mutation {
        if !remove && !titles.contains_key(&target.uri()) {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "Process reference unavailable"));
        }
        if targets.len()>50 {
            return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "A Document supports at most 50 Process references"));
        }
        document.metadata["process_attachments"] = json!(targets.iter().map(ProcessReference::uri).collect::<Vec<_>>());
        document.save(&mut tx, actor.user.id).await?;
        let fact = if *remove { Fact::DocumentProcessUnlinked } else { Fact::DocumentProcessLinked };
        fact.commit(tx).await?;
        super::super::after_document_updates(&state.pool, &[id], actor.user.id).await;
    } else {
        tx.commit().await?;
    }
    let items = targets.iter().map(|reference| {
        let uri = reference.uri();
        if let Some(title) = titles.get(&uri) {
            json!({"uri":uri,"title":title,"kind":reference.kind(),"available":true})
        } else {
            json!({"uri":uri,"title":null,"available":false})
        }
    }).collect::<Vec<_>>();
    Ok(Json(json!({"items":items,"lock_version":document.lock_version})))
}
