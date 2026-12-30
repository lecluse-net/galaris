//! One cleanup loop per active pool, with only execution IDs and deadlines.
//! The browser executor owns contexts, enforces capacity and expires idle tabs.
use super::{PgPool, Uuid, json, render_browser};
use crate::app::{signals, work};
use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use sqlx::postgres::PgConnectOptions;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

// Work, logical run, connection, agent. Never group different logical runs
// or accounts even if they refer to the same Work.
type Owner = (Uuid, Uuid, i32, i32);
const RETRY: Duration = Duration::from_secs(2);
const GRACE_SECONDS: u64 = 60;
static POOLS: Mutex<Vec<Monitor>> = Mutex::new(Vec::new());

struct Session {
    touched: Instant,
    expires: Instant,
}

struct Monitor {
    generation: Uuid,
    source: Weak<PgConnectOptions>,
    sessions: BTreeMap<(Owner, Uuid), Session>,
}

// Runtime cancellation may drop the worker before a final scan. A previous
// worker must never retire a newly created monitor for the same pool.
struct Worker(Uuid);

impl Drop for Worker {
    fn drop(&mut self) {
        POOLS.lock().unwrap().retain(|m| m.generation != self.0);
    }
}

pub(super) fn track(pool: &PgPool, owner: Owner, id: Uuid, ttl: u64) {
    let source = Arc::downgrade(&pool.connect_options());
    let mut pools = POOLS.lock().unwrap();
    let touched = Instant::now();
    let session = Session {
        touched,
        expires: touched + Duration::from_secs(ttl + GRACE_SECONDS),
    };
    if let Some(active) = pools.iter_mut().find(|m| m.source.ptr_eq(&source)) {
        let expires = session.expires;
        if active
            .sessions
            .insert((owner, id), session)
            .is_none_or(|old| expires < old.expires)
        {
            signals::BROWSER.wake();
        }
        return;
    }
    let worker = Worker(Uuid::new_v4());
    pools.push(Monitor {
        source,
        generation: worker.0,
        sessions: BTreeMap::from([((owner, id), session)]),
    });
    drop(pools);
    tokio::spawn(watch(pool.clone(), worker));
}

pub(super) fn release(pool: &PgPool, owner: Owner, id: Uuid) {
    let source = Arc::downgrade(&pool.connect_options());
    let mut pools = POOLS.lock().unwrap();
    if let Some(active) = pools.iter_mut().find(|m| m.source.ptr_eq(&source))
        && active.sessions.remove(&(owner, id)).is_some()
        && !active.sessions.keys().any(|(other, _)| other.0 == owner.0)
    {
        signals::BROWSER.wake();
    }
}

impl Monitor {
    fn owners(&mut self, now: Instant) -> Vec<Owner> {
        self.sessions.retain(|_, session| session.expires > now);
        let mut owners: Vec<_> = self.sessions.keys().map(|(owner, _)| *owner).collect();
        owners.dedup();
        owners
    }

    fn deadline(&self) -> Option<Instant> {
        self.sessions.values().map(|session| session.expires).min()
    }

    fn retire(&mut self, mut ended: BTreeSet<Owner>, snapshot: Instant) -> BTreeSet<Owner> {
        // A new operation may have arrived while the SQL check was in flight.
        // Recheck that owner before closing any of its contexts.
        for ((owner, _), session) in &self.sessions {
            if session.touched >= snapshot && ended.remove(owner) {
                signals::BROWSER.wake();
            }
        }
        self.sessions
            .extract_if(.., |(owner, _), _| ended.contains(owner))
            .map(|((owner, _), _)| owner)
            .collect()
    }
}

// One subscription per Work, even across concurrent runs and tabs. A batch
// rechecks all owners, so it covers every notice already pending at its start.
#[derive(Default)]
struct Controls(BTreeMap<Uuid, work::Control>);

impl Controls {
    fn subscribe(&mut self, pool: &PgPool, owners: &[Owner]) {
        // Monitor::owners is ordered by Work first.
        self.0
            .retain(|id, _| owners.binary_search_by_key(id, |owner| owner.0).is_ok());
        for &(id, ..) in owners {
            let control = self
                .0
                .entry(id)
                .or_insert_with(|| work::Control::subscribe(pool, id));
            let _ = control.changed().now_or_never();
        }
    }

    async fn changed(&mut self) -> Option<()> {
        let mut updates: FuturesUnordered<_> =
            self.0.values_mut().map(work::Control::changed).collect();
        updates.next().await
    }
}

async fn watch(pool: PgPool, worker: Worker) {
    let mut clock = signals::BROWSER.clock(RETRY);
    let mut controls = Controls::default();
    // Coalesce bursts, including the first operation's commit. While online
    // only a relevant notice, a tab expiry or the recovery scan is due.
    let mut earliest = tokio::time::Instant::now() + RETRY;
    loop {
        // Include coalescing time in the disconnected retry interval.
        if !signals::online() {
            clock.retry();
        }
        tokio::select! {
            _ = pool.close_event() => return,
            _ = async {
                tokio::time::sleep_until(earliest).await;
                tokio::select! {
                    _ = clock.tick() => {}
                    Some(()) = controls.changed() => {}
                }
            } => {}
        }
        earliest = tokio::time::Instant::now() + RETRY;
        let snapshot = Instant::now();
        let owners = {
            let mut pools = POOLS.lock().unwrap();
            let Some(index) = pools.iter().position(|m| m.generation == worker.0) else {
                return;
            };
            let owners = pools[index].owners(snapshot);
            if owners.is_empty() {
                pools.swap_remove(index);
                return;
            }
            if let Some(deadline) = pools[index].deadline() {
                clock.after(deadline.saturating_duration_since(Instant::now()));
            }
            owners
        };
        // Subscribe before discovery so commits during the read remain visible.
        controls.subscribe(&pool, &owners);
        let active = match work::active_browser_owners(&pool, &owners).await {
            Ok(active) => active,
            Err(error) => {
                tracing::warn!(%error, "Could not check browser session ownership");
                clock.retry();
                continue;
            }
        };
        let mut ended: BTreeSet<_> = owners.into_iter().collect();
        for owner in active {
            ended.remove(&owner);
        }
        if !ended.is_empty() {
            let (retired, live) = {
                let mut pools = POOLS.lock().unwrap();
                let Some(active) = pools.iter_mut().find(|m| m.generation == worker.0) else {
                    return;
                };
                let retired = active.retire(ended, snapshot);
                let live: BTreeSet<_> = active.sessions.keys().map(|(owner, _)| owner.0).collect();
                if live.is_empty() {
                    pools.retain(|m| m.generation != worker.0);
                }
                (retired, live)
            };
            controls.0.retain(|id, _| live.contains(id));
            for (work, run, connection, agent) in retired {
                tokio::spawn(async move {
                    let owner =
                        json!({"agent_id":agent,"work_id":format!("{work}:{run}:{connection}")});
                    if render_browser("close-owner", json!({"owner":owner}), usize::MAX)
                        .await
                        .is_err()
                    {
                        tracing::warn!(
                            "Browser owner cleanup failed. The executor will expire idle sessions."
                        );
                    }
                });
            }
            if live.is_empty() {
                return;
            }
        }
    }
}

#[cfg(test)]
#[path = "../tests/session/owners/mod.rs"]
mod tests;
