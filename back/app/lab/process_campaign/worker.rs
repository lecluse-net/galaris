//! Each transition and the corresponding Process
//! admission share a transaction. The row lock disappears on interruption.
use super::*;
use crate::app::process;
use sqlx::{Acquire, PgPool};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const CADENCE: Duration = Duration::from_secs(1);
const BATCH_SIZE: usize = 50;

// Hold only the IDs that can make progress. Waiting cases are durable
// references to Process runs. A terminal notice triggers fresh discovery.
#[derive(Default)]
struct CampaignBatch {
    ready: Vec<Uuid>,
    cursor: Option<Uuid>,
    waiting: bool,
    revisit: bool,
}

impl CampaignBatch {
    async fn discover(&mut self, pool: &PgPool) -> Result<(), sqlx::Error> {
        // Sweep every page once, even if the first page is blocked. Do
        // not wrap to page one every second when everyone is waiting.
        let mut rows = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM lab_process_campaigns
             WHERE owner_user_id IS NOT NULL AND deleted_at IS NULL
               AND status IN ('running','cancelling') AND (lease_until IS NULL OR lease_until<now())
               AND ($1::uuid IS NULL OR id>$1)
             ORDER BY id LIMIT $2",
        )
        .bind(self.cursor)
        .bind((BATCH_SIZE + 1) as i64)
        .fetch_all(pool)
        .await?;
        if self.cursor.is_none() {
            self.waiting = false;
            self.revisit = false;
        }
        self.cursor = rows.get(BATCH_SIZE - 1).copied().filter(|_| rows.len() > BATCH_SIZE);
        rows.truncate(BATCH_SIZE);
        self.ready = rows;
        Ok(())
    }

    async fn advance(&mut self, pool: &PgPool) {
        let mut index = 0;
        while index < self.ready.len() {
            match step_locked(pool, self.ready[index]).await {
                Ok(Progress::Runnable) => index += 1,
                Ok(progress) => {
                    self.waiting |= matches!(progress, Progress::Waiting);
                    self.revisit |= matches!(progress, Progress::Skipped);
                    self.ready.swap_remove(index);
                }
                Err(_) => {
                    tracing::warn!("Lab campaign case awaits retry");
                    index += 1;
                }
            }
        }
        // Older pages can release their IDs once we remember to revisit
        // any runnable work, contention or arrivals on those pages.
        self.revisit |= self.cursor.is_some() && !self.ready.is_empty();
    }
}

