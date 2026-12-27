//! Retain only the identity and wake cursors of each observed generation.
//! Unrelated queue traffic must not reopen its transaction or read its
//! transcript. Replacement, control, result and lease checks remain durable.
use super::{DateTime, FromRow, Instant, LEASE_SECONDS, NATIVE_OWNER, PgPool, TICK, Utc, Uuid};
use crate::app::{llm::store::Changes, signals, work::Control};
use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use std::{collections::{HashMap, HashSet}, time::Duration};

const RECHECK: Duration = Duration::from_secs(10);

#[derive(Default, FromRow)]
pub(super) struct Waiting {
    pub deferred: Vec<Uuid>,
    pub children: Vec<Uuid>,
    pub remote: Vec<Uuid>,
    pub approvals: bool,
    pub retries: bool,
    pub plans: bool,
    pub deadline: Option<DateTime<Utc>>,
}

impl Waiting {
    /// An actual transition can schedule a new backoff without emitting
    /// another notice. Recompute the deadline after processing its queue.
    pub(super) fn may_reschedule(&self) -> bool {
        self.plans
            || self.retries
            || self.approvals
            || !self.deferred.is_empty()
            || !self.children.is_empty()
            || !self.remote.is_empty()
    }
}

/// One snapshot for the parked queues. Internal approvals use their own
/// short transactions because expiry can also change the Services journal.
pub(super) async fn waiting(
    pool: &PgPool,
    external: bool,
    sleeping_plans: &[Uuid],
    waiting_for_slot: &[Uuid],
    recheck_permissions: bool,
) -> Result<Waiting, sqlx::Error> {
    sqlx::query_as(concat!(
        include_str!("waiting.sql"),
        ", (",
        include_str!("deadline.sql"),
        ") AS deadline"
    ))
    .bind(NATIVE_OWNER)
    .bind(waiting_for_slot)
    .bind(external)
    .bind(sleeping_plans)
    .bind(recheck_permissions)
    .fetch_one(pool)
    .await
}

pub(super) async fn deadline(
    pool: &PgPool,
    waiting_for_slot: &[Uuid],
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(include_str!("deadline.sql"))
        .bind(NATIVE_OWNER)
        .bind(waiting_for_slot)
        .fetch_one(pool)
        .await
}

#[derive(FromRow)]
pub(super) struct Candidate {
    pub id: Uuid,
    pub external: bool,
    pub expired: bool,
    pub retired: bool,
    pub plan: bool,
    pub lease: Uuid,
    attempt: Uuid,
    inference: Option<Uuid>,
    revision: i32,
    pub urgent: bool,
}

