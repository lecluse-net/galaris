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
        let file_backed = sqlx::query_scalar::<_, bool>(
            "SELECT request ? 'run_file' FROM public.llm_inferences WHERE id=$1",
        )
        .bind(lease.inference_id)
        .fetch_one(&mut **tx)
        .await?;
        if file_backed {
            let reference =
                super::files::write_blob(lease.inference_id, &serde_json::json!(prompt)).await?;
            let updated = sqlx::query(
                "UPDATE public.llm_call_events event
                 SET payload=jsonb_set(event.payload, '{request,system_ref}', $4::jsonb)
                 FROM public.llm_calls c
                 WHERE c.id=$1 AND c.inference_attempt_id=$2 AND c.status='running'
                   AND event.call_id=c.id AND event.inference_id=$3
                   AND event.sequence=1 AND event.payload->>'kind'='request'",
            )
            .bind(call_id)
            .bind(lease.attempt_id)
            .bind(lease.inference_id)
            .bind(reference)
            .execute(&mut **tx)
            .await?;
            if updated.rows_affected() != 1 {
                return Err(StoreError::LostLease);
            }
            return Ok(());
        }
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
