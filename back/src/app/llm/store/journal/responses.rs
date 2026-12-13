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

async fn capture_response(
    tx: &mut sqlx::PgConnection,
    call: Uuid,
    frames: &[Value],
) -> Result<(), StoreError> {
    if let Some(frame) = frames
        .iter()
        .find(|frame| frame["type"] == "response.created")
    {
        let id = trace_field(&frame["response"], "id", 300)?.ok_or(StoreError::InvalidRequest(
            "Missing native Responses identity",
        ))?;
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
    if frames.iter().any(|frame| {
        frame["type"] == "response.output_text.delta"
            && frame["delta"].as_str().is_some_and(|text| !text.is_empty())
    }) {
        sqlx::query("UPDATE public.llm_calls SET first_token_at=COALESCE(first_token_at,clock_timestamp()),
                        first_output_at=COALESCE(first_output_at,clock_timestamp()) WHERE id=$1 AND first_output_at IS NULL")
                .bind(call).execute(&mut *tx).await?;
    }
    Ok(())
}

impl InferenceStore {
    /// Publish withheld function or schema frames in the terminal transaction.
    /// A concurrent stop, lost lease or failed settlement must leave no partial
    /// validated stream. Keep the same producer and sequence as live frames.
    pub(in crate::app::llm) async fn publish_verified_frames_in(
        &self,
        tx: &mut sqlx::PgConnection,
        lease: &Lease,
        call: Uuid,
        frames: Vec<Value>,
    ) -> Result<(), StoreError> {
        if frames.is_empty() {
            return Ok(());
        }
        let (operation, _) = verify_lease(tx, lease).await?;
        if operation.status != InferenceState::Running {
            return Ok(());
        }
        if !is_external_responses_streaming(&operation.request, &operation.authority()?) {
            return Err(StoreError::Conflict(
                "The call has no native Responses stream",
            ));
        }
        let last = lock_open_call(tx, Some(lease.attempt_id), call).await?;
        let length = i32::try_from(frames.len())
            .map_err(|_| StoreError::InvalidRequest("Too many Responses frames"))?;
        last.checked_add(length).ok_or(StoreError::InvalidRequest(
            "Inference call journal is too large",
        ))?;
        capture_response(tx, call, &frames).await?;
        let count=sqlx::query(
            "WITH reservation AS (
                UPDATE public.llm_inferences SET event_sequence=event_sequence+$3
                WHERE id=$1 RETURNING event_sequence-$3 AS base
            ), source AS (
                SELECT CASE WHEN payload ? 'producer' THEN jsonb_build_object('producer',payload->'producer')
                            ELSE '{}'::jsonb END AS producer
                FROM public.llm_call_events WHERE call_id=$2 AND sequence=1
            )
            INSERT INTO public.llm_call_events(id,call_id,sequence,inference_id,inference_sequence,payload,created_at)
            SELECT gen_random_uuid(),$2,$4::integer+n::integer,$1,base+n::integer,
                jsonb_build_object('kind','responses_frame','frame',frame,'schema_version','galaris.inference-event/v1',
                    'sequence',$4::integer+n::integer,'call_id',$2::uuid) || producer,clock_timestamp()
            FROM reservation CROSS JOIN source CROSS JOIN jsonb_array_elements($5::jsonb) WITH ORDINALITY AS f(frame,n)")
            .bind(lease.inference_id).bind(call).bind(length).bind(last).bind(Value::Array(frames))
            .execute(tx).await?.rows_affected();
        if count != length as u64 {
            return Err(StoreError::Conflict("Missing native Responses producer"));
        }
        Ok(())
    }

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
        capture_response(tx.as_mut(), call, std::slice::from_ref(&frame)).await?;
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