pub(in crate::app::lab) async fn serve(
    pool: &PgPool,
    shutdown: CancellationToken,
    schedule: crate::app::lab::scheduler::Schedule,
) {
    let mut results = crate::app::signals::PROCESS_RESULT.clock(CADENCE);
    results.tick().await;
    let mut batch = CampaignBatch::default();
    let mut discovery = Instant::now();
    loop {
        let started = Instant::now();
        let tick = async {
            if started >= discovery {
                discovery = started + crate::app::signals::fallback(CADENCE);
                if batch.discover(pool).await.is_err() {
                    tracing::warn!("Lab campaign scan awaits retry");
                    discovery = started + CADENCE;
                    return;
                }
            }
            batch.advance(pool).await;
        };
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = tick => {}
        }
        let next = started + CADENCE;
        let more = batch.cursor.is_some() || batch.revisit;
        if more {
            discovery = next;
        }
        // A disconnected listener falls back to timed discovery.
        let busy = !batch.ready.is_empty() || more;
        let due = if busy { next } else { discovery };
        let signalled = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = schedule.changed() => true,
            _ = results.tick(), if batch.waiting => true,
            _ = tokio::time::sleep_until(due) => false,
        };
        if signalled {
            discovery = Instant::now();
            batch.revisit |= batch.cursor.is_some();
        }
        // Keep the admission cadence and coalesce arrivals during a batch.
        if (busy || batch.waiting) && Instant::now() < next {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = tokio::time::sleep_until(next) => {}
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Progress {
    Runnable,
    Waiting,
    Skipped,
    Finished,
}

#[derive(sqlx::FromRow)]
struct Campaign {
    id: Uuid,
    owner_user_id: i32,
    role_id: Option<i32>,
    owner_agent_id: i32,
    process_code: String,
    simulation: bool,
    delegated: bool,
    status: String,
}

#[cfg(test)]
pub(crate) async fn step(pool: &PgPool, id: Uuid) -> Result<(), ApiError> {
    step_locked(pool, id).await.map(|_| ())
}

async fn step_locked(pool: &PgPool, id: Uuid) -> Result<Progress, ApiError> {
    let mut tx = pool.begin().await?;
    let Some(campaign) = sqlx::query_as::<_, Campaign>(
        "SELECT id,owner_user_id,owner_agent_id,process_code,status,
          coalesce(execution_profile->>'delegated'='true',false) AS delegated,
          (execution_profile->>'http_role_id')::integer AS role_id,
          coalesce(execution_profile->>'mode'='simulation',false) AS simulation
         FROM lab_process_campaigns WHERE id=$1 AND deleted_at IS NULL AND owner_user_id IS NOT NULL
           AND status IN ('running','cancelling') AND (lease_until IS NULL OR lease_until<now())
         FOR UPDATE SKIP LOCKED",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        // A concurrent claim or cancellation may roll back. Reconcile
        // once at the normal cadence before letting an empty queue sleep.
        return Ok(Progress::Skipped);
    };
    let mut savepoint = tx.begin().await?;
    let outcome = match Box::pin(advance(&mut savepoint, &campaign)).await {
        Ok(progress) => {
            savepoint.commit().await?;
            if progress == Progress::Runnable {
                let active = sqlx::query_scalar::<_, bool>(
                    "UPDATE lab_process_campaigns SET
                     status=CASE WHEN EXISTS (SELECT FROM lab_process_cases WHERE campaign_id=$1
                         AND deleted_at IS NULL AND status IN ('queued','running')) THEN status
                         ELSE 'completed' END,
                     lease_token=NULL,lease_until=NULL,updated_at=clock_timestamp(),updated_by=$2
                     WHERE id=$1 RETURNING status='running'",
                )
                .bind(id)
                .bind(campaign.owner_user_id)
                .fetch_one(&mut *tx)
                .await?;
                if active { Progress::Runnable } else { Progress::Finished }
            } else {
                // Pending evidence has no durable change. Cancellation
                // already settled both the cases and campaign atomically.
                progress
            }
        }
        Err(error)
            if error.status().is_client_error()
                && error.status() != StatusCode::TOO_MANY_REQUESTS =>
        {
            savepoint.rollback().await?;
            // Losing access after admission must never imply that the Process stopped.
            sqlx::query(
                "UPDATE lab_process_cases SET
               status=CASE WHEN run_id IS NULL THEN 'error' ELSE status END,
               evidence=$2,updated_at=now(),updated_by=$3 WHERE campaign_id=$1
               AND deleted_at IS NULL AND status IN ('queued','running')",
            )
            .bind(id)
            .bind(json!({"error":error.status().canonical_reason().unwrap_or("Case rejected")}))
            .bind(campaign.owner_user_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE lab_process_campaigns SET status='failed',
              lease_token=NULL,lease_until=NULL,updated_at=now(),updated_by=$2 WHERE id=$1",
            )
            .bind(id)
            .bind(campaign.owner_user_id)
            .execute(&mut *tx)
            .await?;
            Progress::Finished
        }
        Err(error) => return Err(error),
    };
    tx.commit().await?;
    Ok(outcome)
}

pub(super) async fn operator(
    tx: &mut Transaction<'_, Postgres>,
    owner: i32,
    role_id: Option<i32>,
) -> Result<Actor, ApiError> {
    Ok(Actor {
        user: crate::core::user::profile(&mut **tx, owner).await?,
        role_id,
        web_session: false,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    })
}

async fn advance(tx: &mut Transaction<'_, Postgres>, campaign: &Campaign) -> Result<Progress, ApiError> {
    let owner = campaign.owner_user_id;
    let grants = authorize::lock_granted_codes_in(
        tx,
        owner,
        campaign.role_id,
        &["PROCESS_EVALUATION_EDIT", "PROCESS_LAUNCH", "PROCESS_ADMIN", "AGENT_MANAGE_ALL"],
    )
    .await?;
    if !grants.contains("PROCESS_EVALUATION_EDIT")
        || !(grants.contains("PROCESS_LAUNCH") || grants.contains("PROCESS_ADMIN"))
        || !crate::app::agent::lock_managed(
            tx, campaign.owner_agent_id, owner, grants.contains("AGENT_MANAGE_ALL"),
        )
        .await?
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Campaign access denied"));
    }
    let actor = operator(tx, owner, campaign.role_id).await?;
    let agent = campaign.owner_agent_id;
    if campaign.status == "cancelling" {
        Box::pin(cancel_local(tx, &actor, campaign.id, agent, "cancelling", false)).await?;
        return Ok(Progress::Finished);
    }
    // A waiting run must not mask a later ready case. Fetch only the
    // comparison value for an admitted run, never its original payload.
    static NEXT_CASE: LazyLock<String> = LazyLock::new(|| format!(
        "SELECT id,run_id,CASE WHEN run_id IS NULL THEN to_jsonb(c)
                              ELSE jsonb_build_object('expected',expected) END
         FROM lab_process_cases c WHERE campaign_id=$1
           AND deleted_at IS NULL AND status IN ('queued','running')
         ORDER BY (run_id IS NULL OR coalesce(
                     (SELECT true FROM ({}) terminal WHERE terminal.id=c.run_id),false)) DESC,
                  updated_at NULLS FIRST,position LIMIT 1 FOR UPDATE OF c",
        process::TERMINAL_RUN_IDS,
    ));
    let row: Option<(Uuid, Option<Uuid>, Value)> = sqlx::query_as(NEXT_CASE.as_str())
        .bind(campaign.id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some((id, run, case)) = row else {
        return Ok(Progress::Runnable);
    };
    let code = &campaign.process_code;
    if campaign.delegated && run.is_none() {
        start::delegated::target(tx, agent, code).await?;
    }
    let (state, run, evidence) = if let Some(run) = run {
        let mut receipt = Box::pin(process::lab_run_evidence(tx, &actor, agent, run)).await?;
        if matches!(
            receipt["status"].as_str(),
            Some("success" | "error" | "cancelled")
        ) {
            receipt["exact_check"] = if case["expected"].is_null() {
                Value::Null
            } else {
                json!(receipt["output"] == case["expected"])
            };
            (
                receipt["status"].as_str().unwrap().to_owned(),
                Some(run),
                receipt,
            )
        } else {
            return Ok(Progress::Waiting);
        }
    } else if campaign.simulation {
        let receipt = Box::pin(process::simulate_lab_case(
            tx, &actor, code, &case, campaign.delegated.then_some(agent),
        )).await?;
        let Some(status @ ("success" | "error")) = receipt["status"].as_str() else {
            return Err(ApiError::internal());
        };
        (status.to_owned(), None, receipt)
    } else {
        let run = Box::pin(process::launch_lab_case(tx, &actor, agent, code, &case)).await?;
        ("running".to_owned(), Some(run), json!({}))
    };
    sqlx::query(
        "UPDATE lab_process_cases SET status=$2,run_id=$3,evidence=$4,
         updated_at=clock_timestamp(),updated_by=$5 WHERE id=$1",
    )
    .bind(id)
    .bind(state)
    .bind(run)
    .bind(evidence)
    .bind(owner)
    .execute(&mut **tx)
    .await?;
    Ok(Progress::Runnable)
}
