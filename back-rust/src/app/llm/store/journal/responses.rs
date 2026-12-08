//! Provider frames belong only to the correlated public Responses socket.
//! Generic inference events continue to expose the canonical Agent results.

use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    InferenceState, InferenceStore, Lease, StoreError, append_event,
    is_external_responses_streaming, lock_open_call, trace_field, verify_lease,
};

pub(in crate::app::llm) struct ResponsesPage {
    pub frames: Vec<(i32, Uuid, Value)>,
    pub terminal: Option<Value>,
    pub ended: bool,
}

impl InferenceStore {
    pub(in crate::app::llm) async fn append_native_responses_frame(
        &self,
        lease: &Lease,
        call: Uuid,
        frame: Value,
    ) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        let (operation, _) = verify_lease(&mut tx, lease).await?;
        if !is_external_responses_streaming(&operation.request, &operation.authority()?) {
            return Err(StoreError::Conflict(
                "The call has no native Responses stream",
            ));
        }
        let last = lock_open_call(&mut tx, Some(lease.attempt_id), call).await?;
        if frame["type"] == "response.created" {
            let id = trace_field(&frame["response"], "id", 300)?.ok_or(
                StoreError::InvalidRequest("Missing native Responses identity"),
            )?;
            let captured = sqlx::query(
                "UPDATE public.llm_calls SET upstream_request_id=$2
                 WHERE id=$1 AND upstream_request_id IS NULL",
            )
            .bind(call)
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if captured != 1 {
                return Err(StoreError::Conflict(
                    "The Responses identity was already captured",
                ));
            }
        }
        if frame["type"] == "response.output_text.delta"
            && frame["delta"].as_str().is_some_and(|text| !text.is_empty())
        {
            sqlx::query("UPDATE public.llm_calls SET first_token_at=COALESCE(first_token_at,clock_timestamp()),
                        first_output_at=COALESCE(first_output_at,clock_timestamp()) WHERE id=$1 AND first_output_at IS NULL")
                .bind(call).execute(&mut *tx).await?;
        }
        append_event(
            &mut tx,
            Some(lease.inference_id),
            call,
            last,
            json!({"kind":"responses_frame", "frame":frame}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(in crate::app::llm) async fn read_native_responses_frames(
        &self,
        inference: Uuid,
        attempt: Uuid,
        after: i32,
        limit: i64,
    ) -> Result<ResponsesPage, StoreError> {
        if after < 0 || !(1..=500).contains(&limit) {
            return Err(StoreError::InvalidRequest("Invalid Responses event cursor"));
        }
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        let (status,result):(InferenceState,Option<Value>) = sqlx::query_as(
            "SELECT a.status::text,a.result FROM public.llm_inference_attempts a
             JOIN public.llm_inferences i ON i.id=a.inference_id
             WHERE a.inference_id=$1 AND a.id=$2 AND a.number=1 AND i.generation=1
               AND i.authority->'authenticated_direct'='true'::jsonb
               AND i.request#>>'{api_request,schema_version}'=$3 AND i.request#>>'{api_request,protocol}'='responses'
               AND i.request#>'{api_request,stream}'='true'::jsonb",
        ).bind(inference).bind(attempt).bind(crate::app::llm::chat_proxy::PROTOCOL_REQUEST)
            .fetch_optional(&mut *tx).await?.ok_or(StoreError::NotFound)?;
        let frames:Vec<(i32,Uuid,Value)> = sqlx::query_as(
            "SELECT e.inference_sequence,e.call_id,e.payload->'frame' FROM public.llm_call_events e
             JOIN public.llm_calls c ON c.id=e.call_id WHERE c.inference_attempt_id=$1 AND e.inference_id=$2
             AND e.inference_sequence>$3 AND e.payload->>'kind'='responses_frame'
             ORDER BY e.inference_sequence LIMIT $4",
        ).bind(attempt).bind(inference).bind(after).bind(limit).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        let ended = status.is_terminal() && frames.len() < limit as usize;
        Ok(ResponsesPage {
            frames,
            terminal: if ended { result } else { None },
            ended,
        })
    }
}
