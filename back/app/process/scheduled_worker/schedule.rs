//! Only the worker owns a transition. Keep runnable IDs and deadlines across
//! ticks, outside sessions. Waiting runs keep their wake condition in SQL.
//! Notifications are hints and can never bypass the transactional claim.
use super::{ELIGIBLE, Encryption, Next, PROFILE, transition};
use crate::{
    app::{signals::PROCESS, work::scheduled_status::ACTIVITY_RUN_IDS},
    core::websocket::Wakeup,
};
use serde_json::Value;
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PAGE: usize = 64;
const RECOVER: Duration = Duration::from_secs(300);
const RETRY: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Changes {
    runs: Vec<Uuid>,
    works: Vec<Uuid>,
    retired: Vec<Uuid>,
    scan: bool,
}

impl Changes {
    fn record(&mut self, event: &str, data: &Value) {
        if self.scan {
            return;
        }
        let Some(id) = data["id"].as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
            self.scan = true;
            return;
        };
        let target = match event {
            "task.update" | "work.update" => &mut self.works,
            "task.delete" | "work.delete" => {
                self.scan = true;
                return;
            }
            "process_run.update"
                if matches!(
                    data["status"].as_str(),
                    Some("success" | "error" | "cancelled")
                ) =>
            {
                self.runs.retain(|run| *run != id);
                &mut self.retired
            }
            _ => &mut self.runs,
        };
        if !target.contains(&id) {
            if target.len() == PAGE {
                self.scan = true;
            } else {
                target.push(id);
            }
        }
    }
}

struct Inbox {
    pool: Weak<PgConnectOptions>,
    changes: Changes,
}

impl Inbox {
    fn owns(&self, pool: &PgPool) -> bool {
        self.pool.ptr_eq(&Arc::downgrade(&pool.connect_options()))
    }
}

// One LISTEN connection per server. Changes are recorded before the shared
// clock is woken. A different pool or unavailable listener uses SQL recovery.
static INBOX: Mutex<Option<Inbox>> = Mutex::new(None);

pub(crate) fn wakeup() -> Wakeup {
    Wakeup::Observer(
        |pool, event| {
            let Some((
                name @ ("process_run.create" | "process_run.update" | "process.wake"
                | "task.update" | "work.update" | "task.delete" | "work.delete"),
                data,
            )) = event
            else {
                return;
            };
            let mut slot = INBOX.lock().unwrap();
            let Some(inbox) = slot.as_mut().filter(|inbox| inbox.owns(pool)) else {
                return;
            };
            inbox.changes.record(name, data);
            // Terminal notices are directed to result consumers by default.
            if !inbox.changes.retired.is_empty() || inbox.changes.scan {
                PROCESS.wake();
            }
        },
        |pool, online| {
            let mut slot = INBOX.lock().unwrap();
            if online {
                *slot = Some(Inbox {
                    pool: Arc::downgrade(&pool.connect_options()),
                    changes: Changes {
                        scan: true,
                        ..Changes::default()
                    },
                });
            } else if slot.as_ref().is_some_and(|inbox| inbox.owns(pool)) {
                *slot = None;
            }
        },
    )
}

fn take_changes(pool: &PgPool) -> Changes {
    INBOX
        .lock()
        .unwrap()
        .as_mut()
        .filter(|inbox| inbox.owns(pool))
        .map(|inbox| std::mem::take(&mut inbox.changes))
        .unwrap_or_else(|| Changes {
            scan: true,
            ..Changes::default()
        })
}

struct Schedule {
    slots: VecDeque<(Uuid, Instant)>,
    reconcile: Instant,
}

impl Schedule {
    fn new() -> Self {
        Self {
            slots: VecDeque::with_capacity(PAGE),
            reconcile: Instant::now(),
        }
    }

    fn after(&mut self, delay: Duration) {
        self.reconcile = self.reconcile.min(Instant::now() + delay);
    }

    fn next_tick(&self) -> Duration {
        self.slots
            .iter()
            .map(|(_, at)| *at)
            .fold(self.reconcile, Instant::min)
            .saturating_duration_since(Instant::now())
    }

    fn pop_ready(&mut self) -> Option<Uuid> {
        let now = Instant::now();
        let index = self.slots.iter().position(|(_, at)| *at <= now)?;
        self.slots.remove(index).map(|(id, _)| id)
    }

