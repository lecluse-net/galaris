//! Public text only. SQL owns the lease and the final conclusion. Each attempt
//! has one writer, a bounded shared tail and a durable, exclusive read cursor.
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, watch};
use uuid::Uuid;

use super::StoreError;
use crate::app::inference::contracts::{AIMessage, MessageType, StreamMode};

mod disk;
#[cfg(test)]
#[path = "../tests/store/stream/mod.rs"]
mod tests;

// Bound both tiny messages and long responses. A slow reader has no private
// queue: it receives the latest sequence and can catch up from disk in pages.
const SLOTS: usize = 128;
const FRAMES: usize = 256;
const PAGE: usize = 256 * 1024;
const BATCH: usize = 64 * 1024;
const LEASE_MARGIN: Duration = Duration::from_secs(25);

#[derive(Clone, Debug)]
pub(crate) struct Frame {
    pub sequence: u64,
    pub call: Uuid,
    pub message: AIMessage,
}

// The bounded tail retains exactly the public disk representation. A full
// AIMessage (including its optional tool and accounting fields) exists only
// at the consumer boundary. Boxed text has no spare allocation capacity.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    call: Uuid,
    block: Uuid,
    mode: StreamMode,
    complete: bool,
    text: Box<str>,
}

impl Line {
    fn frame(self, sequence: u64) -> Frame {
        let mut message = AIMessage::text(self.text.into_string(), self.block.to_string());
        message.stream_mode = self.mode;
        message.stream_complete = Some(self.complete);
        Frame { sequence, call: self.call, message }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    run: Uuid,
    attempt: Uuid,
}

#[derive(Default)]
struct Window {
    writing: bool,
    revoked: bool,
    sequence: Option<u64>,
    bytes: usize,
    frames: VecDeque<(u64, Line)>,
}

struct Live {
    window: Mutex<Window>,
    updates: watch::Sender<u64>,
    control: watch::Sender<()>,
}

impl Live {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            window: Mutex::default(),
            updates: watch::channel(0).0,
            control: watch::channel(()).0,
        })
    }

    fn publish(
        &self,
        frames: impl IntoIterator<Item = (u64, Line)>,
        deadline: Instant,
    ) -> Result<(), StoreError> {
        let mut state = self.window.lock().unwrap();
        if state.revoked || Instant::now() >= deadline {
            return Err(StoreError::LostLease);
        }
        for (sequence, line) in frames {
            while state.bytes + line.text.len() > PAGE || state.frames.len() >= FRAMES {
                let (_, oldest) = state.frames.pop_front().ok_or_else(StoreError::storage)?;
                state.bytes -= oldest.text.len();
            }
            state.sequence = Some(sequence);
            state.bytes += line.text.len();
            state.frames.push_back((sequence, line));
        }
        let sequence = state.sequence.ok_or_else(StoreError::storage)?;
        drop(state);
        self.updates.send_replace(sequence);
        Ok(())
    }
}

static ACTIVE: LazyLock<Mutex<HashMap<Key, Arc<Live>>>> = LazyLock::new(Mutex::default);
// Cold reconnects must not monopolize the blocking pool that flushes writers.
static COLD_READS: Semaphore = Semaphore::const_new(8);

// Pre-start subscriptions may be evicted. Active writers cannot be evicted.
fn slot(key: Key, claim: bool) -> Result<Arc<Live>, StoreError> {
    let mut slots = ACTIVE.lock().unwrap();
    if slots.len() >= SLOTS && !slots.contains_key(&key) {
        let free = slots
            .iter()
            .find(|(_, live)| !live.window.lock().unwrap().writing)
            .map(|(key, _)| *key)
            .ok_or_else(StoreError::storage)?;
        slots.remove(&free);
    }
    let live = slots.entry(key).or_insert_with(Live::new).clone();
    if claim {
        let mut window = live.window.lock().unwrap();
        if window.writing {
            return Err(StoreError::LostLease);
        }
        window.writing = true;
    }
    Ok(live)
}

