//! Publish Deep previews in bounded batches. Thinking text is sealed for requester-only replay.

use std::{sync::Arc, time::Duration};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    time::{Instant, timeout_at},
};
use uuid::Uuid;

use crate::app::{
    inference::contracts::{AIMessage, MessageType, StreamMode},
    inference::store::{files, stream},
    conversation::mcp_port::native::console::work::WorkTool,
};

use super::{
    DeepClaim, Encryption, InferenceAuthority, InferenceError, OriginClaim, check_bound_authority,
    deep_event, deep_events,
};
use crate::app::conversation::{deep_text_admission::pending_text, deep_tools};

const BATCH_SIZE: usize = 256;
const QUEUE_LIMIT: usize = 16_384;
const QUEUE_BYTES: usize = 256 * 1024;
const BATCH_INTERVAL: Duration = Duration::from_millis(120);
const TEXT_LIMIT: usize = 4000;

enum PublicEvent {
    Text(String),
    Thinking { block: Uuid, delta: String, complete: bool },
    Activity { read: WorkTool, reference: Uuid, outcome: Option<bool> },
}

impl PublicEvent {
    fn payload(&self) -> (&'static str, Value) {
        match self {
            Self::Text(content) => ("text", json!({"content": content})),
            Self::Thinking { .. } => ("activity", json!({"type":"thinking"})),
            Self::Activity { read, reference, outcome } => (
                "activity",
                json!({"type":"tool", "tool_name":read.name(), "activity_ref":reference,
                       "success":outcome, "activity_state":match outcome {
                           None => "running", Some(true) => "completed", Some(false) => "failed"
                       }}),
            ),
        }
    }
}

struct Queued {
    event: PublicEvent,
    _permit: OwnedSemaphorePermit,
}
pub(super) struct Preview(Option<mpsc::Sender<Queued>>, Arc<Semaphore>, Uuid);
pub(super) struct Publisher(mpsc::Receiver<Queued>);

pub(super) fn channel() -> (Preview, Publisher) {
    let (sender, receiver) = mpsc::channel(QUEUE_LIMIT);
    (
        Preview(Some(sender), Arc::new(Semaphore::new(QUEUE_BYTES)), Uuid::new_v4()),
        Publisher(receiver),
    )
}

impl Preview {
    pub(super) async fn observe(&mut self, message: &AIMessage) {
        match (message.message_type, message.stream_mode) {
            (MessageType::Tool, StreamMode::Delta)
                if message.success
                    && message.tool_name.as_deref() == Some("thinking")
                    && message.tool_arguments.is_none()
                    && message.tool_result.is_none()
                    && message.tool_call_external_id.is_none()
                    && message.stream_complete.is_some() =>
            {
                if let Some(id) = message.stream_id.as_deref() {
                    let block = Uuid::new_v5(&Uuid::NAMESPACE_OID, id.as_bytes());
                    let mut rest = message.content.as_str();
                    loop {
                        let end = rest
                            .char_indices()
                            .nth(TEXT_LIMIT)
                            .map_or(rest.len(), |(n, _)| n);
                        let (delta, remaining) = rest.split_at(end);
                        if !self
                            .push(PublicEvent::Thinking {
                                block,
                                delta: delta.to_owned(),
                                complete: remaining.is_empty()
                                    && message.stream_complete == Some(true),
                            })
                            .await
                            || remaining.is_empty()
                        {
                            break;
                        }
                        rest = remaining;
                    }
                }
            }
            (MessageType::Text, StreamMode::Delta)
                if message.success
                    && message.tool_name.is_none()
                    && message.tool_arguments.is_none()
                    && message.tool_result.is_none()
                    && message.tool_call_external_id.is_none() =>
            {
                let mut rest = message.content.as_str();
                while !rest.is_empty() {
                    let end = rest
                        .char_indices()
                        .nth(TEXT_LIMIT)
                        .map_or(rest.len(), |(end, _)| end);
                    let (part, remaining) = rest.split_at(end);
                    if !self.push(PublicEvent::Text(part.into())).await {
                        break;
                    }
                    rest = remaining;
                }
            }
            (MessageType::Tool, StreamMode::Snapshot)
                if message.stream_complete.is_some()
                    && message
                        .tool_call_external_id
                        .as_deref()
                        .is_some_and(deep_tools::valid_call_id) =>
            {
                if let Some(read) = message
                    .tool_name
                    .as_deref()
                    .and_then(WorkTool::from_name)
                {
                    let id = message.tool_call_external_id.as_deref().unwrap_or_default();
                    self.push(PublicEvent::Activity {
                        read,
                        reference: Uuid::new_v5(&self.2, id.as_bytes()),
                        outcome: message.stream_complete.filter(|done| *done).map(|_| message.success),
                    }).await;
                }
            }
            _ => {}
        }
    }