    fn committed(&mut self, id: Uuid, next: Next) {
        match next {
            Next::Ready => self.slots.push_back((id, Instant::now())),
            Next::After(delay) => self.slots.push_back((id, Instant::now() + delay)),
            Next::Release => {}
        }
    }

    async fn load(
        pool: &PgPool,
        changes: Option<&Changes>,
    ) -> Result<Vec<(Uuid, f64)>, sqlx::Error> {
        let filter = match changes {
            None => String::new(),
            Some(hints) if hints.works.is_empty() => "AND r.id=ANY($2::uuid[])".to_owned(),
            Some(_) => {
                format!("AND r.id IN (SELECT unnest($2::uuid[]) UNION ALL {ACTIVITY_RUN_IDS})")
            }
        };
        let sql = format!(
            "SELECT r.id,extract(epoch FROM greatest(
                (r.engine_metadata#>>'{{native,lease_until}}')::timestamptz,
                (r.engine_metadata#>>'{{native,decision_poll_after}}')::timestamptz,
                (r.engine_metadata#>>'{{native,timer_after}}')::timestamptz,
                (r.engine_metadata#>>'{{native,loop_after}}')::timestamptz,
                CASE WHEN r.status='queued' THEN (SELECT min(j.available_at)
                    FROM public.process_start_jobs j WHERE j.run_id=r.id AND j.status='pending') END,
                now()) - now())::float8 AS delay
             {ELIGIBLE} {filter} AND (r.status='running' OR EXISTS (SELECT FROM public.process_start_jobs j
                 WHERE j.run_id=r.id AND j.status='pending'))
             ORDER BY delay, r.updated_at NULLS FIRST,r.created_at,r.id LIMIT {PAGE}"
        );
        let mut query = sqlx::query_as::<_, (Uuid, f64)>(&sql).bind(PROFILE);
        if let Some(hints) = changes {
            query = query.bind(&hints.runs);
            if !hints.works.is_empty() {
                query = query.bind(&hints.works);
            }
        }
        query.fetch_all(pool).await
    }

    fn replacement_fits(&self, changes: &Changes, batch: &[(Uuid, f64)]) -> bool {
        // At capacity an update to a known timer replaces one slot. A Work
        // notice may also refer to an existing slot or to no Process at all.
        let retained = self
            .slots
            .iter()
            .filter(|(id, _)| {
                !changes.runs.contains(id) && !batch.iter().any(|(loaded, _)| loaded == id)
            })
            .count();
        retained + batch.len() <= PAGE
            && (batch.len() < PAGE || changes.runs.len() + changes.works.len() <= PAGE)
    }

    async fn refresh(&mut self, pool: &PgPool, mut changes: Changes) -> Result<(), sqlx::Error> {
        let now = Instant::now();
        // Ready entries recheck the full command under lock. A terminal hint
        // needs verification only if it could suppress an existing timer.
        changes
            .runs
            .retain(|id| !self.slots.iter().any(|(run, at)| run == id && *at <= now));
        for id in &changes.retired {
            if self.slots.iter().any(|(run, _)| run == id) && !changes.runs.contains(id) {
                if changes.runs.len() == PAGE {
                    changes.scan = true;
                    break;
                }
                changes.runs.push(*id);
            }
        }
        let mut full = changes.scan || now >= self.reconcile;
        if !full && changes.runs.is_empty() && changes.works.is_empty() {
            return Ok(());
        }
        let mut batch = Self::load(pool, (!full).then_some(&changes)).await?;
        if !full && !self.replacement_fits(&changes, &batch) {
            // Recover the globally earliest deadlines on true overflow.
            // Keep every previous slot intact until the read succeeds.
            batch = Self::load(pool, None).await?;
            full = true;
        }
        if full {
            self.slots.clear();
            self.reconcile = now + RECOVER;
        } else {
            self.slots.retain(|(id, _)| !changes.runs.contains(id));
        }
        let filled = batch.len() == PAGE;
        for (id, delay) in batch {
            self.slots.retain(|(run, _)| *run != id);
            self.slots
                .push_back((id, now + Duration::from_secs_f64(delay.clamp(0.0, 300.0))));
        }
        // A page of runnable jobs can hide another page. If the page ends
        // in a timer, any omitted job was due no earlier than that timer.
        if filled && let Some((_, last)) = self.slots.back() {
            self.reconcile = self.reconcile.min(*last);
        }
        Ok(())
    }
}

pub(crate) async fn serve_with_key(
    pool: PgPool,
    shutdown: CancellationToken,
    key: Option<Arc<Encryption>>,
) {
    let mut clock = PROCESS.clock(RETRY);
    let mut schedule = Schedule::new();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = clock.tick() => {}
        }
        if let Err(error) = schedule.refresh(&pool, take_changes(&pool)).await {
            tracing::warn!(%error, "Could not load runnable Processes");
            schedule.reconcile = Instant::now() + Duration::from_secs(5);
            clock.after(Duration::from_secs(5));
            continue;
        }
        for _ in 0..PAGE {
            if shutdown.is_cancelled() {
                return;
            }
            let Some(id) = schedule.pop_ready() else {
                break;
            };
            // Keep the selected ID until a cancelled drain allows the
            // transactional claim. No SQL or periodic re-scan while blocked.
            let _permit = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                permit = crate::core::health::rollout::admitted() => permit,
            };
            match transition(&pool, key.as_deref(), Some(id)).await {
                Ok(Some(next)) => schedule.committed(id, next),
                // A competing row lock may hide a runnable instance.
                Ok(None) => schedule.after(RETRY),
                Err(error) => {
                    tracing::warn!(%error, "Scheduled Process transition could not be committed");
                    schedule.after(Duration::from_secs(5));
                }
            }
        }
        clock.after(schedule.next_tick());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn run_controls_are_coalesced_and_overflow_requests_recovery() {
        let first = Uuid::new_v4();
        let mut hints = Changes::default();
        for _ in 0..PAGE * 2 {
            hints.record(
                "process_run.update",
                &json!({"id":first, "status":"running"}),
            );
        }
        assert_eq!(hints.runs, vec![first]);
        assert!(!hints.scan);
        hints.record(
            "process_run.update",
            &json!({"id":first, "status":"cancelled"}),
        );
        assert!(hints.runs.is_empty());
        assert_eq!(hints.retired, vec![first]);
        for _ in 0..PAGE + 1 {
            hints.record("task.update", &json!({"id":Uuid::new_v4()}));
        }
        assert!(hints.scan);
        assert_eq!(hints.works.len(), PAGE);
        let mut hints = Changes::default();
        hints.record("process.wake", &Value::Null);
        assert!(hints.scan);
    }

