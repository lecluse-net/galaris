//! Committed invalidations and in-memory deadlines. Each consumer has its own
//! cursor. A burst needs one scan, including when it arrives during a scan.
use crate::core::websocket::Wakeup;
use std::{sync::{OnceLock, atomic::{AtomicBool, Ordering}}, time::Duration};
use tokio::{sync::watch, time::Instant};

static ONLINE: AtomicBool = AtomicBool::new(false);

pub(crate) fn fallback(offline: Duration) -> Duration {
    if ONLINE.load(Ordering::Acquire) { Duration::from_secs(30) } else { offline }
}

pub(crate) struct Signal(OnceLock<watch::Sender<()>>);

impl Signal {
    const fn new() -> Self {
        Self(OnceLock::new())
    }

    pub(crate) fn wake(&self) {
        if let Some(sender) = self.0.get() {
            sender.send_replace(());
        }
    }

    pub(crate) fn clock(&self, offline: Duration) -> Clock {
        Clock {
            changes: self.0.get_or_init(|| watch::channel(()).0).subscribe(),
            due: Instant::now(),
            offline,
            earliest: Instant::now(),
        }
    }
}

pub(crate) struct Clock {
    changes: watch::Receiver<()>,
    due: Instant,
    offline: Duration,
    earliest: Instant,
}

impl Clock {
    pub(crate) fn after(&mut self, delay: Duration) {
        self.due = self.due.min(Instant::now() + delay);
    }

    pub(crate) fn deadline(&mut self, next: Result<Option<chrono::DateTime<chrono::Utc>>, sqlx::Error>) {
        match next {
            Ok(Some(at)) => self.after((at - chrono::Utc::now()).to_std()
                .unwrap_or_default().max(self.offline)),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "Could not load queue deadline");
                self.retry();
            }
        }
    }

    // Retain the short cadence while a queue may have more work, including
    // locked rows and partial pages. Reconcile quiet queues with older writers.
    pub(crate) fn scanned(&mut self, busy: bool) {
        if busy {
            self.retry();
        } else {
            self.after(fallback(self.offline));
        }
    }

    pub(crate) fn idle(&mut self, poll: Duration) {
        self.offline = poll;
        self.after(fallback(poll).max(poll));
    }

    pub(crate) fn retry(&mut self) {
        self.after(self.offline);
    }

    pub(crate) async fn tick(&mut self) {
        // Persist the fallback deadline across select! cancellation. A
        // competing heartbeat must not postpone offline recovery forever.
        if !ONLINE.load(Ordering::Acquire) {
            self.retry();
        }
        tokio::time::sleep_until(self.earliest).await;
        tokio::select! {
            _ = self.changes.changed() => {}
            _ = tokio::time::sleep_until(self.due) => {}
        }
        self.changes.borrow_and_update();
        self.earliest = Instant::now() + Duration::from_millis(100);
        // Safety net for historical writers that do not emit invalidations.
        self.due = Instant::now() + Duration::from_secs(300);
    }
}

pub(crate) static PDF_CANCEL: Signal = Signal::new();
pub(crate) static ANALYSIS: Signal = Signal::new();
pub(crate) static TOPICS: Signal = Signal::new();
pub(crate) static CONVERSATION: Signal = Signal::new();
pub(crate) static CHAT_WORK: Signal = Signal::new();
pub(crate) static MEMORY_SOURCE: Signal = Signal::new();
pub(crate) static MEMORY_INDEX: Signal = Signal::new();
pub(crate) static MEMORY_CAPTURE: Signal = Signal::new();
pub(crate) static LISTENERS: Signal = Signal::new();
pub(crate) static DIAL: Signal = Signal::new();
pub(crate) static VOICE_DELETE: Signal = Signal::new();
pub(crate) static CONTACT: Signal = Signal::new();
pub(crate) static FILE_REPAIR: Signal = Signal::new();
pub(crate) static FILE_CHECK: Signal = Signal::new();
pub(crate) static REVISIONS: Signal = Signal::new();
pub(crate) static CLEANUP: Signal = Signal::new();
pub(crate) static PUSH: Signal = Signal::new();
pub(crate) static MONITOR: Signal = Signal::new();
pub(crate) static PROCESS: Signal = Signal::new();
pub(crate) static START: Signal = Signal::new();
pub(crate) static DELIVERY: Signal = Signal::new();
pub(crate) static HUMAN: Signal = Signal::new();
pub(crate) static WORK: Signal = Signal::new();
pub(crate) static SUBMISSION: Signal = Signal::new();
pub(crate) static GOAL: Signal = Signal::new();
pub(crate) static INFERENCE: Signal = Signal::new();
pub(crate) static DEEP: Signal = Signal::new();
pub(crate) static CHAT: Signal = Signal::new();
pub(crate) static PROCESS_RESULT: Signal = Signal::new();
pub(crate) static WORK_RESULT: Signal = Signal::new();
pub(crate) static APPROVAL: Signal = Signal::new();

