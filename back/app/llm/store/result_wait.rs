//! Waiting for a standalone reply never requires replaying the text journal.
use super::{InferenceState, InferenceStore, StoreError, Uuid, Value, hydrate_result};
use crate::core::websocket::Wakeup;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::sync::watch;

// The registry retains one unit signal per active operation, never per
// subscriber. Overflow readers share a coalescing recheck signal instead of
// evicting an active waiter or retaining additional IDs.
const MAX_WAITING: usize = 4096;
static WAITING: LazyLock<Mutex<HashMap<Uuid, watch::Sender<()>>>> = LazyLock::new(Mutex::default);
static OVERFLOW: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::channel(()).0);

pub(crate) fn result_wakeup() -> Wakeup {
    Wakeup::Channel(super::CHANGES_CHANNEL, Arc::new(|payload| {
        crate::app::signals::INFERENCE.wake();
        let run = match payload {
            Some("lease") => return,
            Some(payload) => match Uuid::parse_str(payload) {
                Ok(id) => Some(id),
                Err(_) => return,
            },
            None => None,
        };
        super::stream::invalidate(run);
        let waiting = WAITING.lock().unwrap();
        if let Some(id) = run {
            if let Some(signal) = waiting.get(&id) {
                signal.send_replace(());
            }
        } else {
            // A commit may have been missed while the listener was reconnecting.
            for signal in waiting.values() {
                signal.send_replace(());
            }
        }
        if OVERFLOW.receiver_count() > 0 {
            OVERFLOW.send_replace(());
        }
    }))
}

/// Subscribe before taking a snapshot. Every waiter has an independent cursor.
pub(crate) struct Changes {
    id: Uuid,
    receiver: Option<watch::Receiver<()>>,
}

impl Changes {
    pub(crate) fn new(id: Uuid) -> Self {
        let mut waiting = WAITING.lock().unwrap();
        let changes = if waiting.len() >= MAX_WAITING && !waiting.contains_key(&id) {
            OVERFLOW.subscribe()
        } else {
            waiting.entry(id).or_insert_with(|| watch::channel(()).0).subscribe()
        };
        Self { id, receiver: Some(changes) }
    }

    pub(crate) async fn changed(&mut self) {
        let _ = self.receiver.as_mut().unwrap().changed().await;
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        let mut waiting = WAITING.lock().unwrap();
        self.receiver.take();
        if waiting.get(&self.id).is_some_and(|s| s.receiver_count() == 0) {
            waiting.remove(&self.id);
        }
    }
}

#[test]
fn committed_notices_wake_only_the_selected_run_and_release_the_last_waiter() {
    let run = Uuid::new_v4();
    let first = Changes::new(run);
    let mut second = Changes::new(run);
    let unrelated = Changes::new(Uuid::new_v4());
    let Wakeup::Channel(_, notify) = result_wakeup() else { unreachable!() };
    notify(Some("lease"));
    assert!(!first.receiver.as_ref().unwrap().has_changed().unwrap());
    notify(Some(&run.to_string()));
    notify(Some(&run.to_string()));
    assert!(first.receiver.as_ref().unwrap().has_changed().unwrap());
    assert!(second.receiver.as_ref().unwrap().has_changed().unwrap());
    assert!(!unrelated.receiver.as_ref().unwrap().has_changed().unwrap());
    drop(first);
    assert!(WAITING.lock().unwrap().contains_key(&run));
    // A burst needs one recheck. Losing the listener invalidates all
    // cursors even when the last run-specific notice was already consumed.
    second.receiver.as_mut().unwrap().borrow_and_update();
    assert!(!second.receiver.as_ref().unwrap().has_changed().unwrap());
    notify(None);
    assert!(second.receiver.as_ref().unwrap().has_changed().unwrap());
    assert!(unrelated.receiver.as_ref().unwrap().has_changed().unwrap());
    drop(second);
    assert!(!WAITING.lock().unwrap().contains_key(&run));
}

impl InferenceStore {
    pub(in crate::app::llm) async fn first_attempt_id(&self, id: Uuid) -> Result<Uuid, StoreError> {
        sqlx::query_scalar("SELECT id FROM llm_inference_attempts WHERE inference_id=$1 AND number=1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(StoreError::NotFound)
    }

    /// Each caller just submitted a fresh operation. A later resume must never
    /// substitute another attempt's output for this request's original reply.
    pub(in crate::app::llm) async fn wait_for_reply(
        &self,
        id: Uuid,
    ) -> Result<(InferenceState, Option<Value>), StoreError> {
        let mut changes = Changes::new(id);
        loop {
            let (attempt, status, result) = sqlx::query_as::<_, (Uuid, InferenceState, Option<Value>)>(
                "SELECT id, status::text, result FROM llm_inference_attempts
                 WHERE inference_id=$1 AND number=1",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(StoreError::NotFound)?;
            if status.is_terminal() {
                let result = match result {
                    Some(value) => Some(hydrate_result(id, attempt, value).await?),
                    None => None,
                };
                return Ok((status, result));
            }
            // Only committed data can finish the wait. Coalesce concurrent
            // changes and recheck even if the notification was lost.
            let recovery = if crate::app::signals::online() { 300 } else { 2 };
            let _ = tokio::time::timeout(Duration::from_secs(recovery), changes.changed()).await;
        }
    }
}