    async fn push(&mut self, event: PublicEvent) -> bool {
        let weight = match &event {
            PublicEvent::Text(text) => text.len(),
            PublicEvent::Thinking { delta, .. } => delta.len().max(1),
            PublicEvent::Activity { .. } => 1,
        };
        // The publisher, provider and lease renewal are polled concurrently.
        // Every text part fits the byte window, including UTF-8 thinking blocks.
        if let Some(sender) = self.0.as_ref()
            && let Ok(permit) = self.1.clone().acquire_many_owned(weight as u32).await
            && sender
                .send(Queued {
                    event,
                    _permit: permit,
                })
                .await
                .is_ok()
        {
            return true;
        }
        self.0 = None;
        false
    }
}

impl Publisher {
    pub(super) async fn publish(
        mut self,
        pool: &PgPool,
        encryption: &Encryption,
        deep: &DeepClaim,
        authority: &InferenceAuthority,
    ) {
        let source = OriginClaim::Deep(deep.clone());
        let mut batch = Vec::with_capacity(BATCH_SIZE);
        let mut output = Output::default();
        while let Some(first) = self.0.recv().await {
            batch.push(first);
            let deadline = Instant::now() + BATCH_INTERVAL;
            while batch.len() < BATCH_SIZE
                && !batch.last().is_some_and(|item| matches!(item.event, PublicEvent::Activity { .. }))
            {
                match timeout_at(deadline, self.0.recv()).await {
                    Ok(Some(event)) => batch.push(event),
                    Ok(None) | Err(_) => break,
                }
            }
            match write(
                pool,
                encryption,
                deep,
                &source,
                authority,
                &batch,
                &mut output,
            )
            .await
            {
                Ok(()) => batch.clear(),
                Err(InferenceError::Forbidden) => return,
                other => {
                    tracing::warn!(submission_id=%deep.submission_id, error=?other, "Could not publish Deep preview");
                    return;
                }
            }
        }
    }
}

#[derive(Default)]
struct Output {
    active: Option<(Uuid, stream::Writer)>,
    thinking_block: Option<Uuid>,
}

// A public text span has its own namespace. A reference cannot read the
// inference stream, nor can another submission open this span by its nonce.
fn preview_id(submission: Uuid, nonce: Uuid) -> Uuid {
    Uuid::new_v5(&submission, nonce.as_bytes())
}

impl Output {
    async fn append(
        &mut self,
        db: &mut Transaction<'_, Postgres>,
        deep: &DeepClaim,
        parts: &[&str],
        deadline: std::time::Instant,
        thinking: Option<Uuid>,
    ) -> Result<(), InferenceError> {
        if self.thinking_block != thinking {
            self.active = None;
            self.thinking_block = thinking;
        }
        // An idle span may have outlived its writer's lease. Never revive
        // a stale writer. Start a fresh span under the rechecked room lock.
        if self
            .active
            .as_ref()
            .is_some_and(|(_, writer)| writer.expired())
        {
            self.active = None;
        }
        let run = deep.lease_token;
        let submission = deep.submission_id;
        let first = self.active.is_none();
        if first {
            let nonce = Uuid::new_v4();
            let writer = stream::Writer::open(run, preview_id(submission, nonce), submission)
                .await
                .map_err(|_| InferenceError::Storage)?;
            self.active = Some((nonce, writer));
        }
        let (nonce, writer) = self.active.as_mut().ok_or(InferenceError::Storage)?;
        writer.set_deadline(deadline);
        writer
            .append_deltas(parts)
            .await
            .map_err(|_| InferenceError::Storage)?;
        if first {
            // The first synced batch publishes one SQL anchor. A rollback
            // leaves only an unreachable nonce. Later batches need no DML.
            let mut reference = json!({"preview_run":run, "preview_stream":nonce});
            let kind = if let Some(block) = thinking {
                reference["type"] = json!("thinking");
                reference["activity_ref"] = json!(block);
                "activity"
            } else {
                "text"
            };
            deep_event(db, submission, kind, reference).await?;
        }
        Ok(())
    }
}