pub(crate) fn wakeup() -> Wakeup {
    Wakeup::Observer(observe, |online| {
        ONLINE.store(online, Ordering::Release);
        if !online {
            observe(None);
        }
    })
}

fn observe(event: Option<(&str, &serde_json::Value)>) {
    let targets: &[&Signal] = match event {
        None => &[&PDF_CANCEL, &ANALYSIS, &TOPICS, &CONVERSATION, &CHAT_WORK, &MEMORY_SOURCE, &MEMORY_INDEX,
                  &MEMORY_CAPTURE, &PUSH, &MONITOR, &PROCESS, &START, &DELIVERY, &HUMAN, &WORK, &SUBMISSION, &GOAL,
                  &INFERENCE, &DEEP, &CHAT, &PROCESS_RESULT, &WORK_RESULT, &APPROVAL,
                  &LISTENERS, &DIAL, &VOICE_DELETE, &CONTACT, &FILE_REPAIR, &FILE_CHECK, &REVISIONS, &CLEANUP],
        Some(("listeners.wake", _)) => &[&LISTENERS],
        Some(("settings.wake", _)) => &[&LISTENERS, &CONTACT, &MEMORY_SOURCE, &MEMORY_INDEX, &MEMORY_CAPTURE],
        Some(("analysis.cancel", _)) => &[&PDF_CANCEL, &ANALYSIS],
        Some(("analysis.wake", _)) => &[&ANALYSIS],
        Some(("topic.wake", _)) => &[&TOPICS],
        Some(("conversation.wake", _)) => &[&CONVERSATION],
        Some(("chat_work.wake", _)) => &[&CHAT_WORK],
        Some(("memory.source", _)) => &[&MEMORY_SOURCE],
        Some(("memory.index", _)) => &[&MEMORY_INDEX],
        Some(("voice.dial", _)) => &[&DIAL],
        Some(("voice.cleanup", _)) => &[&VOICE_DELETE],
        Some(("contact.wake", _)) => &[&CONTACT],
        Some(("file.repair", _)) => &[&FILE_REPAIR],
        Some(("document.cleanup", _)) => &[&CLEANUP],
        Some(("task.create" | "work.create" | "task.restore", _)) => &[&SUBMISSION, &WORK],
        Some(("task.update" | "work.update" | "task.delete", _)) =>
            &[&WORK, &WORK_RESULT, &PROCESS, &GOAL],
        Some(("work.wake", _)) => &[&WORK],
        Some(("push.wake", _)) => &[&PUSH],
        Some(("process.wake", _)) => &[&PROCESS],
        Some(("process_run.create", _)) => &[&PROCESS, &START, &DELIVERY, &HUMAN, &MONITOR],
        Some(("process_run.update", data)) if matches!(data["status"].as_str(),
            Some("success" | "error" | "cancelled")) =>
            &[&PROCESS_RESULT, &GOAL, &WORK, &HUMAN, &DELIVERY, &MONITOR],
        Some(("process_run.update", data)) if data["status"] == "queued" => &[&PROCESS, &START],
        Some(("process_run.update", _)) => &[&PROCESS, &HUMAN, &DELIVERY, &MONITOR],
        Some(("goal.wake" | "goal.create" | "goal.update" | "goal.resume" | "goal_settings.update", _)) => &[&GOAL],
        Some(("chat.activity" | "chat.create" | "chat.update" | "chat.wake", _)) => &[&CHAT],
        Some(("deep.wake", _)) => &[&DEEP],
        Some(("approval.request", _)) => &[&APPROVAL],
        Some(("approval.wake", _)) => &[&APPROVAL, &WORK, &CHAT, &DEEP],
        _ => return,
    };
    for signal in targets {
        signal.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::realtime::POLICIES, core::{http::AppState, websocket}};
    use tokio::time::timeout;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_queue_commits_wake_all_consumers_and_rollback_stays_idle()
        -> Result<(), Box<dyn std::error::Error>> {
        let pool = sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
        assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool).await?, "rust_test");
        let shutdown = CancellationToken::new();
        let ready = std::sync::Arc::new(tokio::sync::Notify::new());
        let (_router, _io) = websocket::attach_with_wakeups(
            axum::Router::new(),
            AppState { pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: shutdown.clone() },
            "https://example.invalid", &POLICIES,
            vec![wakeup(), Wakeup::Notice("test.ready", ready.clone())],
        );
        timeout(Duration::from_secs(5), ready.notified()).await?;
        let mut first = SUBMISSION.clock(Duration::from_millis(100));
        let mut second = SUBMISSION.clock(Duration::from_millis(100));
        let mut unrelated = HUMAN.clock(Duration::from_millis(100));
        tokio::join!(first.tick(), second.tick(), unrelated.tick());
        let event = serde_json::json!({"id":uuid::Uuid::new_v4()});
        let mut tx = pool.begin().await?;
        websocket::notify(&mut tx, "task.create", None, event.clone()).await?;
        tx.rollback().await?;
        assert!(timeout(Duration::from_millis(350), first.tick()).await.is_err());
        let mut tx = pool.begin().await?;
        websocket::notify(&mut tx, "task.create", None, event).await?;
        tx.commit().await?;
        timeout(Duration::from_secs(2), async { tokio::join!(first.tick(), second.tick()); }).await?;
        assert!(timeout(Duration::from_millis(250), unrelated.tick()).await.is_err());
        unrelated.after(Duration::from_millis(50));
        timeout(Duration::from_millis(500), unrelated.tick()).await?;
        // A configuration commit reaches both elected supervisors. It must
        // not dispatch calls or process pending contact data on its own.
        use crate::core::events::{Fact, with_test_publisher};
        let engine = crate::app::dream::events::Engine::default();
        engine.refresh(&pool).await?;
        let mut incoming = LISTENERS.clock(Duration::from_millis(100));
        let mut contacts = CONTACT.clock(Duration::from_millis(100));
        let mut outgoing = DIAL.clock(Duration::from_millis(100));
        tokio::join!(incoming.tick(), contacts.tick(), outgoing.tick());
        with_test_publisher(engine.clone(), Fact::ConnectionAutoAnswerChanged.commit(pool.begin().await?)).await?;
        timeout(Duration::from_secs(2), incoming.tick()).await?;
        assert!(timeout(Duration::from_millis(250), contacts.tick()).await.is_err());
        with_test_publisher(engine, Fact::SettingsUpdated.commit(pool.begin().await?)).await?;
        timeout(Duration::from_secs(2), async { tokio::join!(incoming.tick(), contacts.tick()); }).await?;
        assert!(timeout(Duration::from_millis(250), outgoing.tick()).await.is_err());
        let mut source = MEMORY_SOURCE.clock(Duration::from_secs(5));
        let mut index = MEMORY_INDEX.clock(Duration::from_secs(5));
        tokio::join!(source.tick(), index.tick());
        let id = uuid::Uuid::new_v4();
        let mut tx = pool.begin().await?;
        crate::app::memory::stage_goal_projections(&mut tx, &[id]).await?;
        tx.commit().await?;
        timeout(Duration::from_secs(2), source.tick()).await?;
        assert!(timeout(Duration::from_millis(250), index.tick()).await.is_err());
        let mut tx = pool.begin().await?;
        crate::app::memory::stage_index(&mut tx, id, "synthetic").await?;
        tx.commit().await?;
        timeout(Duration::from_secs(2), index.tick()).await?;
        shutdown.cancel();
        ONLINE.store(false, Ordering::Release);
        Ok(())
    }
}
