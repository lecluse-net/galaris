use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{InferenceStore, Lease, StoreError};

impl InferenceStore {
    /// Record the prompt actually sent, inside the same transaction that
    /// creates this request event. The durable operation stays unchanged.
    pub(crate) async fn record_effective_system_prompt_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        call_id: Uuid,
        prompt: &str,
    ) -> Result<(), StoreError> {
        let updated = sqlx::query(
            "WITH physical AS (
                UPDATE public.llm_calls SET system_prompt=$4
                 WHERE id=$1 AND inference_attempt_id=$2 AND status='running' RETURNING id
             )
             UPDATE public.llm_call_events event
                SET payload=jsonb_set(event.payload, '{request,system_prompt}', to_jsonb($4::text))
               FROM physical
              WHERE event.call_id=physical.id AND event.inference_id=$3
                AND event.sequence=1 AND event.payload->>'kind'='request'",
        )
        .bind(call_id)
        .bind(lease.attempt_id)
        .bind(lease.inference_id)
        .bind(prompt)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(StoreError::LostLease);
        }
        Ok(())
    }
}
