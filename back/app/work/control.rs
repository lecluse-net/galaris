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
    pub(crate) async fn wait(&mut self) {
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
pub(crate) async fn publish(db: &mut sqlx::PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "task.update", None, serde_json::json!({"id":id})).await
}

/// Chat owns the first admission of an accepted conversation submission.
pub(crate) async fn wake_chat(db: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "chat_work.wake", None, Value::Null).await
}

pub(crate) async fn publish_with_wake(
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
pub(crate) async fn wake_owner(db: &mut sqlx::PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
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
#[path = "tests/control/mod.rs"]
mod tests;