fn active(key: Key) -> Option<Arc<Live>> {
    ACTIVE.lock().unwrap().get(&key).cloned()
}

/// Drafts derived from revocable context must never enter the public replay
/// cursor, including on interruption, retries or recovery.
pub(crate) fn conversation_preview(attempt: Uuid) -> Uuid {
    Uuid::new_v5(&attempt, b"conversation-preview")
}

/// Subscribe before reading the initial page. Closure or eviction requires
/// rereading the durable cursor; neither implies an execution outcome.
pub(crate) fn subscribe(run: Uuid, attempt: Uuid) -> watch::Receiver<u64> {
    slot(Key { run, attempt }, false)
        .map(|live| live.updates.subscribe())
        .unwrap_or_else(|_| watch::channel(0).1)
}

// Subscribe under the committed control lock, before reading the durable
// high-water mark. A control wakeup invalidates any simultaneous text update.
pub(crate) fn controls(run: Uuid, attempt: Uuid) -> watch::Receiver<()> {
    slot(Key { run, attempt }, false)
        .map(|live| live.control.subscribe())
        .unwrap_or_else(|_| watch::channel(()).1)
}

/// If the last page drained the local writer, do not request an empty SQL
/// page. Closing, evicting or invalidating the writer ends the fast path.
pub(crate) fn caught_up(run: Uuid, attempt: Uuid, after: i32) -> bool {
    after > 0 && active(Key { run, attempt }).is_some_and(|live| {
        let window = live.window.lock().unwrap();
        window.writing && !window.revoked && window.sequence == Some(after as u64)
    })
}

