//! Provider frames belong only to the correlated public Responses socket.
//! Generic inference events continue to expose the canonical Agent results.

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use super::super::{Claim, files, hydrate_result, stream};

use super::{
    InferenceState, InferenceStore, Lease, StoreError, append_event,
    is_external_responses_streaming, lock_open_call, response_id, upstream_index, verify_lease,
};

pub(in crate::app::llm) struct ResponsesPage {
    pub frames: Vec<(i32, Uuid, Value)>,
    pub terminal: Option<Value>,
    pub ended: bool,
}

// Raw SSE events must never be readable through the canonical text cursor.
// The separate writer shares the worker's bounded grant and streaming cache.
pub(in crate::app::llm) struct ResponsesWriter<'a> {
    store: &'a InferenceStore,
    claim: &'a Claim,
    call: Uuid,
    writer: Option<stream::Writer>,
    upstream: Option<String>,
    first_text: Option<DateTime<Utc>>,
    buffered: Vec<String>,
    bytes: usize,
    pub(crate) flush_at: tokio::time::Instant,
}

const CHUNK: usize = 64 * 1024;
const MAX_FRAME: usize = 2 * 1024 * 1024;

impl ResponsesWriter<'_> {
    pub(crate) fn renew(&mut self, deadline: Instant) {
        if let Some(writer) = &mut self.writer {
            writer.set_deadline(deadline);
        }
    }

    pub(crate) fn pending(&self) -> bool {
        !self.buffered.is_empty()
    }

    pub(crate) async fn flush(&mut self) -> Result<(), StoreError> {
        if !self.pending() {
            return Ok(());
        }
        let parts = self.buffered.iter().map(String::as_str).collect::<Vec<_>>();
        self.writer
            .as_mut()
            .ok_or_else(StoreError::storage)?
            .append_deltas(&parts)
            .await?;
        self.buffered.clear();
        self.bytes = 0;
        Ok(())
    }

    pub(crate) async fn push(&mut self, frame: Value) -> Result<(), StoreError> {
        self.observe(&frame)?;
        let lease = &self.claim.lease;
        if self.claim.request.get("run_file").is_none() {
            return self.store.append_native_responses_frame(lease, self.call, frame).await;
        }
        let first = self.writer.is_none();
        if first {
            let mut tx = self.store.pool.begin().await?;
            let (op, _) = verify_lease(&mut tx, lease).await?;
            if op.status != InferenceState::Running
                || !is_external_responses_streaming(&op.request, &op.authority()?)
                || frame["type"] != "response.created"
            {
                return Err(StoreError::LostLease);
            }
            lock_open_call(&mut tx, Some(lease.attempt_id), self.call).await?;
            tx.commit().await?;
            self.writer = Some(stream::Writer::open(
                lease.inference_id,
                InferenceStore::responses_stream_id(lease.attempt_id),
                self.call,
            ).await?);
        }
        // A provider event can exceed a journal chunk. Only the last chunk
        // ends with a newline. JSON strings escape their embedded newlines.
        let mut encoded = frame.to_string();
        if encoded.len() > MAX_FRAME {
            return Err(StoreError::InvalidRequest("Native Responses frame exceeds its budget"));
        }
        encoded.push('\n');
        let mut rest = encoded.as_str();
        while !rest.is_empty() {
            let size = rest.floor_char_boundary(CHUNK.min(rest.len()));
            if self.bytes + size > 4 * CHUNK || self.buffered.len() == 256 {
                self.flush().await?;
            }
            if !self.pending() {
                self.flush_at = tokio::time::Instant::now() + Duration::from_millis(40);
            }
            self.buffered.push(rest[..size].to_owned());
            self.bytes += size;
            rest = &rest[size..];
        }
        if first {
            self.flush().await?;
        }
        Ok(())
    }

    fn observe(&mut self, frame: &Value) -> Result<(), StoreError> {
        if frame["type"] == "response.created" {
            if self.upstream.is_some() {
                return Err(StoreError::Conflict("The Responses identity was already captured"));
            }
            let id = response_id(&frame["response"]).ok_or(
                StoreError::InvalidRequest("Missing native Responses identity"),
            )?;
            self.upstream = Some(id.to_owned());
        } else if frame["type"] == "response.output_text.delta"
            && frame["delta"].as_str().is_some_and(|s| !s.is_empty())
        {
            self.first_text.get_or_insert_with(Utc::now);
        }
        Ok(())
    }
}

impl InferenceStore {
    pub(in crate::app::llm) fn responses_stream_id(attempt: Uuid) -> Uuid {
        Uuid::new_v5(&attempt, b"native-responses-wire/v1")
    }

