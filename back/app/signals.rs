//! Committed invalidations and in-memory deadlines. Each consumer has its own
//! cursor. A burst needs one scan, including when it arrives during a scan.
mod changes;
pub(crate) use changes::Changes;

use crate::core::websocket::Wakeup;
use std::{sync::{OnceLock, atomic::{AtomicBool, Ordering}}, time::Duration};
use tokio::{sync::watch, time::Instant};

static ONLINE: AtomicBool = AtomicBool::new(false);

pub(crate) fn online() -> bool {
    ONLINE.load(Ordering::Acquire)
}

pub(crate) fn fallback(offline: Duration) -> Duration {
    if online() { Duration::from_secs(30) } else { offline }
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
    // A busy batch already covers all arrivals at its next scheduled check.
    pub(crate) fn fixed_tick(&mut self, at: Instant) {
        self.earliest = at;
        self.due = at;
    }

    // Preserve a pending notice while a consumer is rate-limited.
    pub(crate) fn not_before(&mut self, at: Instant) {
        self.earliest = self.earliest.max(at);
    }

    // A scheduled job with a known next occurrence has no legacy queue
    // to rediscover. Changes and loss of the listener still interrupt it.
    pub(crate) fn at(&mut self, at: Instant) {
        self.due = at;
    }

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
        if !online() {
            self.retry();
        }
        if self.earliest > Instant::now() {
            tokio::time::sleep_until(self.earliest).await;
        }
        tokio::select! {
            _ = self.changes.changed() => {}
            _ = tokio::time::sleep_until(self.due) => {}
        }
        self.changes.borrow_and_update();
        // Safety net for historical writers that do not emit invalidations.
        self.due = Instant::now() + Duration::from_secs(300);
    }
}

// Declare each consumer once so listener recovery always wakes every clock.
macro_rules! signals {
    ($($name:ident),+ $(,)?) => {
        $(pub(crate) static $name: Signal = Signal::new();)+
        static ALL: &[&Signal] = &[$(&$name),+];
    };
}

signals! {
    PDF_CANCEL, ANALYSIS, TOPICS, CONVERSATION, CHAT_WORK, MEMORY_SOURCE, MEMORY_INDEX,
    MEMORY_CAPTURE, MEMORY_CLEANUP, CALENDAR, CALENDAR_SYNC, EDITOR, LISTENERS, DIAL,
    VOICE_DELETE, CONTACT,
    FILE_REPAIR, FILE_CHECK, REVISIONS, CLEANUP, PUSH, MONITOR, PROCESS, PROCESS_REST, START,
    DELIVERY, HUMAN, WORK, SUBMISSION, GOAL, GOAL_REFERRER, INFERENCE, DEEP, CHAT, PROCESS_RESULT,
    WORK_RESULT, MULTIMEDIA, PRICING, DREAM, DREAM_COUNTS_REQUESTED, DREAM_COUNTS_READY, DESKTOP_SCREEN,
    DESKTOP_MCP, BROWSER, APPROVAL, MAIL_SCHEDULE,
}

pub(crate) fn wakeup() -> Wakeup {
    Wakeup::Observer(|_, event| observe(event), |_, online| {
        ONLINE.store(online, Ordering::Release);
        if !online {
            observe(None);
        }
    })
}

