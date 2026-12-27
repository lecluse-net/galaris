//! Authorize manual maintenance and commit receipts with their effects.
use super::{
    actions::{Target, inspect_authorized},
    events::Context,
    findings::detect,
    receipts::{Manual, ManualState},
    structure,
};
use crate::core::{
    http::{ApiError, AppState},
    params,
    user::{Actor, lock_account_sharing},
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
};
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection};
use uuid::Uuid;

pub(super) async fn budget_seconds(db: &mut PgConnection) -> Result<f64, ApiError> {
    let names = ["DREAM_CLAIM_TIMEOUT_SECONDS"];
    let values = params::stored_values_in(db, &names).await?;
    let read = |name: &str| {
        params::normalized_runtime_value(name, values.get(name).and_then(|v| v.as_deref()))
            .and_then(|v| v.parse::<f64>().ok())
            .ok_or_else(ApiError::internal)
    };
    read(names[0])
}

pub(super) async fn run(
    State(state): State<AppState>,
    actor: Actor,
    context: Context,
    headers: HeaderMap,
    Path((item, action)): Path<(String, String)>,
    query: Result<Query<Target>, QueryRejection>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Dream action target",
        )
    };
    let id = Uuid::parse_str(&item).map_err(|_| invalid())?;
    let Query(target) = query.map_err(|_| invalid())?;
    let agent = target.agent_id;
    if agent < 1
        || !matches!(
            action.as_str(),
            "findings" | "structure" | "thumbnail" | "describe" | "read_document"
        )
    {
        return Err(invalid());
    }
    let snapshot = if !body.is_empty() {
        let value: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
        if !value.is_null()
            && (!value["html"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
                || ["revision", "lock_version"]
                    .iter()
                    .any(|key| value[*key].as_i64().unwrap_or_default() < 1))
        {
            return Err(invalid());
        }
        value
    } else {
        Value::Null
    };
    let mut tx = state.pool.begin().await?;
    let request = Manual::try_lock(&mut tx, id, agent, actor.user.id, &action).await?;
    // Sharing intent changes only when rebuilding a personal folder tree.
    // Keep independent document refreshes out of that critical section.
    let folder = action == "structure"
        && crate::app::document::projection::owns_folder(&mut tx, id, actor.user.id).await?;
    if folder {
        lock_account_sharing(&mut tx).await?;
    }
    let node = authorize(&mut tx, &state, &actor, &headers, agent, id).await?;
    if action == "structure" && node.node_kind == "folder" && !folder {
        return Err(ApiError::new(StatusCode::CONFLICT, "Folder source changed"));
    }
    if !matches!(
        (
            action.as_str(),
            node.node_kind.as_str(),
            node.source_managed
        ),
        ("thumbnail", "attachment" | "document" | "file", _)
            | ("describe" | "read_document", "attachment" | "file", _)
            | ("findings", "memory", false)
            | ("structure", "folder" | "document", _)
    ) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Action is unavailable for this node",
        ));
    }
    let busy = || ApiError::new(
        StatusCode::CONFLICT,
        "A Dream action is already running on this node",
    );
    let request = request.ok_or_else(busy)?;
    if request.busy(&mut tx).await? {
        return Err(busy());
    }
    if matches!(action.as_str(), "describe" | "read_document") {
        return super::media::run(
            super::thumbnail::Request {
                state,
                actor,
                headers,
                agent,
                id,
            },
            request,
            tx,
            node,
            action,
            context,
        )
        .await;
    }
    if action == "thumbnail" {
        return super::thumbnail::run(
            super::thumbnail::Request {
                state,
                actor,
                headers,
                agent,
                id,
            },
            request,
            tx,
            node,
            snapshot,
            context,
        )
        .await;
    }
    let budget = budget_seconds(&mut tx).await?;
    let mut effects = tx.begin().await?;
    let result = tokio::time::timeout(std::time::Duration::from_secs_f64(budget), async {
        if action == "structure" {
            structure::reconcile(&mut effects, id, actor.user.id, agent, &node.node_kind).await
        } else {
            detect(&mut effects, agent, id).await
        }
    })
    .await
    .unwrap_or_else(|_| {
        Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Dream action failed",
        ))
    });
    let count = match result {
        Ok(count) => {
            effects.commit().await?;
            count as i32
        }
        Err(error) => {
            effects.rollback().await?;
            request.commit(tx, context, ManualState::Failed).await?;
            return Err(error);
        }
    };
    let receipt = request.commit(tx, context, ManualState::Applied(count)).await?;
    Ok(Json(json!({"receipt_id":receipt,"result_count":count})))
}

pub(super) async fn authorize(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    id: Uuid,
) -> Result<super::actions::Item, ApiError> {
    let grants = actor
        .lock_grants(tx, headers, &["MEMORY_EDIT", "MEMORY_ADMIN"], &["AGENT_MANAGE_ALL"])
        .await?;
    let global = grants.contains("AGENT_MANAGE_ALL");
    if !crate::app::agent::lock_managed(tx, agent, actor.user.id, global).await? {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Agent not found"));
    }
    let (item, _) = inspect_authorized(tx, state, actor, agent, id).await?;
    Ok(item)
}
