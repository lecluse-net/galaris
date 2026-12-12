//! Publish a bounded public preview of a native Claude Deep turn.

use std::time::Duration;

use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;

use crate::app::{
    harness::contracts::{AIMessage, MessageType, StreamMode},
    services::team_directory::DirectoryRead,
};

use super::{
    DeepClaim, Encryption, InferenceAuthority, InferenceError, OriginClaim, check_bound_authority,
    deep_event,
};
use crate::app::conversation::{deep_text_admission::pending_text, deep_tools};

const BATCH_SIZE: usize = 16;
const BATCH_INTERVAL: Duration = Duration::from_millis(120);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const TEXT_LIMIT: usize = 4000;

enum PublicEvent {
    Text(String),
    Activity { read: DirectoryRead, success: bool },
}

impl PublicEvent {
    fn payload(&self) -> (&'static str, Value) {
        match self {
            Self::Text(content) => ("text", json!({"content": content})),
            Self::Activity { read, success } => (
                "activity",
                json!({"type":"tool", "tool_name":read.name(), "success":success,
                       "activity_state": if *success { "completed" } else { "failed" }}),
            ),
        }
    }
}

pub(super) struct Preview(Option<mpsc::Sender<PublicEvent>>);
pub(super) struct Publisher(mpsc::Receiver<PublicEvent>);

pub(super) fn channel() -> (Preview, Publisher) {
    let (sender, receiver) = mpsc::channel(BATCH_SIZE);
    (Preview(Some(sender)), Publisher(receiver))
}

impl Preview {
    pub(super) fn observe(&mut self, message: &AIMessage) {
        match (message.message_type, message.stream_mode) {
            (MessageType::Text, StreamMode::Delta) => {
                let mut rest = message.content.as_str();
                while !rest.is_empty() {
                    let end = rest
                        .char_indices()
                        .nth(TEXT_LIMIT)
                        .map_or(rest.len(), |(end, _)| end);
                    let (part, remaining) = rest.split_at(end);
                    if !self.push(PublicEvent::Text(part.into())) {
                        break;
                    }
                    rest = remaining;
                }
            }
            (MessageType::Tool, StreamMode::Snapshot)
                if message.stream_complete == Some(true)
                    && message
                        .tool_call_external_id
                        .as_deref()
                        .is_some_and(deep_tools::valid_call_id) =>
            {
                if let Some(read) = message
                    .tool_name
                    .as_deref()
                    .and_then(DirectoryRead::from_name)
                {
                    self.push(PublicEvent::Activity {
                        read,
                        success: message.success,
                    });
                }
            }
            _ => {}
        }
    }

    fn push(&mut self, event: PublicEvent) -> bool {
        if self
            .0
            .as_ref()
            .is_some_and(|sender| sender.try_send(event).is_ok())
        {
            return true;
        }
        // Never block the SDK on a Chat preview or resume after dropping part of the text.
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
        while let Some(first) = self.0.recv().await {
            batch.push(first);
            let deadline = Instant::now() + BATCH_INTERVAL;
            while batch.len() < BATCH_SIZE {
                match timeout_at(deadline, self.0.recv()).await {
                    Ok(Some(event)) => batch.push(event),
                    Ok(None) | Err(_) => break,
                }
            }
            match timeout(
                WRITE_TIMEOUT,
                write(pool, encryption, deep, &source, authority, &batch),
            )
            .await
            {
                Ok(Ok(())) => batch.clear(),
                Ok(Err(InferenceError::Forbidden)) => return,
                other => {
                    tracing::warn!(submission_id=%deep.submission_id, error=?other, "Could not publish Deep preview");
                    return;
                }
            }
        }
    }
}

async fn write(
    pool: &PgPool,
    encryption: &Encryption,
    deep: &DeepClaim,
    source: &OriginClaim,
    authority: &InferenceAuthority,
    batch: &[PublicEvent],
) -> Result<(), InferenceError> {
    let mut db = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    if !source.lock_room(&mut db).await? {
        return Err(InferenceError::Forbidden);
    }
    check_bound_authority(&mut db, source, authority, Some(encryption), None).await?;
    // A committed redirect or a parked submission can no longer publish this preview.
    if pending_text::redirect_requested(&mut db, deep)
        .await?
        .is_some()
    {
        return Err(InferenceError::Forbidden);
    }
    // Text produced from an effect or approval can contain data whose scope is
    // rechecked at terminal projection. Only a fixed activity receipt is public here.
    let plain_text: bool = sqlx::query_scalar(
        "SELECT encrypted_checkpoint IS NULL FROM public.deep_submissions WHERE id=$1",
    )
    .bind(deep.submission_id)
    .fetch_one(&mut *db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    for event in batch {
        if plain_text || matches!(event, PublicEvent::Activity { .. }) {
            let (kind, payload) = event.payload();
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
    final_text: &str,
) -> Result<(), InferenceError> {
    let streamed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.deep_events WHERE submission_id=$1 AND kind='text')",
    )
    .bind(submission)
    .fetch_one(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if !streamed {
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

#[cfg(test)]
mod tests;
