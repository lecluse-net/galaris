//! Authorize manual maintenance and commit receipts with their effects.
use super::{
    actions::{Target, inspect},
    events::{Batch, Context},
    findings::{detect, setting},
    structure,
};
use crate::core::{
    events::Fact,
    http::{ApiError, AppState},
    user::{Actor, lock_account_sharing},
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
};
use serde_json::{Value, json};
use sqlx::{Acquire, Postgres, Transaction};
use uuid::Uuid;

/// A manual request is accepted when its own receipt commits. Thumbnail
/// rendering finishes later and does not create another request.
pub(super) async fn commit_request(
    tx: Transaction<'_, Postgres>,
    context: Context,
    receipt: Uuid,
) -> Result<(), ApiError> {
    let mut batch = Batch::new(context);
    batch.run_fact(Fact::DreamManualRequested, receipt, receipt);
    batch.commit(tx).await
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
    if agent < 1 || !matches!(action.as_str(), "findings" | "structure" | "thumbnail") {
        return Err(invalid());
    }
    let snapshot = if !body.is_empty() {
        let value: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
        if !value.is_null()
            && (!value["html"]
                .as_str()
                .is_some_and(|s| (1..=12_000_000).contains(&s.chars().count()))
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
    // Take the same per-item lock as the Python maintenance worker before
    // acquiring session locks. A concurrent click must not queue a second scan.
    let lock = (id.as_u128() % (i64::MAX as u128)) as i64;
    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(lock)
        .fetch_one(&mut *tx)
        .await?;
    // Sharing intent changes only when rebuilding a personal folder tree.
    // Keep independent document refreshes out of that critical section.
    let folder = action == "structure"
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.document_tags
            WHERE memory_item_id=$1 AND user_id=$2 AND deleted_at IS NULL)",
        )
        .bind(id)
        .bind(actor.user.id)
        .fetch_one(&mut *tx)
        .await?;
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
            | ("findings", "memory", false)
            | ("structure", "folder" | "document", _)
    ) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Action is unavailable for this node",
        ));
    }
    if !acquired
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.dream_receipts
        WHERE starts_with(mechanism_key,'manual.memory.') AND starts_with(subject_id,$1)
        AND status='running' AND lease_expires_at>clock_timestamp())",
        )
        .bind(format!("{id}:"))
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "A Dream action is already running on this node",
        ));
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
            tx,
            node,
            snapshot,
            context,
        )
        .await;
    }
    let receipt = Uuid::new_v4();
    sqlx::query("INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,attempts,prepared_payload)
        VALUES($1,$4,'memory_item',$2,1,$3)")
        .bind(receipt).bind(format!("{id}:{}",Uuid::new_v4())).bind(json!({"item_id":id,"agent_id":agent,"user_id":actor.user.id,"action":action})).bind(format!("manual.memory.{action}")).execute(&mut *tx).await?;
    let budget = setting(&mut tx, "DREAM_CLAIM_TIMEOUT_SECONDS")
        .await?
        .min((setting(&mut tx, "DREAM_LEASE_SECONDS").await? - 60.0).max(5.0));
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
            sqlx::query("UPDATE public.dream_receipts SET status='error',last_error='MemoryMaintenanceError',updated_at=clock_timestamp() WHERE id=$1")
                .bind(receipt).execute(&mut *tx).await?;
            commit_request(tx, context, receipt).await?;
            return Err(error);
        }
    };
    sqlx::query("UPDATE public.dream_receipts SET status='success',result_count=$2,updated_at=clock_timestamp() WHERE id=$1")
        .bind(receipt).bind(count).execute(&mut *tx).await?;
    commit_request(tx, context, receipt).await?;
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
    actor
        .lock_grant(tx, headers, &["MEMORY_EDIT", "MEMORY_ADMIN"])
        .await?;
    let global =
        crate::core::authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"])
            .await?;
    if sqlx::query_scalar::<_,i32>("SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE").bind(agent).bind(actor.user.id).bind(global).fetch_optional(&mut **tx).await?.is_none(){
        return Err(ApiError::new(StatusCode::NOT_FOUND,"Agent not found"));
    }
    inspect(tx, state, actor, agent, id).await
}