    pub(in crate::app::llm) fn responses_writer<'a>(
        &'a self,
        claim: &'a Claim,
        call: Uuid,
    ) -> ResponsesWriter<'a> {
        ResponsesWriter {
            store: self,
            claim,
            call,
            writer: None,
            upstream: None,
            first_text: None,
            buffered: Vec::new(),
            bytes: 0,
            flush_at: tokio::time::Instant::now(),
        }
    }
}

impl ResponsesWriter<'_> {
    /// Record the live identity and first text once, including failures and
    /// interruptions. Only a successful call may publish withheld output.
    pub(in crate::app::llm) async fn settle_in(
        &mut self,
        tx: &mut sqlx::PgConnection,
        verified: Option<Vec<Value>>,
    ) -> Result<(), StoreError> {
        let claim = self.claim;
        let lease = &claim.lease;
        let call = self.call;
        let (operation, _) = verify_lease(tx, lease).await?;
        if !is_external_responses_streaming(&operation.request, &operation.authority()?) {
            return Err(StoreError::Conflict(
                "The call has no native Responses stream",
            ));
        }
        let last = lock_open_call(tx, Some(lease.attempt_id), call).await?;
        let verified = verified.filter(|_| operation.status == InferenceState::Running);
        if let Some(frames) = &verified {
            for frame in frames {
                self.observe(frame)?;
            }
        }
        if let Some(id) = self.upstream.as_deref() {
            sqlx::query(
                "UPDATE public.llm_calls SET upstream_request_id=$2,
                 first_token_at=COALESCE(first_token_at,$3),
                 first_output_at=COALESCE(first_output_at,$3) WHERE id=$1",
            )
            .bind(call)
            .bind(upstream_index(id))
            .bind(self.first_text)
            .execute(&mut *tx)
            .await?;
        }
        let Some(frames) = verified else { return Ok(()) };
        if operation.request.get("run_file").is_some() {
            // These frames are held by Rig for output validation. Their
            // reference and the terminal result must commit together.
            let extra = if frames.is_empty() {
                Value::Null
            } else {
                files::write_blob(lease.inference_id, &json!({
                    "attempt":lease.attempt_id, "call":call, "frames":frames
                })).await?
            };
            let count = stream::highwater(
                lease.inference_id,
                InferenceStore::responses_stream_id(lease.attempt_id),
            ).await?;
            return append_event(
                tx, Some(lease.inference_id), call, last,
                json!({"kind":"responses_seal", "count":count, "verified":extra}),
            ).await;
        }
        if frames.is_empty() {
            return Ok(());
        }
        let length = i32::try_from(frames.len())
            .map_err(|_| StoreError::InvalidRequest("Too many Responses frames"))?;
        last.checked_add(length).ok_or(StoreError::InvalidRequest(
            "Inference call journal is too large",
        ))?;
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
}

impl InferenceStore {
    async fn append_native_responses_frame(
        &self,
        lease: &Lease,
        call: Uuid,
        frame: Value,
    ) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        let (operation, _) = verify_lease(&mut tx, lease).await?;
        if operation.status != InferenceState::Running
            || !is_external_responses_streaming(&operation.request, &operation.authority()?)
        {
            return Err(StoreError::Conflict(
                "The call has no native Responses stream",
            ));
        }
        let last = lock_open_call(&mut tx, Some(lease.attempt_id), call).await?;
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
        if after < 0 || limit < 1 {
            return Err(StoreError::InvalidRequest("Invalid Responses event cursor"));
        }
        let page_size = usize::try_from(limit).unwrap_or(usize::MAX);
        let (status,result,file,call,seal):(InferenceState,Option<Value>,bool,Option<Uuid>,Option<Value>) = sqlx::query_as(
            "SELECT i.status::text,a.result,i.request ? 'run_file',c.id,e.payload
             FROM public.llm_inference_attempts a
             JOIN public.llm_inferences i ON i.id=a.inference_id
             LEFT JOIN LATERAL (
                 SELECT id FROM llm_calls WHERE inference_attempt_id=a.id
                 ORDER BY started_at DESC,id DESC LIMIT 1
             ) c ON true
             LEFT JOIN llm_call_events e ON e.call_id=c.id AND e.inference_id=i.id
                 AND e.payload->>'kind'='responses_seal'
             WHERE a.inference_id=$1 AND a.id=$2 AND a.number=1 AND i.generation=1
               AND i.authority->'authenticated_direct'='true'::jsonb
               AND i.request#>>'{api_request,schema_version}'=$3 AND i.request#>>'{api_request,protocol}'='responses'
               AND i.request#>'{api_request,stream}'='true'::jsonb",
        ).bind(inference).bind(attempt).bind(crate::app::llm::chat_proxy::PROTOCOL_REQUEST)
            .fetch_optional(&self.pool).await?.ok_or(StoreError::NotFound)?;
        let mut page = if file {
            let anchor = call.map(|call| (call, seal));
            read_file_page(inference, attempt, after, page_size, status, result, anchor).await?
        } else {
            let frames = if matches!(status, InferenceState::Running | InferenceState::Failed | InferenceState::Completed) {
                sqlx::query_as(
                    "SELECT e.inference_sequence,e.call_id,e.payload->'frame' FROM public.llm_call_events e
                     JOIN public.llm_calls c ON c.id=e.call_id WHERE c.inference_attempt_id=$1 AND e.inference_id=$2
                     AND e.inference_sequence>$3 AND e.payload->>'kind'='responses_frame'
                     ORDER BY e.inference_sequence LIMIT $4",
                ).bind(attempt).bind(inference).bind(after).bind(limit).fetch_all(&self.pool).await?
            } else {
                Vec::new()
            };
            let ended = status.is_terminal() && frames.len() < page_size;
            ResponsesPage { frames, terminal: if ended { result } else { None }, ended }
        };
        // A stop can commit while a page is being read from disk. Recheck
        // only nonempty live pages, never individual provider events.
        if status == InferenceState::Running && !page.frames.is_empty()
            && !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM llm_inferences WHERE id=$1
                    AND status IN ('running','completed','failed'))",
            )
            .bind(inference)
            .fetch_one(&self.pool)
            .await?
        {
            page.frames.clear();
        }
        Ok(page)
    }
}

