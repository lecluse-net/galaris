//! A late provider receipt can refine the accounting of the same physical
//! call. It never lets an expired lease deliver content or settle twice.
use super::{
    AIResult, CallAccounting, DetachedCall, InferenceStore, StoreError, notify_llm_call, tokens,
    verify_detached_permit,
};
use serde_json::json;
use sqlx::{Postgres, Transaction};

impl InferenceStore {
    pub(super) async fn detached_settlement(
        &self,
        call: &DetachedCall,
        purpose: Option<&str>,
        result: &AIResult,
        accounting: &CallAccounting,
    ) -> Result<Transaction<'static, Postgres>, StoreError> {
        let mut tx = self.pool.begin().await?;
        let id = call.id();
        match verify_detached_permit(&mut tx, id).await {
            Ok(()) => return Ok(tx),
            Err(StoreError::LostLease) => {}
            Err(error) => return Err(error),
        }
        let Some(evidence) = accounting.cost_evidence.as_ref() else {
            return Err(StoreError::LostLease);
        };
        let estimated = accounting.cost_estimated;
        if accounting.is_subscription
            || !accounting.cost.is_finite()
            || accounting.cost < 0.
            || accounting.inference_cost != accounting.cost
            || evidence["version"] != "llm-cost/v1"
            || evidence["currency"] != "USD"
            || evidence["source"] != (if estimated { "pricing" } else { "provider" })
        {
            return Err(StoreError::LostLease);
        }
        // lock_open_call has locked the matching row. Keep its original
        // counters when a later invoice reports a price without usage.
        let usage = &result.usage;
        let input = tokens(usage.input_tokens)?;
        let output = tokens(usage.output_tokens)?;
        let total = tokens(usage.input_tokens.saturating_add(usage.output_tokens))?;
        let counters = json!({"input_tokens":input,"output_tokens":output,"token_quality":usage.token_quality,
            "cache_read_tokens":tokens(usage.cache_read_tokens)?,
            "cache_write_tokens":tokens(usage.cache_write_tokens)?,
            "reasoning_tokens":tokens(usage.reasoning_tokens)?});
        let changed = sqlx::query(
            "UPDATE public.llm_calls SET cost=$2,inference_cost=$2,cost_estimated=$3,
              usage=usage || $4 || CASE WHEN total_tokens=0 AND $5>0 THEN $6 ELSE '{}'::jsonb END,
              input_tokens=CASE WHEN total_tokens=0 THEN $7 ELSE input_tokens END,
              output_tokens=CASE WHEN total_tokens=0 THEN $8 ELSE output_tokens END,
              cache_read_tokens=CASE WHEN total_tokens=0 THEN $9 ELSE cache_read_tokens END,
              cache_write_tokens=CASE WHEN total_tokens=0 THEN $10 ELSE cache_write_tokens END,
              reasoning_tokens=CASE WHEN total_tokens=0 THEN $11 ELSE reasoning_tokens END,
              total_tokens=CASE WHEN total_tokens=0 THEN $5 ELSE total_tokens END,
              updated_at=clock_timestamp()
            WHERE id=$1 AND inference_attempt_id IS NULL AND NOT is_subscription
              AND status IN ('completed','cancelled','failed') AND cost_estimated
              AND ($12::text IS NULL OR purpose=$12)
              AND COALESCE(usage#>>'{_galaris_cost,source}','unknown') IN ('unknown','pricing')
              AND (NOT $3 OR (cost=0 AND inference_cost=0
                AND coalesce(usage#>>'{_galaris_cost,source}','unknown')='unknown'))
              AND NOT EXISTS(SELECT FROM public.llm_provider_permits WHERE call_id=$1)",
        )
        .bind(id)
        .bind(accounting.cost)
        .bind(estimated)
        .bind(
            json!({"cost":accounting.cost,"cost_quality":if estimated{"estimated"}else{"exact"},
            "_galaris_cost":evidence}),
        )
        .bind(total)
        .bind(counters)
        .bind(input)
        .bind(output)
        .bind(tokens(usage.cache_read_tokens)?)
        .bind(tokens(usage.cache_write_tokens)?)
        .bind(tokens(usage.reasoning_tokens)?)
        .bind(purpose)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 1 {
            notify_llm_call(&mut tx, id).await?;
            tx.commit().await?;
        }
        Err(StoreError::LostLease)
    }
}