fn invalid() -> sqlx::Error {
    sqlx::Error::Protocol("Invalid Deep preview".into())
}

fn identity(submission: Uuid, payload: &Value) -> Result<(Uuid, Uuid), sqlx::Error> {
    let run = serde_json::from_value(payload["preview_run"].clone()).map_err(|_| invalid())?;
    let nonce = serde_json::from_value(payload["preview_stream"].clone()).map_err(|_| invalid())?;
    Ok((run, preview_id(submission, nonce)))
}

pub(in crate::app::conversation) fn updates(
    submission: Uuid,
    payload: &Value,
) -> Result<tokio::sync::watch::Receiver<u64>, sqlx::Error> {
    let (run, span) = identity(submission, payload)?;
    Ok(stream::subscribe(run, span))
}

pub(in crate::app::conversation) async fn span_length(
    submission: Uuid,
    payload: &Value,
) -> Result<i32, sqlx::Error> {
    let (run, span) = identity(submission, payload)?;
    let count = if let Some(value) = payload.get("count") {
        value.as_u64().ok_or_else(invalid)?
    } else {
        stream::highwater(run, span).await.map_err(|_| invalid())?
    };
    // deep_events.sequence and deep_submissions.last_sequence are int4.
    i32::try_from(count)
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(invalid)
}

/// Readers pass an exclusive index relative to the span, never a provider
/// cursor. The disk index seeks directly to this page on a cold reconnect.
pub(in crate::app::conversation) async fn page(
    submission: Uuid,
    payload: &Value,
    mut after: u64,
    end: u64,
) -> Result<Vec<String>, sqlx::Error> {
    let (run, span) = identity(submission, payload)?;
    let mut parts = Vec::new();
    while after < end {
        let frames = stream::read(run, span, after)
            .await
            .map_err(|_| invalid())?;
        if frames.is_empty() {
            return Err(invalid());
        }
        for frame in frames {
            if frame.call != submission
                || frame.sequence != after + 1
                || frame.message.stream_mode != StreamMode::Delta
                || frame.message.content.is_empty()
                || frame.message.content.chars().count() > TEXT_LIMIT
            {
                return Err(invalid());
            }
            parts.push(frame.message.content);
            after += 1;
            if after == end {
                break;
            }
        }
    }
    Ok(parts)
}

/// Under the room lock, turn the live first position into a closed last
/// position before allocating the next activity, failure or text span.
/// A lost optional preview cannot cancel a valid reply or prevent a stop.
/// Return false if there is no safe cursor for a subsequent public event.
pub(in crate::app::conversation) async fn seal(
    db: &mut Transaction<'_, Postgres>,
    submission: Uuid,
) -> Result<bool, InferenceError> {
    let Some((id, first, payload)) = sqlx::query_as::<_, (Uuid, i32, Value)>(
        "SELECT e.id,e.sequence,e.payload FROM public.deep_submissions d
         JOIN public.deep_events e ON e.submission_id=d.id AND e.sequence=d.last_sequence
           WHERE d.id=$1 AND e.payload ? 'preview_stream'
           AND NOT e.payload ? 'count' FOR UPDATE OF d",
    )
    .bind(submission)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    else {
        return Ok(true);
    };
    let Ok(count) = span_length(submission, &payload).await else {
        tracing::warn!(submission_id=%submission, "Deep preview cursor is unavailable");
        return Ok(false);
    };
    let end = first
        .checked_add(count - 1)
        .ok_or(InferenceError::Storage)?;
    sqlx::query(
        "WITH closed AS (
           UPDATE public.deep_events SET sequence=$2,payload=payload || jsonb_build_object('count',$3::int)
           WHERE id=$1 RETURNING submission_id
         ) UPDATE public.deep_submissions SET last_sequence=$2 WHERE id=(SELECT submission_id FROM closed)",
    ).bind(id).bind(end).bind(count).execute(&mut **db).await.map_err(|_| InferenceError::Storage)?;
    Ok(true)
}