async fn read_file_page(
    run: Uuid,
    attempt: Uuid,
    after: i32,
    limit: usize,
    status: InferenceState,
    result: Option<Value>,
    anchor: Option<(Uuid, Option<Value>)>,
) -> Result<ResponsesPage, StoreError> {
    let mut page = ResponsesPage {
        frames: Vec::new(),
        terminal: None,
        ended: false,
    };
    let completed = status == InferenceState::Completed;
    if completed && !matches!(anchor, Some((_, Some(_)))) {
        return Err(StoreError::storage());
    }
    if let Some((call, seal)) = anchor
        && matches!(status, InferenceState::Running | InferenceState::Failed | InferenceState::Completed)
    {
        let slot = InferenceStore::responses_stream_id(attempt);
        let count = stream::highwater(run, slot).await?;
        if completed && seal.as_ref().and_then(|s| s["count"].as_u64()) != Some(count) {
            return Err(StoreError::storage());
        }
        let mut cursor = after as u64;
        let mut encoded = String::new();
        while cursor < count {
            let batch = stream::read(run, slot, cursor).await?;
            if batch.is_empty() {
                return Err(StoreError::storage());
            }
            for frame in batch {
                if cursor == count {
                    break;
                }
                if frame.call != call || frame.sequence != cursor + 1 {
                    return Err(StoreError::storage());
                }
                cursor += 1;
                encoded.push_str(&frame.message.content);
                if encoded.len() > MAX_FRAME + 1 {
                    return Err(StoreError::storage());
                }
                if encoded.ends_with('\n') {
                    let value = serde_json::from_str(&encoded).map_err(|_| StoreError::storage())?;
                    page.frames.push((cursor as i32, call, value));
                    encoded.clear();
                    if page.frames.len() == limit {
                        return Ok(page);
                    }
                }
            }
        }
        if !encoded.is_empty() && completed {
            return Err(StoreError::storage());
        }
        if completed && let Some(reference) = seal.as_ref().and_then(|s| s.get("verified"))
            && !reference.is_null()
        {
            // Verify the exact successful attempt before releasing client
            // functions or schema-constrained output, even across pages.
            let restored = hydrate_result(run, attempt, result.ok_or_else(StoreError::storage)?).await?;
            if restored["success"] != true {
                return Err(StoreError::storage());
            }
            let mut verified = files::read_blob(run, reference).await?;
            if verified["attempt"] != json!(attempt) || verified["call"] != json!(call) {
                return Err(StoreError::storage());
            }
            let frames = verified["frames"].as_array_mut().ok_or_else(StoreError::storage)?;
            let offset = cursor.saturating_sub(count) as usize;
            for frame in frames.iter_mut().skip(offset) {
                cursor += 1;
                page.frames.push((cursor as i32, call, frame.take()));
                if page.frames.len() == limit {
                    return Ok(page);
                }
            }
            page.terminal = Some(restored);
            page.ended = true;
            return Ok(page);
        }
    }
    if status.is_terminal() {
        let reference = result.ok_or_else(StoreError::storage)?;
        page.terminal = Some(hydrate_result(run, attempt, reference).await?);
        page.ended = true;
    }
    Ok(page)
}
