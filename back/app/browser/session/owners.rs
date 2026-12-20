//! One cleanup loop per active pool, with only execution IDs and deadlines.
//! The browser executor owns contexts, enforces capacity and expires idle tabs.
use super::{InferenceError, PgPool, Uuid, json, render_browser};
use crate::app::{signals, work};
use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use sqlx::postgres::PgConnectOptions;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{Semaphore, SemaphorePermit};

// Work, logical run, connection, agent. Never group different logical runs
// or accounts even if they refer to the same Work.
type Owner = (Uuid, Uuid, i32, i32);
type Slot = SemaphorePermit<'static>;
const RETRY: Duration = Duration::from_secs(2);
const GRACE_SECONDS: u64 = 60;
// At most 256 concurrent contexts, six generations in the cleanup grace
// period at the minimum ten-second TTL, and one generation in flight.
static SLOTS: Semaphore = Semaphore::const_new(256 * 8);
static POOLS: Mutex<Vec<Monitor>> = Mutex::new(Vec::new());

struct Session {
    touched: Instant,
    expires: Instant,
    slot: Slot,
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

pub(super) fn reserve() -> Result<Slot, InferenceError> {
    // Reserve before the remote operation. Never drop an existing owner to
    // make space, and always allow explicit close to release its own slot.
    if let Ok(slot) = SLOTS.try_acquire() {
        return Ok(slot);
    }
    // Pressure can arrive between two scheduled checks.
    let now = Instant::now();
    for monitor in POOLS.lock().unwrap().iter_mut() {
        monitor.sessions.retain(|_, session| session.expires > now);
    }
    SLOTS
        .try_acquire()
        .map_err(|_| InferenceError::Unavailable("Browser session tracking capacity reached."))
}

pub(super) fn track(pool: &PgPool, owner: Owner, id: Uuid, ttl: u64, slot: Slot) {
    let source = Arc::downgrade(&pool.connect_options());
    let mut pools = POOLS.lock().unwrap();
    let touched = Instant::now();
    let session = Session {
        touched,
        expires: touched + Duration::from_secs(ttl + GRACE_SECONDS),
        slot,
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

    fn retire(&mut self, mut ended: BTreeSet<Owner>, snapshot: Instant) -> BTreeMap<Owner, Slot> {
        // A new operation may have arrived while the SQL check was in flight.
        // Recheck that owner before closing any of its contexts.
        for ((owner, _), session) in &self.sessions {
            if session.touched >= snapshot && ended.remove(owner) {
                signals::BROWSER.wake();
            }
        }
        self.sessions
            .extract_if(.., |(owner, _), _| ended.contains(owner))
            .map(|((owner, _), session)| (owner, session.slot))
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
            for ((work, run, connection, agent), slot) in retired {
                tokio::spawn(async move {
                    let _slot = slot;
                    let owner =
                        json!({"agent_id":agent,"work_id":format!("{work}:{run}:{connection}")});
                    if render_browser("close-owner", json!({"owner":owner}), 4096)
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
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_watched_work_and_listener_recovery_wake_the_batch() {
        let pool = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
        let peer = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
        let work = Uuid::new_v4();
        let owner = (work, Uuid::new_v4(), 17, 4);
        let mut controls = Controls::default();
        controls.subscribe(&pool, &[owner]);
        let crate::core::websocket::Wakeup::Observer(observe, _) = work::control_wakeup() else {
            unreachable!()
        };
        let event = json!({"id":work});
        observe(&pool, Some(("task.update", &json!({"id":Uuid::new_v4()}))));
        observe(&peer, Some(("task.update", &event)));
        assert!(controls.changed().now_or_never().is_none());
        for notice in [
            "task.update",
            "task.wake",
            "work_control.wake",
            "task.delete",
        ] {
            observe(&pool, Some((notice, &event)));
            observe(&pool, Some((notice, &event)));
            assert_eq!(controls.changed().now_or_never(), Some(Some(())));
            assert!(controls.changed().now_or_never().is_none());
        }
        controls.subscribe(&pool, &[(Uuid::new_v4(), owner.1, 17, 4)]);
        observe(&pool, Some(("task.update", &event)));
        assert!(controls.changed().now_or_never().is_none());
        observe(&pool, None);
        assert_eq!(controls.changed().now_or_never(), Some(Some(())));
    }

    #[tokio::test]
    async fn releasing_one_tab_and_closing_a_pool_retire_only_their_own_slots() {
        let first = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
        let second = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
        let owner = (Uuid::new_v4(), Uuid::new_v4(), 17, 4);
        let tab = Uuid::new_v4();
        let sibling = Uuid::new_v4();
        let count = |pool: &PgPool| {
            let source = Arc::downgrade(&pool.connect_options());
            POOLS
                .lock()
                .unwrap()
                .iter()
                .find(|m| m.source.ptr_eq(&source))
                .map(|m| m.sessions.len())
        };
        track(&first, owner, tab, 60, reserve().unwrap());
        track(&first, owner, sibling, 60, reserve().unwrap());
        track(&second, owner, tab, 60, reserve().unwrap());
        release(&first, owner, tab);
        assert_eq!(count(&first), Some(1));
        assert_eq!(count(&second), Some(1));
        first.close().await;
        tokio::time::timeout(Duration::from_secs(1), async {
            while count(&first).is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(count(&second), Some(1));
        second.close().await;
    }

    #[test]
    fn ownership_checks_coalesce_tabs_and_ignore_a_late_result_after_activity() {
        let mut monitor = Monitor {
            generation: Uuid::new_v4(),
            source: Weak::new(),
            sessions: BTreeMap::new(),
        };
        let work = Uuid::new_v4();
        let owner = (work, Uuid::new_v4(), 17, 4);
        let other_run = (work, Uuid::new_v4(), 17, 4);
        let snapshot = Instant::now();
        let live = |touched| Session {
            touched,
            expires: touched + Duration::from_secs(30),
            slot: reserve().unwrap(),
        };
        let before = snapshot - Duration::from_secs(1);
        let first = (owner, Uuid::new_v4());
        let second = (owner, Uuid::new_v4());
        monitor.sessions.insert(first, live(before));
        monitor.sessions.insert(second, live(before));
        monitor
            .sessions
            .insert((other_run, Uuid::new_v4()), live(before));
        assert_eq!(monitor.owners(snapshot).len(), 2);
        monitor.sessions.insert(first, live(snapshot));
        assert_eq!(monitor.deadline(), Some(before + Duration::from_secs(30)));
        assert!(monitor.retire([owner].into(), snapshot).is_empty());
        assert_eq!(monitor.sessions.len(), 3);
        let later = snapshot + Duration::from_secs(1);
        let retired = monitor.retire([owner].into(), later);
        assert_eq!(retired.len(), 1);
        assert!(retired.contains_key(&owner));
        assert_eq!(monitor.owners(later), [other_run]);
        assert!(
            monitor
                .owners(snapshot + Duration::from_secs(31))
                .is_empty()
        );
        assert_eq!(monitor.deadline(), None);
    }
}
