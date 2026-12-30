//! User-authored edges on the canonical Memory graph. A link never grants
//! access to either endpoint and never changes a source-managed projection.

use super::{
    access::authorize_agent, browse, items,
    links::{Link, invalid},
    realtime,
};
use crate::{
    app::documentation::Snapshots,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Extension, Json, Router,
    extract::{
        Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[cfg(test)]
#[path = "tests/link_router/mod.rs"]
mod tests;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/links", post(create))
}

#[derive(Deserialize)]
struct Scope {
    actor_agent_id: Option<i32>,
}

fn forbidden() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Memory access denied.")
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Linked memory not found.")
}

fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Memory link changed. Reload and retry.",
    )
}

type Tx = Transaction<'static, Postgres>;

async fn endpoints(
    db: &mut Tx,
    ids: [Uuid; 2],
    agent: Option<i32>,
) -> Result<[items::ItemScope; 2], ApiError> {
    let scopes = items::item_scopes(db, ids).await?.ok_or_else(missing)?;
    let documents = if let Some(agent) = agent {
        let eligible: Vec<_> = scopes.iter().zip(ids)
            .filter_map(|(scope, id)| {
                (scope.document && !scope.orphan_process && !scope.source_managed).then_some(id)
            })
            .collect();
        items::document_access(db, agent, &eligible).await?
    } else {
        Default::default()
    };
    for (scope, id) in scopes.iter().zip(ids) {
        if scope.source_managed {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "This memory is generated from source data and can only be changed through that source.",
            ));
        }
        if scope.orphan_process {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "An orphan Process is accessible only to human administrators",
            ));
        }
        if let Some(agent) = agent {
            // Links require read access, even to a read-only document or note.
            if scope.document {
                documents.get(&id).ok_or_else(forbidden)?;
            } else if scope.owner_agent_id != Some(agent) {
                return Err(forbidden());
            }
        }
    }
    Ok(scopes)
}

async fn create(
    State(state): State<AppState>,
    snapshots: Option<Extension<Snapshots>>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Scope>, QueryRejection>,
    body: Result<Json<Link>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let Query(scope) = query.map_err(|_| invalid())?;
    let Json(link) = body.map_err(|_| invalid())?;
    let agent = scope.actor_agent_id;
    let ids = [link.source_item_id, link.target_item_id];
    let mut retries = 2;
    loop {
        let mut db = state
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .await?;
        authorize_agent(&mut db, &actor, agent, &["MEMORY_EDIT"], false).await?;
        link.validate()?;
        let scopes = endpoints(&mut db, ids, agent).await?;
        if let Some(agent) = agent {
            let snapshots = snapshots.as_ref().map(|s| &s.0);
            let live: Vec<_> = scopes
                .iter()
                .zip(ids)
                .filter_map(|(scope, id)| scope.live_source.then_some(id))
                .collect();
            if !live.is_empty() {
                db = browse::authorize_items(&state, &actor, &headers, snapshots, db, agent, &live)
                    .await?;
                // Provider probes may reopen the snapshot. Their read privilege
                // alone cannot authorize an insert after a role change.
                authorize_agent(&mut db, &actor, Some(agent), &["MEMORY_EDIT"], false).await?;
                if endpoints(&mut db, ids, Some(agent)).await? != scopes {
                    return Err(forbidden());
                }
            }
        }
        match link.persist(&mut db, agent, actor.user.id).await {
            Ok(Some((edge, created))) => {
                if created {
                    let mut owners: Vec<_> = scopes
                        .iter()
                        .filter_map(|scope| scope.owner_agent_id)
                        .chain(agent)
                        .collect();
                    owners.sort_unstable();
                    owners.dedup();
                    realtime::invalidate_agents(&mut db, owners).await?;
                }
                db.commit().await?;
                return Ok((StatusCode::CREATED, Json(edge)));
            }
            Ok(None) => return Err(conflict()),
            Err(error)
                if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("40001") =>
            {
                // A competing insert committed outside the snapshot. Recheck
                // both privileges and evidence before returning its receipt.
                db.rollback().await?;
                if retries == 0 {
                    return Err(conflict());
                }
                retries -= 1;
            }
            Err(error) => return Err(error.into()),
        }
    }
}
