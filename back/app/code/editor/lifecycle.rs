//! Recheck live editor leases every ten seconds. Login-family expiry, grant
//! revocation and failures on the remote host have no common notification.

use super::*;
pub(in crate::app::code) use super::sessions::transition;
use std::{collections::HashMap, time::Duration};
use tokio::{task::{AbortHandle, JoinSet}, time};

const INTERVAL: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Closures {
    tasks: JoinSet<()>,
    active: HashMap<Uuid, AbortHandle>,
}

impl Closures {
    fn schedule(&mut self, id: Uuid, task: impl Future<Output = ()> + Send + 'static) {
        self.active.entry(id).or_insert_with(|| self.tasks.spawn(task));
    }

    fn reap(&mut self) {
        while let Some(result) = self.tasks.try_join_next() {
            if let Err(error) = result {
                tracing::warn!(%error, "Editor cleanup interrupted");
            }
        }
        self.active.retain(|_, handle| !handle.is_finished());
    }
}

pub(crate) async fn serve(state: AppState) {
    let mut tick = crate::app::signals::EDITOR.clock(INTERVAL);
    let mut closures = Closures::default();
    let mut rotate = false;
    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tick.tick() => (),
        }
        closures.reap();
        let next = time::Instant::now() + INTERVAL;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            result = reconcile(&state, rotate, &mut closures) => {
                rotate = result.is_err();
                match result {
                    // Committed starts and failures wake an idle server. The
                    // clock also covers reconnects and abandoned reservations.
                    Ok(false) => continue,
                    Ok(true) => (),
                    Err(error) => tracing::warn!(status = %error.status(), "Editor reconciliation interrupted"),
                }
            },
        }
        tick.fixed_tick(next);
    }
}

async fn reconcile(state: &AppState, interrupted: bool, closures: &mut Closures) -> Result<bool, ApiError> {
    let (sessions, backlog) = sessions::pending(&state.pool).await?;
    let busy = !sessions.is_empty();
    for id in sessions {
        match transition(state, id, backlog || interrupted).await {
            Ok(Some(connection)) => {
                let state = state.clone();
                closures.schedule(id, async move {
                    if close(&state, id, connection).await.is_err() {
                        tracing::warn!(session=%id, "Editor cleanup pending");
                    }
                });
            }
            Ok(None) => (),
            Err(error) => tracing::warn!(session=%id, status=%error.status(), "Editor lease check failed"),
        }
    }
    Ok(busy)
}

async fn close(state: &AppState, id: Uuid, connection: i32) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    let Some(console) = sessions::closing(&mut tx, state, id, connection).await? else {
        return Ok(());
    };
    // Pin the destination under the runtime lock. The broker stops this
    // UUID only, and the revocation is already durable before network I/O.
    let endpoint = console.editor_endpoint(&mut tx, state, id).await.map_err(offline)?;
    tx.commit().await?;
    match console.control_editor(endpoint, id, "stop", json!(false)).await {
        Ok(()) | Err("gone") => (),
        Err(reason) => return Err(offline(reason)),
    }
    sessions::closed(&state.pool, id).await?;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn stalled_cleanup_leaves_other_sessions_free_and_is_not_scheduled_twice() {
    let mut closures = Closures::default();
    let stalled = Uuid::new_v4();
    closures.schedule(stalled, std::future::pending());
    closures.schedule(stalled, async { panic!("duplicate cleanup") });
    closures.schedule(Uuid::new_v4(), async {});
    assert_eq!(closures.tasks.len(), 2);
    closures.tasks.join_next().await.unwrap().unwrap();
    closures.reap();
    assert_eq!(closures.active.len(), 1);
    assert!(closures.active.contains_key(&stalled));
}