    #[test]
    fn updates_at_capacity_replace_existing_timers_without_evicting_peers() {
        let mut schedule = Schedule::new();
        for _ in 0..PAGE {
            schedule.committed(Uuid::new_v4(), Next::After(Duration::from_secs(60)));
        }
        let mut hints = Changes::default();
        for (id, _) in schedule.slots.iter().take(20) {
            hints.record("process_run.update", &json!({"id":id, "status":"queued"}));
        }
        let known: Vec<_> = hints.runs.iter().map(|id| (*id, 12.0)).collect();
        assert!(schedule.replacement_fits(&hints, &known));
        let work = Changes {
            works: vec![Uuid::new_v4()],
            ..Changes::default()
        };
        assert!(schedule.replacement_fits(&work, &[]));
        assert!(schedule.replacement_fits(&work, &known[..1]));
        assert!(!schedule.replacement_fits(&work, &[(Uuid::new_v4(), 0.0)]));
    }

    #[test]
    fn ready_runs_rotate_around_parked_timers_and_release_after_commit() {
        let [first, second, slow] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let mut schedule = Schedule::new();
        schedule.reconcile += RECOVER;
        schedule.committed(slow, Next::After(Duration::from_secs(30)));
        schedule.committed(first, Next::Ready);
        schedule.committed(second, Next::Ready);
        assert_eq!(schedule.pop_ready(), Some(first));
        schedule.committed(first, Next::Ready);
        assert_eq!(schedule.pop_ready(), Some(second));
        schedule.committed(second, Next::Release);
        assert_eq!(schedule.pop_ready(), Some(first));
        schedule.committed(first, Next::Release);
        assert_eq!(schedule.pop_ready(), None);
        assert_eq!(schedule.slots.len(), 1);
        assert!(schedule.next_tick() <= Duration::from_secs(30));
    }
}