fn observe(event: Option<(&str, &serde_json::Value)>) {
    // A single commit may change several domains. A connection wakeup
    // must not mask a newly available embedding model in the same notice.
    if let Some((kind @ ("reference.invalidate" | "listeners.wake" | "settings.wake"), data)) = event {
        let names = data.as_array();
        let includes = |tables: &[&str]| names.is_some_and(|names| names.iter()
            .filter_map(|name| name.as_str()).any(|name| tables.contains(&name)));
        let settings = kind == "settings.wake"
            || (kind == "reference.invalidate" && names.is_none_or(Vec::is_empty));
        if settings || kind == "listeners.wake"
            || includes(&["connections", "connection_params", "services", "agents"])
        {
            for signal in [&LISTENERS, &CALENDAR, &CALENDAR_SYNC, &BROWSER] {
                signal.wake();
            }
        }
        if settings || includes(&["params", "llm_profiles", "llms", "llm_providers"]) {
            MEMORY_INDEX.wake();
        }
        if settings || includes(&["llms", "llm_providers"]) {
            PRICING.wake();
        }
        if settings {
            for signal in [&DREAM, &CONTACT, &START, &MONITOR, &MEMORY_SOURCE, &MEMORY_CAPTURE] {
                signal.wake();
            }
        }
        return;
    }
    let targets: &[&Signal] = match event {
        None => ALL,
        Some(("mail_schedule.wake", _)) => &[&MAIL_SCHEDULE],
        Some(("multimedia.wake", _)) => &[&MULTIMEDIA],
        Some(("dream.counts_requested", _)) => &[&DREAM_COUNTS_REQUESTED],
        Some(("dream.counts_ready", _)) => &[&DREAM_COUNTS_READY],
        Some(("document.create" | "document.update" | "document.delete" | "document.invalidate"
            | "process_run.delete" | "voice_conversation.update" | "dream.wake", _)) => &[&DREAM],
        Some(("desktop_screen.wake", _)) => &[&DESKTOP_SCREEN, &DESKTOP_MCP],
        Some(("desktop_mcp.wake", _)) => &[&DESKTOP_MCP],
        Some(("editor.wake", _)) => &[&EDITOR],
        Some(("calendar.wake", _)) => &[&CALENDAR],
        Some(("calendar.sync_wake", _)) => &[&CALENDAR_SYNC],
        Some(("analysis.cancel", _)) => &[&PDF_CANCEL, &ANALYSIS],
        Some(("analysis.wake", _)) => &[&ANALYSIS],
        Some(("topic.wake", _)) => &[&TOPICS],
        Some(("conversation.wake", _)) => &[&CONVERSATION],
        Some(("chat_work.wake", _)) => &[&CHAT_WORK],
        Some(("memory.source", _)) => &[&MEMORY_SOURCE],
        Some(("memory.index", _)) => &[&MEMORY_INDEX],
        Some(("memory.cleanup", _)) => &[&MEMORY_CLEANUP],
        Some(("voice.dial", _)) => &[&DIAL],
        Some(("voice.cleanup", _)) => &[&VOICE_DELETE],
        Some(("contact.wake", _)) => &[&CONTACT],
        Some(("file.repair", _)) => &[&FILE_REPAIR],
        Some(("document.cleanup", _)) => &[&CLEANUP],
        Some(("task.create" | "work.create" | "task.restore", _)) => &[&SUBMISSION, &WORK],
        // A released historical DISPATCH has no native lease to signal yet.
        Some(("submission.wake" | "task.wake", _)) => &[&SUBMISSION],
        Some(("task.update" | "work.update" | "task.delete" | "work.delete", _)) =>
            &[&WORK, &WORK_RESULT, &PROCESS, &GOAL],
        Some(("work.wake", _)) => &[&WORK],
        Some(("push.wake", _)) => &[&PUSH],
        Some(("process.wake", _)) => &[&PROCESS],
        Some(("process.rest", _)) => &[&PROCESS_REST],
        Some(("process_run.create", _)) => &[&PROCESS, &START, &DELIVERY, &HUMAN, &MONITOR],
        Some(("process_run.update", data)) if matches!(data["status"].as_str(),
            Some("success" | "error" | "cancelled")) =>
            &[&PROCESS_RESULT, &GOAL, &WORK, &HUMAN, &DELIVERY, &MONITOR, &DREAM],
        Some(("process_run.update", data)) if data["status"] == "queued" => &[&PROCESS, &START],
        Some(("process_run.update", _)) => &[&PROCESS, &HUMAN, &DELIVERY, &MONITOR],
        Some(("goal.wake" | "goal.create" | "goal.update" | "goal.resume", _)) => &[&GOAL],
        Some(("goal.referrer" | "goal_settings.update", _)) => &[&GOAL, &GOAL_REFERRER],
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

/// Isolated PostgreSQL scenarios run their HTTP handlers on other tasks.
/// Start the production LISTEN loop before exercising a Work journey. A
/// socket client is unnecessary. The AppState shutdown token owns the loop.
#[cfg(test)]
pub(crate) async fn test_work_listener(state: crate::core::http::AppState) {
    use crate::{
        app::{llm, realtime::POLICIES, work},
        core::websocket,
    };
    let ready = std::sync::Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        state,
        "https://example.invalid",
        &POLICIES,
        vec![
            llm::worker::capacity_wakeup(),
            llm::store::result_wakeup(),
            work::control_wakeup(),
            wakeup(),
            Wakeup::Notice("test.ready", ready.clone()),
        ],
    );
    tokio::time::timeout(Duration::from_secs(5), ready.notified())
        .await
        .expect("PostgreSQL listener did not start");
    assert!(online());
}

/// Install the same committed-fact publisher as main before warming a store.
#[cfg(test)]
pub(crate) async fn test_catalogues(pool: &sqlx::PgPool) {
    // The test does not run the instance lease renewal worker.
    let engine = crate::app::dream::events::Engine::default();
    engine.refresh(pool).await.unwrap();
    crate::core::events::install(engine).unwrap();
    let Wakeup::Observer(_, connected) = crate::core::store::wakeup() else {
        unreachable!()
    };
    connected(pool, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::realtime::POLICIES, core::{http::AppState, websocket}};
    use tokio::time::timeout;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn clock_coalesces_bursts_without_delaying_the_next_notice() {
        let signal = Signal::new();
        let mut clock = signal.clock(Duration::from_secs(30));
        for _ in 0..2 {
            signal.wake();
            signal.wake();
            tokio::select! {
                biased;
                _ = clock.tick() => {}
                _ = std::future::ready(()) => panic!("a pending notice must wake the consumer"),
            }
            assert!(!clock.changes.has_changed().unwrap());
        }
        clock.not_before(Instant::now() + Duration::from_secs(30));
        signal.wake();
        tokio::select! {
            biased;
            _ = clock.tick() => panic!("honor the consumer's explicit deadline"),
            _ = std::future::ready(()) => {}
        }
        assert!(clock.changes.has_changed().unwrap());
    }

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_catalogues_observe_local_facts_and_transactional_peer_changes()
        -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::core::{events::{Fact, with_test_publisher}, store::{self, Store}};
        use std::sync::Arc;
        static NAMES: Store<i32, String> = Store::new(&["roles"], 2, 128, |_, name| {
            size_of::<i32>() + size_of::<String>() + name.capacity()
        });
        let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?;
        let client = format!("catalogue-test-{}", uuid::Uuid::new_v4());
        let pool = sqlx::PgPool::connect_with(
            url.parse::<sqlx::postgres::PgConnectOptions>()?.application_name(&client),
        ).await?;
        let peer = sqlx::PgPool::connect(&url).await?;
        assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool).await?, "rust_test");
        let engine = crate::app::dream::events::Engine::default();
        engine.refresh(&pool).await?;
        let id: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES('role-first') RETURNING id")
            .fetch_one(&pool).await?;
        let read = || NAMES.get_or_try_init(&pool, id, || {
            sqlx::query_scalar("SELECT code FROM roles WHERE id=$1").bind(id).fetch_one(&pool)
        });

        // Exercise the post-commit hook without relying on listener timing.
        let Wakeup::Observer(_, connected) = store::wakeup() else { unreachable!() };
        connected(&pool, true);
        let first = read().await?;
        assert!(Arc::ptr_eq(&first, &read().await?));
        with_test_publisher(engine.clone(), Fact::RoleAssigned.commit(pool.begin().await?)).await?;
        assert!(Arc::ptr_eq(&first, &read().await?));
        let mut tx = pool.begin().await?;
        sqlx::query("UPDATE roles SET code='role-local' WHERE id=$1")
            .bind(id).execute(&mut *tx).await?;
        assert!(Arc::ptr_eq(&first, &read().await?));
        with_test_publisher(engine, Fact::RoleUpdated.commit(tx)).await?;
        assert_eq!(*read().await?, "role-local");
        connected(&pool, false);

        let shutdown = CancellationToken::new();
        let marker = Arc::new(tokio::sync::Notify::new());
        let (_router, _io) = websocket::attach_with_wakeups(
            axum::Router::new(),
            AppState { pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: shutdown.clone() },
            "https://example.invalid", &POLICIES,
            vec![store::wakeup(), Wakeup::Notice("test.marker", marker.clone())],
        );
        timeout(Duration::from_secs(5), marker.notified()).await?;
        let local = read().await?;
        let mut tx = peer.begin().await?;
        store::stage(&mut tx, &["roles"]).await?;
        tx.rollback().await?;
        let mut tx = peer.begin().await?;
        store::stage(&mut tx, &["services"]).await?;
        websocket::notify(&mut tx, "test.marker", None, serde_json::Value::Null).await?;
        tx.commit().await?;
        timeout(Duration::from_secs(5), marker.notified()).await?;
        assert!(Arc::ptr_eq(&local, &read().await?));

        let mut tx = peer.begin().await?;
        sqlx::query("UPDATE roles SET code='role-peer' WHERE id=$1")
            .bind(id).execute(&mut *tx).await?;
        store::stage(&mut tx, &["roles"]).await?;
        websocket::notify(&mut tx, "test.marker", None, serde_json::Value::Null).await?;
        tx.commit().await?;
        timeout(Duration::from_secs(5), marker.notified()).await?;
        assert_eq!(*read().await?, "role-peer");

        // Simulate a missed invalidation, then interrupt only this test's LISTEN.
        // The next subscription must discard the warmed value and resume caching.
        sqlx::query("UPDATE roles SET code='role-missed' WHERE id=$1")
            .bind(id).execute(&peer).await?;
        assert_eq!(*read().await?, "role-peer");
        let listener: i32 = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity WHERE datname=current_database()
             AND application_name=$1 AND query LIKE 'LISTEN %galaris_realtime%'",
        ).bind(&client).fetch_one(&peer).await?;
        assert!(sqlx::query_scalar::<_, bool>("SELECT pg_terminate_backend($1)")
            .bind(listener).fetch_one(&peer).await?);
        timeout(Duration::from_secs(8), marker.notified()).await?;
        let recovered = read().await?;
        assert_eq!(*recovered, "role-missed");
        assert!(Arc::ptr_eq(&recovered, &read().await?));

        let mut tx = peer.begin().await?;
        sqlx::query("UPDATE roles SET code='role-recovered' WHERE id=$1")
            .bind(id).execute(&mut *tx).await?;
        store::stage(&mut tx, &["roles"]).await?;
        websocket::notify(&mut tx, "test.marker", None, serde_json::Value::Null).await?;
        tx.commit().await?;
        timeout(Duration::from_secs(5), marker.notified()).await?;
        assert_eq!(*read().await?, "role-recovered");
        shutdown.cancel();
        Ok(())
    }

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
        for notice in ["task.create", "task.wake"] {
            let mut tx = pool.begin().await?;
            websocket::notify(&mut tx, notice, None, event.clone()).await?;
            tx.commit().await?;
            timeout(Duration::from_secs(2), async { tokio::join!(first.tick(), second.tick()); }).await?;
        }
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
        let mut tx = pool.begin().await?;
        crate::core::store::stage(&mut tx, &["agents", "llm_profiles"]).await?;
        tx.commit().await?;
        timeout(Duration::from_secs(2), async { tokio::join!(incoming.tick(), index.tick()); }).await?;
        assert!(timeout(Duration::from_millis(250), source.tick()).await.is_err());
        shutdown.cancel();
        ONLINE.store(false, Ordering::Release);
        Ok(())
    }
}