async fn write(
    pool: &PgPool,
    encryption: &Encryption,
    deep: &DeepClaim,
    source: &OriginClaim,
    authority: &InferenceAuthority,
    batch: &[Queued],
    output: &mut Output,
) -> Result<(), InferenceError> {
    let mut db = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    if !source.lock_room(&mut db).await? {
        return Err(InferenceError::Forbidden);
    }
    let grant = check_bound_authority(&mut db, source, authority, Some(encryption), None).await?;
    if let Some(image) = &authority.conversation_image
        && !super::image_input::can_read(&mut db, &grant, deep.agent_id, image).await?
    {
        return Err(InferenceError::Forbidden);
    }
    let remaining = (grant.lease_until - chrono::Utc::now())
        .to_std()
        .map_err(|_| InferenceError::Forbidden)?;
    let deadline = std::time::Instant::now() + remaining;
    // Text produced from an effect or approval can contain data whose scope is
    // rechecked at terminal projection. Only a fixed activity receipt is public here.
    let (plain_text, compact, open, redirect): (bool, bool, Option<String>, bool) = sqlx::query_as(
        "SELECT d.encrypted_checkpoint IS NULL,
                EXISTS (SELECT FROM public.llm_inferences WHERE id=$2 AND request ? 'run_file'),
                e.payload->>'preview_stream',
                EXISTS (SELECT FROM public.deep_submissions queued
                        WHERE queued.redirects_submission_id=d.id AND queued.state='queued' AND NOT queued.stop_requested)
         FROM public.deep_submissions d LEFT JOIN public.deep_events e
           ON e.submission_id=d.id AND e.sequence=d.last_sequence AND NOT e.payload ? 'count'
         WHERE d.id=$1 AND d.state='running' AND d.lease_token=$2 AND NOT d.stop_requested",
    )
    .bind(deep.submission_id)
    .bind(deep.lease_token)
    .fetch_optional(&mut *db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    // The room lock excludes new redirect admissions. Only a candidate
    // needs the full authorization, journal and frozen input check.
    if redirect && pending_text::redirect_requested(&mut db, deep).await?.is_some() {
        return Err(InferenceError::Forbidden);
    }
    if let Some((id, _)) = output.active.as_ref()
        && open != Some(id.to_string())
    {
        return Err(InferenceError::Forbidden);
    }
    for group in batch.chunk_by(|a, b| {
        matches!(
            (&a.event, &b.event),
            (PublicEvent::Text(_), PublicEvent::Text(_))
        ) || matches!(
            (&a.event, &b.event),
            (PublicEvent::Thinking { block: x, .. }, PublicEvent::Thinking { block: y, .. }) if x == y
        )
    }) {
        let event = &group[0].event;
        if let PublicEvent::Thinking { block, .. } = event {
            if !plain_text {
                continue;
            }
            let mut content = String::new();
            let mut complete = false;
            for item in group {
                if let PublicEvent::Thinking { delta, complete: done, .. } = &item.event {
                    content.push_str(delta);
                    complete = *done;
                }
            }
            // Only a span reference enters SQL. Keep encrypted frames below TEXT_LIMIT,
            // even for multibyte text and JSON escapes.
            let mut rest = content.as_str();
            let mut frames = Vec::new();
            loop {
                let end = rest.char_indices().nth(400).map_or(rest.len(), |(n, _)| n);
                let last = end == rest.len();
                frames.push(encryption.encrypt(&json!([
                    deep.submission_id, block, &rest[..end], complete && last
                ]).to_string()));
                if last { break; }
                rest = &rest[end..];
            }
            for chunk in frames.chunks(64) {
                let parts: Vec<_> = chunk.iter().map(String::as_str).collect();
                output.append(&mut db, deep, &parts, deadline, Some(*block)).await?;
            }
            continue;
        }
        if matches!(event, PublicEvent::Text(_)) {
            if !plain_text {
                continue;
            }
            if compact {
                let parts: Vec<_> = group
                    .iter()
                    .filter_map(|event| match &event.event {
                        PublicEvent::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                output.append(&mut db, deep, &parts, deadline, None).await?;
                continue;
            }
        }
        output.active = None;
        for item in group {
            let (kind, payload) = item.event.payload();
            deep_event(&mut db, deep.submission_id, kind, payload).await?;
        }
    }
    db.commit().await.map_err(|_| InferenceError::Storage)
}

/// Preserve the terminal-only trace for drivers without public deltas. When
/// deltas are available, the canonical Messenger reply carries the final text.
pub(super) async fn record_text_fallback(
    db: &mut Transaction<'_, Postgres>,
    submission: Uuid,
    run: Uuid,
    final_text: &str,
) -> Result<(), InferenceError> {
    let (streamed, compact): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT FROM public.deep_events WHERE submission_id=$1 AND kind='text'),
                EXISTS (SELECT FROM public.llm_inferences WHERE id=$2 AND request ? 'run_file')",
    )
    .bind(submission)
    .bind(run)
    .fetch_one(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if streamed && compact {
        seal(db, submission).await?;
    } else if !streamed && compact && !final_text.is_empty() {
        let count = i32::try_from(final_text.chars().count().div_ceil(TEXT_LIMIT))
            .map_err(|_| InferenceError::Storage)?;
        let reference = json!({
            "reply_hash":hex::encode(Sha256::digest(final_text.as_bytes())), "count":count,
        });
        deep_events(db, submission, "text", reference, count).await?;
    } else if !streamed {
        let mut chars = final_text.chars();
        loop {
            let part: String = chars.by_ref().take(TEXT_LIMIT).collect();
            if part.is_empty() {
                break;
            }
            deep_event(db, submission, "text", json!({"content":part})).await?;
        }
    }
    Ok(())
}

/// Resolve only a committed public preview, never a provider transcript.
/// A terminal-only driver already has a canonical Messenger reply.
pub(in crate::app::conversation) async fn read_text(
    submission: Uuid,
    reference: &Value,
    reply: Option<&str>,
) -> Result<Vec<String>, sqlx::Error> {
    let invalid = || sqlx::Error::Protocol("Invalid Deep preview".into());
    let count = reference["count"].as_u64().ok_or_else(invalid)?;
    if count == 0 {
        return Err(invalid());
    }
    if let Some(hash) = reference["reply_hash"].as_str() {
        let text = reply.ok_or_else(invalid)?;
        if hex::encode(Sha256::digest(text.as_bytes())) != hash
            || text.chars().count().div_ceil(TEXT_LIMIT) as u64 != count
        {
            return Err(invalid());
        }
        let mut chars = text.chars();
        return Ok((0..count)
            .map(|_| chars.by_ref().take(TEXT_LIMIT).collect())
            .collect());
    }
    let run = serde_json::from_value(reference["preview_run"].clone()).map_err(|_| invalid())?;
    let mut blob = files::read_blob(run, reference)
        .await
        .map_err(|_| invalid())?;
    if blob["public_deep_preview"] != json!(submission) {
        return Err(invalid());
    }
    let parts: Vec<String> = serde_json::from_value(blob["parts"].take()).map_err(|_| invalid())?;
    if parts.len() as u64 != count
        || parts.iter().any(String::is_empty)
    {
        return Err(invalid());
    }
    Ok(parts)
}

#[cfg(test)]
#[path = "../tests/execution/deep_stream/mod.rs"]
mod tests;