/// Subscribe before reading the page, including for the separate Responses
/// file. The durable cursor and committed control state remain authoritative.
pub(crate) async fn wait_for_change(
    data: &mut watch::Receiver<u64>,
    controls: &mut watch::Receiver<()>,
    changes: &mut super::Changes,
) {
    // A positive published cursor proves a local writer is advancing this
    // subscription. Its flush, close or fencing wakes us. Before the first
    // local frame a remote writer may only be observable on disk.
    let recovery = if *data.borrow() > 0 && crate::app::signals::online() {
        Duration::from_secs(300)
    } else {
        crate::app::signals::fallback(Duration::from_secs(1))
    };
    tokio::select! {
        _ = changes.changed() => return,
        _ = tokio::time::sleep(recovery) => return,
        result = data.changed() => if result.is_ok() {
            // Publish the first text immediately. Group subsequent flushes
            // before rechecking the durable stop boundary for another page.
            if *data.borrow() > 1 {
                tokio::select! {
                    _ = changes.changed() => {}
                    _ = controls.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                }
            }
            return;
        },
        result = controls.changed() => if result.is_ok() { return },
    }
    // A writer can close before its result commits. Avoid a tight retry if
    // all live slots are occupied and the subscription is already closed.
    tokio::select! {
        _ = changes.changed() => {}
        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
}

/// Include any parallel protocol stream as well as the public text. No
/// notification may allocate a slot or move the committed cursor.
pub(super) fn invalidate(run: Option<Uuid>) {
    for (key, live) in ACTIVE.lock().unwrap().iter() {
        if run.is_none_or(|id| id == key.run) {
            live.control.send_replace(());
        }
    }
}

pub(crate) fn fence(run: Uuid, attempt: Uuid) {
    fence_stream(run, attempt);
    fence_stream(run, conversation_preview(attempt));
}

fn fence_stream(run: Uuid, attempt: Uuid) {
    if let Some(live) = active(Key { run, attempt }) {
        let mut window = live.window.lock().unwrap();
        if window.writing {
            window.revoked = true;
        }
        drop(window);
        live.control.send_replace(());
    }
}

pub(crate) fn purge(
    dir: &super::files::RunDir,
    run: Uuid,
    attempt: Uuid,
) -> Result<(), StoreError> {
    if let Some(live) = active(Key { run, attempt }) {
        let mut window = live.window.lock().unwrap();
        window.revoked = true;
        window.frames.clear();
        window.bytes = 0;
        window.sequence = None;
    }
    disk::purge(dir, attempt)
}

#[cfg(test)]
pub(crate) fn cache_size(run: Uuid, attempt: Uuid) -> (usize, usize) {
    active(Key { run, attempt }).map_or((0, 0), |live| {
        let window = live.window.lock().unwrap();
        (window.frames.len(), window.bytes)
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| StoreError::storage())?
}

async fn cold_read<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    let permit = COLD_READS
        .acquire()
        .await
        .map_err(|_| StoreError::storage())?;
    blocking(move || {
        let _permit = permit;
        work()
    })
    .await
}

pub(crate) async fn highwater(run: Uuid, attempt: Uuid) -> Result<u64, StoreError> {
    let key = Key { run, attempt };
    if let Some(live) = active(key)
        && let Some(sequence) = live.window.lock().unwrap().sequence
    {
        return Ok(sequence);
    }
    cold_read(move || disk::highwater(key)).await
}

/// Return one contiguous page. Reads never initiate a generation or change
/// ownership, even when the file is absent, damaged or expired.
pub(crate) async fn read(run: Uuid, attempt: Uuid, after: u64) -> Result<Vec<Frame>, StoreError> {
    let key = Key { run, attempt };
    if let Some(live) = active(key) {
        let window = live.window.lock().unwrap();
        if window.sequence == Some(after) {
            return Ok(Vec::new());
        }
        if window
            .frames
            .front()
            .is_some_and(|(first, _)| first - 1 <= after)
            && window.sequence.is_some_and(|latest| after < latest)
        {
            return Ok(window
                .frames
                .iter()
                .filter(|(sequence, _)| *sequence > after)
                .map(|(sequence, line)| line.clone().frame(*sequence))
                .collect());
        }
    }
    cold_read(move || disk::read(key, after)).await
}

#[derive(Default)]
struct Block {
    prefix: Sha256,
    length: usize,
    closed: bool,
}

struct Pending {
    block: Uuid,
    mode: StreamMode,
    complete: bool,
    text: String,
}

pub(crate) struct Writer {
    key: Key,
    call: Uuid,
    live: Arc<Live>,
    deadline: Instant,
    sequence: u64,
    blocks: HashMap<Uuid, Block>,
    pending: Option<Pending>,
}

impl Drop for Writer {
    fn drop(&mut self) {
        // A cancelled spawn_blocking task may still hold the old Arc.
        self.live.window.lock().unwrap().revoked = true;
        ACTIVE.lock().unwrap().remove(&self.key);
    }
}

impl Writer {
    pub(crate) async fn open(run: Uuid, attempt: Uuid, call: Uuid) -> Result<Self, StoreError> {
        if run.is_nil() || attempt.is_nil() || call.is_nil() {
            return Err(StoreError::InvalidRequest("Missing stream identity."));
        }
        let key = Key { run, attempt };
        let mut writer = Self {
            key,
            call,
            live: slot(key, true)?,
            deadline: Instant::now() + LEASE_MARGIN,
            sequence: 0,
            blocks: HashMap::new(),
            pending: None,
        };
        writer.sequence = blocking(move || disk::resume(key, call)).await?;
        writer.live.window.lock().unwrap().sequence = Some(writer.sequence);
        if writer.sequence != 0 {
            writer.live.updates.send_replace(writer.sequence);
        }
        Ok(writer)
    }

    /// Renew only after the owner has revalidated its lease. Do not revive a
    /// local writer after the bounded authority window has elapsed.
    pub(crate) fn set_deadline(&mut self, deadline: Instant) {
        let now = Instant::now();
        if now < self.deadline {
            self.deadline = deadline.min(now + LEASE_MARGIN);
        }
    }

    pub(crate) fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub(crate) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    fn check(&self) -> Result<(), StoreError> {
        if Instant::now() >= self.deadline || self.live.window.lock().unwrap().revoked {
            return Err(StoreError::LostLease);
        }
        Ok(())
    }

    /// The worker also flushes on its independent latency timer and before
    /// settlement. Do not put SQL checks or notifications on this path.
    pub(crate) async fn flush(&mut self) -> Result<(), StoreError> {
        let Some(part) = self.pending.take() else {
            return Ok(());
        };
        self.check()?;
        let (key, live, deadline) = (self.key, self.live.clone(), self.deadline);
        let line = Line {
            call: self.call,
            block: part.block,
            mode: part.mode,
            complete: part.complete,
            text: part.text.into_boxed_str(),
        };
        let frame = (self.sequence + 1, line);
        blocking(move || disk::append(key, [frame], &live, deadline)).await?;
        self.sequence += 1;
        Ok(())
    }

    /// Dedicated preview writers preserve already public event boundaries.
    /// Commit many small text deltas with one data and one index sync.
    pub(crate) async fn append_deltas(&mut self, parts: &[&str]) -> Result<(), StoreError> {
        self.check()?;
        if self.pending.is_some()
            || !self.blocks.is_empty()
            || parts.is_empty()
            || parts.len() > FRAMES
            || parts
                .iter()
                .any(|text| text.is_empty() || text.len() > BATCH)
            || parts.iter().map(|text| text.len()).sum::<usize>() > PAGE
        {
            return Err(StoreError::InvalidRequest("Invalid public text batch"));
        }
        let block = Uuid::new_v5(&self.call, b"public-preview");
        let frames: Vec<_> = parts
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let line = Line {
                    call: self.call,
                    block,
                    mode: StreamMode::Delta,
                    complete: false,
                    text: (*text).into(),
                };
                (self.sequence + index as u64 + 1, line)
            })
            .collect();
        let (key, live, deadline) = (self.key, self.live.clone(), self.deadline);
        blocking(move || disk::append(key, frames, &live, deadline)).await?;
        self.sequence += parts.len() as u64;
        Ok(())
    }

    pub(crate) async fn push(&mut self, message: &AIMessage) -> Result<(), StoreError> {
        self.check()?;
        if message.message_type != MessageType::Text
            || !message.success
            || message.tool_name.is_some()
            || message.tool_arguments.is_some()
            || message.tool_result.is_some()
            || message.tool_call_external_id.is_some()
        {
            return Ok(());
        }
        // Do not expose a provider-controlled ID, raw tool frames or usage.
        let id = Uuid::new_v5(
            &self.call,
            message.stream_id.as_deref().unwrap_or("").as_bytes(),
        );
        if self
            .pending
            .as_ref()
            .is_some_and(|part| part.block != id)
        {
            self.flush().await?;
        }
        let block = self.blocks.entry(id).or_default();
        if block.closed {
            return Err(StoreError::InvalidRequest("Text block already closed."));
        }
        let mut text = message.content.as_str();
        let mut mode = StreamMode::Delta;
        if message.stream_mode == StreamMode::Snapshot {
            if text.get(..block.length).is_some_and(|prefix| {
                Sha256::digest(prefix.as_bytes()) == block.prefix.clone().finalize()
            }) {
                text = &text[block.length..];
            } else {
                // A genuine replacement supersedes even unflushed text.
                self.pending = None;
                *block = Block::default();
                mode = StreamMode::Snapshot;
            }
        }
        block.prefix.update(text.as_bytes());
        block.length += text.len();
        block.closed = message.stream_complete == Some(true);
        if mode == StreamMode::Delta && text.is_empty() && !block.closed {
            return Ok(());
        }
        loop {
            let part = self.pending.get_or_insert_with(|| Pending {
                block: id,
                text: String::new(),
                mode,
                complete: false,
            });
            let count = text.floor_char_boundary((BATCH - part.text.len()).min(text.len()));
            part.text.push_str(&text[..count]);
            text = &text[count..];
            let complete = text.is_empty() && message.stream_complete == Some(true);
            part.complete = complete;
            if self.sequence == 0 || !text.is_empty() || part.text.len() == BATCH || complete {
                self.flush().await?;
            }
            if text.is_empty() {
                return Ok(());
            }
            mode = StreamMode::Delta;
        }
    }
}
