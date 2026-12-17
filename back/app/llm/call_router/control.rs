use super::*;
use crate::app::llm::{
    document_summary::PRIVATE_REQUEST_FIELD, inference_router, store,
};
use crate::core::{user::lock_account_sharing, websocket};
use axum::{
    extract::Path,
    routing::{delete, post},
};
use sqlx::{Postgres, Transaction};

pub(super) fn routes<const PILOT: bool>() -> Router<AppState> {
    Router::new()
        .route("/api/llm-calls/cleanup", delete(cleanup))
        .route("/api/llm-calls/{id}", delete(remove))
        .route("/api/llm-calls/{id}/stop", post(stop::<PILOT>))
}

async fn writer(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &str,
) -> Result<(Transaction<'static, Postgres>, Option<i32>), ApiError> {
    let mut tx = state.pool.begin().await?;
    lock_account_sharing(&mut tx).await?;
    actor.lock_grant(&mut tx, headers, &[privilege]).await?;
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, (!global).then_some(actor.user.id)))
}

fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "LLM call not found",
                "Appel LLM introuvable",
                "未找到 LLM 调用",
            ],
        ),
    )
}

async fn stop<const PILOT: bool>(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, owner) = writer(&state, &actor, &headers, "LLM_CALL_CONTROL").await?;
    let attempt:Option<Uuid>=sqlx::query_scalar(concat!(
        include_str!("../call_visibility.sql"),
        "SELECT c.inference_attempt_id FROM supervisable_calls s JOIN llm_calls c USING(id) WHERE s.id=$3",
    )).bind(owner).bind(PRIVATE_REQUEST_FIELD).bind(id).fetch_optional(&mut *tx).await?
        .ok_or_else(||missing(&headers))?;
    let attempt=attempt.ok_or_else(||ApiError::new(StatusCode::CONFLICT,localized(&headers,[
        "This call has no stop command. Use the controls of its associated work or process.",
        "Cet appel ne dispose pas de commande d’arrêt. Utilisez les commandes du travail ou du processus associé.",
        "此调用没有停止命令。"
    ])))?;
    let stopped = store::stop_physical_call(&mut tx, id, attempt, owner, PILOT)
        .await
        .map_err(|e| inference_router::map_store_error(e, &headers))?;
    tx.commit().await?;
    if let Some(run) = stopped {
        store::stream::fence(run, attempt);
    }
    Ok(StatusCode::ACCEPTED)
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    archive(&state, &actor, &headers, Some(id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn cleanup(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    while archive(&state, &actor, &headers, None).await? == 100 {}
    Ok(StatusCode::NO_CONTENT)
}

async fn archive(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Option<Uuid>,
) -> Result<usize, ApiError> {
    let (mut tx, owner) = writer(state, actor, headers, "LLM_CALL_PURGE").await?;
    if let Some(id) = id {
        let deleted: bool = sqlx::query_scalar(concat!(
            include_str!("../call_visibility.sql"),
            "SELECT c.deleted_at IS NOT NULL FROM scoped_calls s JOIN llm_calls c USING(id)
             WHERE s.id=$3 FOR UPDATE OF c",
        ))
        .bind(owner)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing(headers))?;
        if deleted {
            return Ok(0);
        }
    }
    let ids: Vec<Uuid> = sqlx::query_scalar(concat!(
        include_str!("../call_visibility.sql"),
        ", policy AS (SELECT NULL::timestamptz AS cutoff, $3::uuid AS target, $4::integer AS actor)\n",
        include_str!("../call_retention.sql"),
        include_str!("../call_archive.sql"),
    ))
    .bind(owner)
    .bind(PRIVATE_REQUEST_FIELD)
    .bind(id)
    .bind(actor.user.id)
    .fetch_all(&mut *tx)
    .await?;
    if id.is_some() && ids.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "This call is running or its trace is still in use.",
                    "Cet appel est en cours ou un travail utilise encore sa trace.",
                    "此调用正在运行或其跟踪仍在使用中。",
                ],
            ),
        ));
    }
    // Only selected traces disappeared. A global cleanup event would also
    // remove protected calls from other readers' panels.
    for id in &ids {
        websocket::notify(
            &mut tx,
            "llm_call.delete",
            None,
            serde_json::json!({"id":id}),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(ids.len())
}
