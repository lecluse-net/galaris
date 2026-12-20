//! A notice only requests another authoritative check. No command, lease,
//! payload or permission can be recovered from this process-local registry.
use crate::core::websocket::Wakeup;
use serde_json::Value;
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::{
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

// Only bounded scheduler batches and running provider/transport tasks
// subscribe. Neither HTTP clients nor incoming notices allocate entries.
static ACTIVE: Mutex<Vec<Slot>> = Mutex::new(Vec::new());

struct Slot {
    pool: Weak<PgConnectOptions>,
    work: Uuid,
    changed: watch::Sender<()>,
}

pub(crate) struct Control {
    pool: Weak<PgConnectOptions>,
    work: Uuid,
    receiver: Option<watch::Receiver<()>>,
}

impl Control {
    /// Subscribe before the first read so a commit during the read is visible.
    pub(crate) fn subscribe(pool: &PgPool, work: Uuid) -> Self {
        let pool = Arc::downgrade(&pool.connect_options());
        let mut active = ACTIVE.lock().unwrap();
        let receiver = match active
            .iter()
            .find(|s| s.work == work && s.pool.ptr_eq(&pool))
        {
            Some(slot) => slot.changed.subscribe(),
            None => {
                let (changed, receiver) = watch::channel(());
                active.push(Slot {
                    pool: pool.clone(),
                    work,
                    changed,
                });
                receiver
            }
        };
        Self {
            pool,
            work,
            receiver: Some(receiver),
        }
    }

    pub(crate) async fn changed(&mut self) {
        let _ = self.receiver.as_mut().unwrap().changed().await;
    }

    /// Preserve the short offline cadence and leave ample time for renewal.
    pub(super) async fn wait(&mut self) {
        let fallback = crate::app::signals::fallback(Duration::from_secs(1));
        let _ = tokio::time::timeout(fallback.min(Duration::from_secs(5)), self.changed()).await;
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap();
        self.receiver.take();
        if let Some(index) = active.iter().position(|s| {
            s.work == self.work && s.pool.ptr_eq(&self.pool) && s.changed.receiver_count() == 0
        }) {
            active.swap_remove(index);
        }
    }
}

pub(crate) fn control_wakeup() -> Wakeup {
    Wakeup::Observer(observe, |pool, online| {
        if !online {
            wake(pool, None);
        }
    })
}

/// PostgreSQL releases this invalidation only when the transition commits.
/// Workers consume the ID directly. Browser projections recheck visibility.
pub(super) async fn publish(db: &mut sqlx::PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "task.update", None, serde_json::json!({"id":id})).await
}

/// Chat owns the first admission of an accepted conversation submission.
pub(super) async fn wake_chat(db: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "chat_work.wake", None, Value::Null).await
}

pub(super) async fn publish_with_wake(
    db: &mut sqlx::PgConnection,
    id: Uuid,
    event: &str,
    wake: &str,
) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify_batch(
        db,
        vec![
            (event, None, serde_json::json!({"id":id})),
            (wake, None, Value::Null),
        ],
    )
    .await
}

/// Interrupt an owner even if the public projection is unchanged or its
/// follow-up needs a separate transaction.
pub(super) async fn wake_owner(db: &mut sqlx::PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "work_control.wake", None, serde_json::json!({"id":id}))
        .await
}

fn observe(pool: &PgPool, event: Option<(&str, &Value)>) {
    match event {
        None => wake(pool, None), // Initial LISTEN or reconnect.
        Some((
            "task.update" | "work.update" | "task.delete" | "work.delete" | "work_control.wake"
            | "work.wake" | "task.wake",
            data,
        )) => {
            if let Some(id) = data["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()) {
                wake(pool, Some(id));
            }
        }
        _ => {}
    }
}

fn wake(pool: &PgPool, work: Option<Uuid>) {
    let pool = Arc::downgrade(&pool.connect_options());
    for slot in ACTIVE.lock().unwrap().iter() {
        if work.is_none_or(|id| slot.work == id) && slot.pool.ptr_eq(&pool) {
            slot.changed.send_replace(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::realtime::POLICIES,
        core::{http::AppState, websocket},
    };
    use futures_util::FutureExt;
    use serde_json::json;
    use tokio::time::timeout;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn local_controls_coalesce_by_work_and_pool_and_retire_the_last_observer() {
        let pool = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
        let other = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
        let work = Uuid::new_v4();
        let event = json!({"id":work});
        let mut first = Control::subscribe(&pool, work);
        let mut second = Control::subscribe(&pool.clone(), work);
        let mut separate = Control::subscribe(&other, work);
        let mut unrelated = Control::subscribe(&pool, Uuid::new_v4());
        observe(&pool, Some(("task.update", &event)));
        observe(&pool, Some(("work.update", &event)));
        assert!(first.changed().now_or_never().is_some());
        assert!(first.changed().now_or_never().is_none());
        assert!(second.changed().now_or_never().is_some());
        assert!(unrelated.changed().now_or_never().is_none());
        assert!(separate.changed().now_or_never().is_none());
        drop(first);
        observe(&pool, None);
        assert!(second.changed().now_or_never().is_some());
        assert!(unrelated.changed().now_or_never().is_some());
        assert!(separate.changed().now_or_never().is_none());
        drop(second);
        drop(separate);
        assert!(!ACTIVE.lock().unwrap().iter().any(|slot| slot.work == work));
    }

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_work_controls_follow_commits_without_browser_sessions()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await?,
            "rust_test"
        );
        let shutdown = CancellationToken::new();
        let ready = Arc::new(tokio::sync::Notify::new());
        let (_router, _io) = websocket::attach_with_wakeups(
            axum::Router::new(),
            AppState {
                pool: pool.clone(),
                encryption: None,
                secure_cookies: false,
                shutdown: shutdown.clone(),
            },
            "https://example.invalid",
            &POLICIES,
            vec![
                control_wakeup(),
                Wakeup::Notice("test.ready", ready.clone()),
            ],
        );
        timeout(Duration::from_secs(5), ready.notified()).await?;
        let work = Uuid::new_v4();
        let mut control = Control::subscribe(&pool, work);
        let event = json!({"id":work});
        let mut tx = pool.begin().await?;
        websocket::notify(&mut tx, "task.update", None, event.clone()).await?;
        tx.rollback().await?;
        // A later committed notice serves as a barrier without timing sleeps.
        let mut tx = pool.begin().await?;
        websocket::notify(&mut tx, "test.ready", None, Value::Null).await?;
        tx.commit().await?;
        timeout(Duration::from_secs(5), ready.notified()).await?;
        assert!(control.changed().now_or_never().is_none());
        let mut tx = pool.begin().await?;
        websocket::notify(&mut tx, "task.update", None, event).await?;
        tx.commit().await?;
        timeout(Duration::from_secs(5), control.changed()).await?;
        shutdown.cancel();
        Ok(())
    }
}
