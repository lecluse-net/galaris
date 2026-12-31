//! Keep the first visible Chat token live. Bound subsequent bursts by
//! time and UTF-8 bytes without retaining another copy of the whole answer.
use crate::app::inference::store::{Claim, InferenceStore, StoreError};
use tokio::time::{Duration, Instant};
use uuid::Uuid;
use crate::app::inference::contracts::{AIMessage, MessageType, StreamMode};
use sha2::{Digest, Sha256};

const BYTES: usize = 65_536;
const DELAY: Duration = Duration::from_millis(40);

pub(crate) struct ChatJournal<'a> {
    store: &'a InferenceStore,
    claim: &'a Claim,
    call: Uuid,
    current: Option<String>,
    prefix: Sha256,
    length: usize,
    pending: Option<AIMessage>,
    pub deadline: Instant,
}

impl<'a> ChatJournal<'a> {
    pub fn new(store: &'a InferenceStore, claim: &'a Claim, call: Uuid) -> Self {
        Self {
            store,
            claim,
            call,
            current: None,
            prefix: Sha256::new(),
            length: 0,
            pending: None,
            deadline: Instant::now(),
        }
    }

    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub async fn flush(&mut self) -> Result<(), StoreError> {
        if let Some(message) = self.pending.take() {
            self.store
                .append_message(&self.claim.lease, self.call, &message)
                .await?;
        }
        Ok(())
    }

    pub async fn push(&mut self, mut message: AIMessage) -> Result<(), StoreError> {
        if message.message_type != MessageType::Text
            || message.stream_id.is_none()
            || message.tool_name.is_some()
            || message.usage.is_some()
            || !message.success
            || message.tool_arguments.is_some()
            || message.tool_result.is_some()
            || message.cost != 0.0
            || message.execution_time != 0.0
        {
            self.flush().await?;
            return self
                .store
                .append_message(&self.claim.lease, self.call, &message)
                .await;
        }
        if self.current != message.stream_id {
            self.flush().await?;
            self.current = message.stream_id.clone();
            self.length = 0;
            self.prefix = Sha256::new();
        }
        let content = std::mem::take(&mut message.content);
        let mut delta = content.as_str();
        if message.stream_mode == StreamMode::Snapshot {
            // Rig closes a part with its complete text. Only turn that into
            // a delta if all earlier bytes match, including after a flush.
            if content
                .get(..self.length)
                .is_none_or(|s| Sha256::digest(s.as_bytes()) != self.prefix.clone().finalize())
            {
                self.flush().await?;
                self.length = content.len();
                self.prefix = Sha256::new_with_prefix(content.as_bytes());
                message.content = content;
                return self
                    .store
                    .append_message(&self.claim.lease, self.call, &message)
                    .await;
            }
            delta = &content[self.length..];
            message.stream_mode = StreamMode::Delta;
        }
        let mut immediate = self.length == 0;
        self.prefix.update(delta.as_bytes());
        self.length += delta.len();
        loop {
            if self.pending.is_none() {
                self.deadline = Instant::now() + DELAY;
            }
            let part = self.pending.get_or_insert_with(|| message.clone());
            let count = delta.floor_char_boundary((BYTES - part.content.len()).min(delta.len()));
            part.content.push_str(&delta[..count]);
            delta = &delta[count..];
            part.stream_complete = if delta.is_empty() {
                message.stream_complete
            } else {
                None
            };
            if immediate || !delta.is_empty() || part.stream_complete == Some(true) {
                self.flush().await?;
                immediate = false;
            }
            if delta.is_empty() {
                return Ok(());
            }
        }
    }
}
