//! An approval targets one immutable analysis input. Batch progress may change
//! while an operator decides. Never bind a decision to a stale pending call.
use super::*;

pub(crate) async fn cancel_snapshot(
    tx: &mut Tx<'_>,
    caller: i32,
    manager: i32,
    level: &str,
    args: &Value,
) -> Result<Value, InferenceError> {
    let id: Uuid = serde_json::from_value(args["run_id"].clone()).map_err(|_| INVALID)?;
    let (owner, digest): (i32, String) = sqlx::query_as(
        "SELECT r.agent_id,encode(sha256(convert_to(r.input::text,'UTF8')),'hex')
         FROM llm_document_analyses r JOIN agents a ON a.id=r.agent_id AND a.deleted_at IS NULL
         WHERE r.id=$1 FOR UPDATE OF r FOR SHARE OF a",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)?;
    if caller != owner {
        let permit = authorize(tx, caller, None).await?;
        if permit.requester != manager || permit.scope != level {
            return Err(DENIED);
        }
        permit.read(tx, args.as_object().ok_or(INVALID)?).await?;
    }
    Ok(json!({"eligible":true,"analysis_id":id,"owner":owner,"input_digest":digest}))
}

pub(crate) async fn cancel(tx: &mut Tx<'_>, before: &Value) -> Result<Value, InferenceError> {
    let owner: i32 = serde_json::from_value(before["owner"].clone()).map_err(|_| DENIED)?;
    let id: Uuid = serde_json::from_value(before["analysis_id"].clone()).map_err(|_| DENIED)?;
    let (status, completed, pending, leased): (String, Value, Option<String>,bool) = sqlx::query_as(
        "SELECT status,coalesce(checkpoint->'completed_batches','0'::jsonb),checkpoint->>'pending_inference',
            lease_token IS NOT NULL AND coalesce(lease_expires_at>clock_timestamp(),true)
         FROM llm_document_analyses WHERE id=$1 FOR UPDATE",
    ).bind(id).fetch_one(&mut **tx).await.map_err(storage)?;
    let receipt = |state: &str| json!({"analysis_id":id,"run_id":id,"status":state});
    match status.as_str() {
        "success" | "error" | "unknown" | "cancelled" => return Ok(receipt(&status)),
        "queued" | "running" | "cancelling" => (),
        _ => return Err(DENIED),
    }
    let count: u32 = serde_json::from_value(completed).map_err(|_| DENIED)?;
    let active = if let Some(pending) = pending {
        let batch = Uuid::parse_str(&pending).map_err(|_| DENIED)?;
        crate::app::inference::store::stop_document_batch(tx, id, owner, count, batch)
            .await
            .map_err(|error| match error {
                crate::app::inference::store::StoreError::Database(_) => InferenceError::Storage,
                _ => DENIED,
            })?
    } else {
        false
    };
    // The owning scheduler drains an active conversion and settles its
    // deferred grant. This transaction owns only the cancellation receipt.
    let next = if active || leased {
        "cancelling"
    } else {
        "cancelled"
    };
    sqlx::query(
        "UPDATE llm_document_analyses SET status=$2,updated_at=clock_timestamp(),
        checkpoint=checkpoint||'{\"cancelled\":true}'::jsonb,output=$3,error=NULL,
        authorization_settled=CASE WHEN $2='cancelled' AND dispatch->>'authorization_permit' IS NULL
            THEN true ELSE authorization_settled END WHERE id=$1",
    )
    .bind(id)
    .bind(next)
    .bind(json!({"complete":false,"completed_batches":count}))
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    if next == "cancelling" {
        crate::core::websocket::notify(tx, "analysis.cancel", None, Value::Null).await.map_err(storage)?;
    }
    Ok(receipt(next))
}

#[cfg(test)]
pub(crate) async fn drain_cancellations(pool: &sqlx::PgPool) -> Result<u64, sqlx::Error> {
    drain_with_deadline(pool).await.map(|(count, _)| count as u64)
}

/// A legacy deferred grant still belongs to the issuer. Never take it over,
/// or finish while a converter holds a live lease. A live lease can expire
/// without any further notification if the converter was interrupted.
pub(crate) async fn drain_with_deadline(
    pool: &sqlx::PgPool,
) -> Result<(i64, Option<chrono::DateTime<chrono::Utc>>), sqlx::Error> {
    sqlx::query_as(
        "WITH drained AS (
            SELECT a.id FROM llm_document_analyses a
            WHERE a.status='cancelling' AND a.checkpoint->'cancelled'='true'::jsonb
              AND a.dispatch->>'authorization_permit' IS NULL
              AND (a.lease_token IS NULL OR a.lease_expires_at<=clock_timestamp())
              AND (a.checkpoint->>'pending_inference' IS NULL OR EXISTS (
                  SELECT 1 FROM llm_inferences i
                  WHERE i.id=CASE WHEN pg_input_is_valid(a.checkpoint->>'pending_inference','uuid')
                      THEN (a.checkpoint->>'pending_inference')::uuid END
                    AND i.request->>'purpose'='document.analysis'
                    AND i.request->'agent_id'=to_jsonb(a.agent_id)
                    AND i.status IN ('completed','failed','interrupted','stopped','paused')
                  FOR SHARE OF i SKIP LOCKED))
            ORDER BY a.updated_at,a.id LIMIT 32 FOR UPDATE OF a SKIP LOCKED
        ), settled AS (
            UPDATE llm_document_analyses a SET status='cancelled',updated_at=clock_timestamp(),
                lease_token=NULL,lease_expires_at=NULL,authorization_settled=true,error=NULL,
                output=jsonb_build_object('complete',false,'completed_batches',
                    coalesce(a.checkpoint->'completed_batches','0'::jsonb))
            FROM drained WHERE a.id=drained.id RETURNING a.id
        )
        SELECT (SELECT count(*) FROM settled),
               min(CASE WHEN lease_token IS NOT NULL THEN lease_expires_at
                        ELSE statement_timestamp()+interval '30 seconds' END)
        FROM llm_document_analyses WHERE status='cancelling'
          AND checkpoint->'cancelled'='true'::jsonb AND dispatch->>'authorization_permit' IS NULL",
    )
    .fetch_one(pool)
    .await
}