/// The watcher set is replaced from this snapshot. Process waits keep their
/// lease without consuming a scheduler slot, so a partial snapshot can hide
/// the same expired attempt indefinitely behind live reservations.
pub(super) async fn owned_work_items(pool: &PgPool) -> Result<Vec<Candidate>, sqlx::Error> {
    sqlx::query_as(
        "SELECT t.id,t.lease_token AS lease,a.id AS attempt,t.revision,
            coalesce(a.data ? 'native_external',false) AS external,a.phase='PLAN' AS plan,
            (t.lease_expires_at IS NULL OR t.lease_expires_at<=statement_timestamp()) AS expired,
            (t.status<>'EXEC' OR t.cancel_requested OR t.paused OR t.deleted_at IS NOT NULL OR
             (NOT coalesce(a.data ? 'external_sent',false)
              AND (t.lease_expires_at IS NULL OR t.lease_expires_at<=statement_timestamp()))) AS retired,
            CASE WHEN pg_input_is_valid(run.inference,'uuid') THEN run.inference::uuid END AS inference,
            (t.deleted_at IS NOT NULL OR t.cancel_requested OR t.paused OR coalesce(a.data ? 'native_wait',false)
             OR (a.data ? 'native_process_wait' AND NOT EXISTS (
                 SELECT FROM public.work c WHERE c.parent_id=t.id AND c.id::text=a.data->>'native_process_wait'
                     AND c.status NOT IN ('SUCCESS','ERROR') AND c.deleted_at IS NULL))
             OR t.lease_expires_at IS NULL OR t.lease_expires_at<=clock_timestamp()+interval '20 seconds') AS urgent
         FROM public.work t
         JOIN public.work_attempts a ON a.work_id=t.id AND a.lease_token=t.lease_token
         CROSS JOIN LATERAL (SELECT CASE WHEN a.phase='PLAN' THEN
               coalesce(a.data#>>'{agent_run,recovery_inference_id}',
                        a.data#>>'{agent_run,synthesis_inference_id}',
                        a.data#>>'{agent_run,planning_inference_id}')
               ELSE a.data#>>'{native_text,inference_id}' END AS inference) run
         WHERE t.lease_owner=$1 AND a.worker_id=$1 AND a.status='CLAIMED'
           AND a.finished_at IS NULL
           AND (a.data ? 'native_text' OR a.phase='PLAN' OR (a.data ? 'native_external'
             AND (NOT (a.data ? 'external_sent') OR a.data ? 'native_resume_pending'
                 OR t.cancel_requested OR t.lease_expires_at<=clock_timestamp())))
         ORDER BY (t.lease_expires_at>statement_timestamp()) DESC NULLS LAST,
                  t.lease_expires_at NULLS FIRST,t.id",
    )
    .bind(NATIVE_OWNER)
    .fetch_all(pool)
    .await
}

/// Keep admitted but unsent reservations alive while all local transports
/// are occupied. A racing send, cancellation or replacement wins. This never
/// authorizes a send or reclaims an expired grant.
pub(super) async fn renew_pending(pool: &PgPool, due: &[Candidate]) -> Result<u64, sqlx::Error> {
    let attempts = due.iter().map(|row| row.attempt).collect::<Vec<_>>();
    let leases = due.iter().map(|row| row.lease).collect::<Vec<_>>();
    let renewed = sqlx::query(
        "WITH pending AS (
             SELECT w.id,w.lease_token FROM unnest($2::uuid[], $3::uuid[]) AS expected(attempt,lease)
             JOIN public.work_attempts a ON a.id=expected.attempt AND a.lease_token=expected.lease
             JOIN public.work w ON w.id=a.work_id AND w.lease_token=a.lease_token
             WHERE w.lease_owner=$1 AND w.status='EXEC' AND NOT w.paused AND NOT w.cancel_requested
               AND w.deleted_at IS NULL AND a.attempt_number=w.attempt_count AND a.worker_id=$1
               AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.data ? 'native_external'
               AND (NOT a.data ? 'external_sent' OR a.data ? 'native_resume_pending')
               AND w.lease_expires_at>clock_timestamp()
               AND w.lease_expires_at<=clock_timestamp()+interval '20 seconds'
             FOR NO KEY UPDATE OF w,a SKIP LOCKED
         )
         UPDATE public.work w SET lease_expires_at=clock_timestamp()+make_interval(secs=>$4::integer)
         FROM pending p WHERE w.id=p.id AND w.lease_token=p.lease_token
           AND w.lease_expires_at>clock_timestamp()",
    )
    .bind(NATIVE_OWNER)
    .bind(&attempts)
    .bind(&leases)
    .bind(LEASE_SECONDS)
    .execute(pool)
    .await?;
    Ok(renewed.rows_affected())
}

struct Watch {
    attempt: Uuid,
    lease: Uuid,
    inference: Uuid,
    revision: i32,
    control: Control,
    result: Changes,
    due: Instant,
    needs_slot: bool,
}

impl Watch {
    async fn changed(&mut self) {
        tokio::select! {
            _ = self.control.changed() => {}
            _ = self.result.changed() => {}
        }
    }
}

#[derive(Default)]
pub(super) struct Active(HashMap<Uuid, Watch>);

impl Active {
    pub(super) fn retain(&mut self, candidates: &[Candidate]) {
        let current: HashSet<_> = candidates.iter().map(|candidate| candidate.id).collect();
        self.0.retain(|id, _| current.contains(id));
    }

    pub(super) fn remove(&mut self, id: Uuid) {
        self.0.remove(&id);
    }

    pub(super) fn needs_slot(&mut self, id: Uuid) {
        if let Some(watch) = self.0.get_mut(&id) {
            watch.needs_slot = true;
            // While queued there is no local driver to probe. Wake on a
            // control, a freed slot, or the earlier durable renewal deadline.
            watch.due = Instant::now() + Duration::from_secs(LEASE_SECONDS as u64);
        }
    }

    pub(super) fn slot_available(&mut self) {
        for watch in self.0.values_mut().filter(|watch| watch.needs_slot) {
            watch.due = Instant::now();
            watch.needs_slot = false;
        }
    }

    /// Subscribe before the first locked reconciliation. A change during
    /// that transaction stays pending on this generation's own cursor.
    pub(super) fn ready(&mut self, pool: &PgPool, candidate: &Candidate) -> bool {
        let Some(inference) = candidate.inference.filter(|_| !candidate.external) else {
            // External transports supervise their own committed send marker.
            // Invalid historical bindings always go through durable recovery.
            self.remove(candidate.id);
            return true;
        };
        let now = Instant::now();
        let due = now + signals::fallback(TICK).min(RECHECK);
        if let Some(watch) = self.0.get_mut(&candidate.id)
            && watch.attempt == candidate.attempt
            && watch.lease == candidate.lease
            && watch.inference == inference
        {
            let signalled = watch.changed().now_or_never().is_some();
            if !signalled
                && !candidate.urgent
                && watch.revision == candidate.revision
                && watch.due > now
            {
                return false;
            }
            watch.revision = candidate.revision;
            watch.due = due;
            watch.needs_slot = false;
        } else {
            self.0.insert(
                candidate.id,
                Watch {
                    attempt: candidate.attempt,
                    lease: candidate.lease,
                    inference,
                    revision: candidate.revision,
                    control: Control::subscribe(pool, candidate.id),
                    result: Changes::new(inference),
                    due,
                    needs_slot: false,
                },
            );
        }
        true
    }

    pub(super) async fn changed(&mut self) {
        let now = Instant::now();
        let mut updates = FuturesUnordered::new();
        for watch in self.0.values_mut() {
            if watch.due <= now {
                continue;
            }
            updates.push(async move {
                watch.changed().await;
                watch.due = Instant::now();
            });
        }
        if updates.next().await.is_none() {
            std::future::pending::<()>().await;
        }
    }

    pub(super) fn schedule(&self, clock: &mut signals::Clock) {
        if let Some(next) = self.0.values().map(|watch| watch.due).min() {
            clock.after(next.saturating_duration_since(Instant::now()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unrelated_scans_leave_live_owners_asleep_but_replacements_and_renewals_run() {
        let pool = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
        let candidate = || Candidate {
            id: Uuid::new_v4(),
            external: false,
            expired: false,
            retired: false,
            plan: false,
            lease: Uuid::new_v4(),
            attempt: Uuid::new_v4(),
            inference: Some(Uuid::new_v4()),
            revision: 1,
            urgent: false,
        };
        let mut a = candidate();
        let b = candidate();
        let mut active = Active::default();
        assert!(active.ready(&pool, &a));
        assert!(active.ready(&pool, &b));
        assert!(!active.ready(&pool, &a));
        assert!(!active.ready(&pool, &b));
        active.needs_slot(a.id);
        assert!(!active.ready(&pool, &a));
        active.slot_available();
        assert!(active.ready(&pool, &a));
        assert!(!active.ready(&pool, &b));
        let crate::core::websocket::Wakeup::Observer(observe, _) =
            crate::app::work::control_wakeup()
        else {
            unreachable!()
        };
        observe(
            &pool,
            Some(("task.update", &serde_json::json!({"id": a.id}))),
        );
        assert!(active.changed().now_or_never().is_some());
        assert!(active.ready(&pool, &a));
        assert!(!active.ready(&pool, &b));
        a.lease = Uuid::new_v4();
        assert!(active.ready(&pool, &a));
        a.inference = Some(Uuid::new_v4());
        assert!(active.ready(&pool, &a));
        a.revision += 1;
        assert!(active.ready(&pool, &a));
        assert!(!active.ready(&pool, &a));
        a.urgent = true;
        assert!(active.ready(&pool, &a));
        active.retain(&[]);
        assert!(active.0.is_empty());
        assert!(active.ready(&pool, &b));
    }
}
