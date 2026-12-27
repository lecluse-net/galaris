//! Only the worker owns a transition. Keep runnable IDs and deadlines across
//! ticks, outside sessions. Waiting runs keep their wake condition in SQL.
//! Notifications are hints and can never bypass the transactional claim.
use super::{ELIGIBLE, Encryption, Next, PROFILE, transition};
use crate::{
    app::{signals::PROCESS, work::scheduled_status::ACTIVITY_RUN_IDS},
    core::{health::rollout, websocket::Wakeup},
};
use serde_json::Value;
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PAGE: usize = 64;
const RECOVER: Duration = Duration::from_secs(300);
const RETRY: Duration = Duration::from_secs(1);

struct Import {
    id: Uuid,
    position: usize,
    stop: CancellationToken,
}

type Loading = HashMap<tokio::task::Id, Import>;

// A provider may never yield another byte. Check all outstanding cursors
// together, independently of the provider and without locking their rows.
async fn reconcile_imports(pool: &PgPool, loading: &Loading, ids: &[Uuid]) -> Result<(), sqlx::Error> {
    let rows = sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT id, coalesce((engine_metadata#>>'{native,imported}')::bigint,0)
         FROM public.process_runs WHERE id=ANY($1) AND status IN ('queued','running')
           AND deleted_at IS NULL AND finished_at IS NULL
           AND engine_metadata#>'{native,cancel_requested}' IS DISTINCT FROM 'true'::jsonb
           AND (engine_metadata#>'{native,paused}' IS DISTINCT FROM 'true'::jsonb
             OR engine_metadata#>'{native,step_pending}'='true'::jsonb)",
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    let current: HashMap<_, _> = rows.into_iter().collect();
    for job in loading.values() {
        if current.get(&job.id) != Some(&(job.position as i64)) {
            job.stop.cancel();
        }
    }
    Ok(())
}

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
            Next::Release | Next::Import(..) => {}
        }
    }

    async fn load(
        pool: &PgPool,
        changes: Option<&Changes>,
        loading: &[Uuid],
    ) -> Result<Vec<(Uuid, f64)>, sqlx::Error> {
        let (filter, excluded) = match changes {
            None => (String::new(), 2),
            Some(hints) if hints.works.is_empty() => ("AND r.id=ANY($2::uuid[])".to_owned(), 3),
            Some(_) => {
                (format!("AND r.id IN (SELECT unnest($2::uuid[]) UNION ALL {ACTIVITY_RUN_IDS})"), 4)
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
             {ELIGIBLE} {filter} AND r.id <> ALL(${excluded}::uuid[])
             AND (r.status='running' OR EXISTS (SELECT FROM public.process_start_jobs j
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
        query.bind(loading).fetch_all(pool).await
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

    async fn refresh(&mut self, pool: &PgPool, mut changes: Changes, loading: &[Uuid]) -> Result<(), sqlx::Error> {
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
        let mut batch = Self::load(pool, (!full).then_some(&changes), loading).await?;
        if !full && !self.replacement_fits(&changes, &batch) {
            // Recover the globally earliest deadlines on true overflow.
            // Keep every previous slot intact until the read succeeds.
            batch = Self::load(pool, None, loading).await?;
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
    let mut transfers = tokio::task::JoinSet::new();
    let mut loading = Loading::new();
    let mut check_imports = Instant::now();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            Some(done) = transfers.join_next_with_id(), if !transfers.is_empty() => {
                match done {
                    Ok((task, result)) => {
                        if let Some(job) = loading.remove(&task) {
                            if job.stop.is_cancelled() {
                                // A resume or a new cursor may have arrived while excluded.
                                schedule.after(Duration::ZERO);
                            }
                            match result {
                                Ok(next) => schedule.committed(job.id, next),
                                Err(error) => {
                                    tracing::warn!(%error, "Process file transfer failed");
                                    schedule.after(RETRY);
                                }
                            }
                        }
                    }
                    Err(error) => {
                        loading.remove(&error.id());
                        schedule.after(RETRY);
                    }
                }
            }
            _ = clock.tick() => {}
        }
        let changes = take_changes(&pool);
        let ids: Vec<_> = loading.values().map(|job| job.id).collect();
        if !ids.is_empty() {
            if !rollout::active() {
                for job in loading.values() {
                    job.stop.cancel();
                }
            } else if Instant::now() >= check_imports || changes.scan
                || changes.runs.iter().chain(&changes.retired).any(|id| ids.contains(id))
            {
                if let Err(error) = reconcile_imports(&pool, &loading, &ids).await {
                    tracing::warn!(%error, "Could not check Process imports");
                }
                check_imports = Instant::now() + crate::app::signals::fallback(RETRY);
            }
        }
        if let Err(error) = schedule.refresh(&pool, changes, &ids).await {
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
            let _permit = if let Some(permit) = rollout::enter() {
                permit
            } else {
                for job in loading.values() {
                    job.stop.cancel();
                }
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return,
                    permit = rollout::admitted() => permit,
                }
            };
            match transition(&pool, key.as_deref(), Some(id)).await {
                Ok(Some(Next::Import(run, position))) => {
                    let pool = pool.clone();
                    let key = key.clone();
                    let stop = shutdown.child_token();
                    let import = Import { id, position, stop: stop.clone() };
                    let job = transfers.spawn(async move {
                        let _permit = _permit;
                        Box::pin(super::imports::import(&pool, key.as_deref(), run, position, stop)).await
                    });
                    loading.insert(job.id(), import);
                }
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
        if !loading.is_empty() {
            clock.retry();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    #[ignore = "requires disposable PostgreSQL"]
    async fn postgres_process_imports_leave_room_for_other_runs_and_stop_on_cancel()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
        assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool).await?, "rust_test");
        let (owner, _, agent, process) =
            crate::app::process::run_router::tests::operation_fixture(&pool).await;
        let ids: Vec<_> = (0..=PAGE).map(|_| Uuid::new_v4()).collect();
        let imports = &ids[..PAGE];
        let other = ids[PAGE];
        sqlx::query(
            "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,requester_user_id,
                engine_code,correlation_id,callback_token,launch_snapshot,status,input,data,engine_metadata,updated_at)
             SELECT id,$2,$3,$4,'galaris',id::text,'synthetic',
                CASE WHEN id=$5 THEN $6::jsonb ELSE $7::jsonb END,'running','{}','{}',$8,
                CASE WHEN id=$5 THEN now() ELSE now()-interval '1 minute' END
             FROM unnest($1::uuid[]) AS r(id)",
        ).bind(&ids).bind(process).bind(agent).bind(owner).bind(other)
            .bind(json!({"http_dispatch_runtime":"rust"}))
            .bind(json!({"http_dispatch_runtime":"rust","native_import":true,"files":[{"uri":"synthetic"}]}))
            .bind(json!({"native":{"execution_profile":PROFILE}})).execute(&pool).await?;
        assert_eq!(Schedule::load(&pool, None, &[]).await?.len(), PAGE);
        assert_eq!(Schedule::load(&pool, None, imports).await?, [(other, 0.0)]);
        let mut hints = Changes { runs: ids.clone(), ..Changes::default() };
        assert_eq!(Schedule::load(&pool, Some(&hints), imports).await?, [(other, 0.0)]);
        hints.works.push(Uuid::new_v4());
        assert_eq!(Schedule::load(&pool, Some(&hints), imports).await?, [(other, 0.0)]);

        let mut loading = Loading::new();
        let mut reads = tokio::task::JoinSet::new();
        for &id in imports {
            let stop = CancellationToken::new();
            let read = reads.spawn(stop.clone().cancelled_owned());
            loading.insert(read.id(), Import { id, position: 0, stop });
        }
        sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(
            engine_metadata,'{native,cancel_requested}','true') WHERE id=$1")
            .bind(ids[0]).execute(&pool).await?;
        reconcile_imports(&pool, &loading, imports).await?;
        for job in loading.values() {
            assert_eq!(job.stop.is_cancelled(), job.id == ids[0]);
        }
        tokio::time::timeout(RETRY, reads.join_next()).await?.unwrap()?;
        Ok(())
    }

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
