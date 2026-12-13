//! One scheduler tick owns at most one candidate or judgment. The lease spans
//! inference, but no database transaction or row lock spans the provider call.
use crate::core::http::AppState;
use serde_json::Value;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

mod access;
pub(super) mod candidate;
mod claims;
pub(crate) mod inference;
pub(super) mod interactive;
pub(super) use interactive::{analyze_run, analyze_work, expected, generate, generate_process};
mod judge;
mod publication;
mod scoring;
#[cfg(test)]
pub(crate) mod tests;

const LEASE_SECONDS: i32 = 900;
const HEARTBEAT: Duration = Duration::from_secs(30);

/// Standalone only. The coexistence server leaves scheduling to Python.
pub(crate) async fn serve(state: AppState, shutdown: tokio_util::sync::CancellationToken) {
    tokio::join!(
        super::process_campaign::worker::serve(&state.pool, shutdown.clone()),
        serve_evaluations(state.clone(), shutdown)
    );
}

async fn serve_evaluations(state: AppState, shutdown: tokio_util::sync::CancellationToken) {
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = ticks.tick() => {}
        }
        // Shutdown drops the heartbeat too. The next owner can resume from
        // the last published case after expiry of the current lease.
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = process_runs(&state) => {
                if let Err(error) = result {
                    let code = error.as_database_error().and_then(|error| error.code());
                    tracing::warn!(sqlstate = code.as_deref().unwrap_or("unavailable"), "Lab evaluation awaits retry");
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
struct RunClaim {
    interactive: Option<interactive::Request>,
    run_id: Uuid,
    token: Uuid,
    mechanism: String,
    llm_id: Option<i32>,
    judge_llm_id: Option<i32>,
    created_by: Option<i32>,
    configuration_snapshot: Value,
    case_snapshot: Option<Value>,
    phase: String,
    campaign_id: Option<Uuid>,
    result_id: Option<Uuid>,
    actual_output: Option<Value>,
    candidate_error: Option<String>,
    judgment_configuration: Option<Value>,
    candidate_checks: Option<Value>,
    llm_snapshot: Option<Value>,
}

#[derive(Clone, Debug, Default)]
struct ClaimResult {
    processed: usize,
    work: Option<RunClaim>,
}

#[derive(Clone, Debug, Default)]
struct CaseEvaluation {
    case_id: Uuid,
    case_snapshot: Value,
    actual_output: Option<Value>,
    score_details: Value,
    judge_output: Option<Value>,
    score_percent: Option<f64>,
    structured_score_percent: f64,
    cost: f64,
    duration: f64,
    error: Option<String>,
}

/// Hold the active lease through admission only, never during provider I/O.
pub(crate) async fn owns(
    db: &mut sqlx::PgConnection,
    run_id: Uuid,
    token: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM lab_evaluation_runs
         WHERE id=$1 AND lease_token=$2 AND status='running' AND deleted_at IS NULL
           AND NOT cancel_requested AND lease_expires_at>clock_timestamp() FOR SHARE)",
    )
    .bind(run_id)
    .bind(token)
    .fetch_one(db)
    .await
}

async fn renew(pool: &PgPool, work: &RunClaim) -> Result<bool, sqlx::Error> {
    let renewed = sqlx::query(
        "UPDATE lab_evaluation_runs
         SET lease_expires_at=clock_timestamp()+make_interval(secs=>$3::int)
         WHERE id=$1 AND lease_token=$2 AND status='running' AND deleted_at IS NULL",
    )
    .bind(work.run_id)
    .bind(work.token)
    .bind(LEASE_SECONDS)
    .execute(pool)
    .await?;
    Ok(renewed.rows_affected() == 1)
}

async fn keep_lease(pool: &PgPool, work: &RunClaim, interval: Duration) -> Result<(), sqlx::Error> {
    loop {
        tokio::time::sleep(interval).await;
        if !renew(pool, work).await? {
            return Ok(());
        }
    }
}

pub(crate) async fn process_runs(state: &AppState) -> Result<usize, sqlx::Error> {
    process_next(state, None).await
}

// A malformed frozen snapshot cannot be repaired by reclaiming the same item
// after every lease timeout. Fence the failure with the very same owner token.
async fn reject_incomplete(pool: &PgPool, work: &RunClaim) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH closed AS (
             UPDATE lab_evaluation_runs
             SET status=CASE WHEN cancel_requested THEN 'cancelled' ELSE 'failed' END,
                 phase='finished',error='Incomplete Lab claim',finished_at=clock_timestamp(),
                 lease_token=NULL,lease_expires_at=NULL,updated_at=now()
             WHERE id=$1 AND lease_token=$2 AND status='running' AND deleted_at IS NULL
             RETURNING id,status,finished_at
         ) UPDATE lab_judgment_campaigns c
           SET status=closed.status,finished_at=closed.finished_at,updated_at=now()
           FROM closed WHERE c.run_id=closed.id AND c.id=$3 AND c.deleted_at IS NULL
             AND c.status IN ('queued','running')",
    )
    .bind(work.run_id)
    .bind(work.token)
    .bind(work.campaign_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn process_next(state: &AppState, only: Option<Uuid>) -> Result<usize, sqlx::Error> {
    let pool = &state.pool;
    let ClaimResult { processed, work } = claims::claim_next_run(pool, only).await?;
    let Some(work) = work else {
        return Ok(processed);
    };
    let Some(case) = &work.case_snapshot else {
        publication::finish_owned_run(pool, work.run_id, work.token).await?;
        return Ok(processed);
    };
    let judgment = work.phase == "judgment";
    if case["id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .is_none()
        || (judgment && (work.result_id.is_none() || work.campaign_id.is_none()))
    {
        reject_incomplete(pool, &work).await?;
        return Ok(processed);
    }
    let evaluate = async {
        if judgment {
            judge::evaluate_judgment(state, &work).await
        } else {
            candidate::evaluate_claim(state, &work).await
        }
    };
    // Dropping this tick drops its heartbeat, including on shutdown. If another
    // worker has taken over, stop without publishing the stale evaluation.
    let result = tokio::select! {
        result = Box::pin(evaluate) => result,
        renewal = keep_lease(pool,&work,HEARTBEAT) => {
            renewal?;
            return Ok(processed);
        }
    };
    if judgment {
        publication::publish_judgment(pool, &work, result).await?;
    } else {
        publication::publish_case(pool, work.run_id, work.token, result).await?;
    }
    Ok(processed)
}
