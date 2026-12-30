//! Candidate and judgment publication share the run lock with cancellation and
//! lease takeover. A lost lease discards the detached result before any write.
use super::{CaseEvaluation, RunClaim};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[cfg(test)]
#[path = "../tests/worker/publication/mod.rs"]
mod tests;

async fn lock_owned_run(
    pool: &PgPool,
    run: Uuid,
    token: Uuid,
) -> Result<Option<Transaction<'static, Postgres>>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Expiration allows takeover. Only a replacement token fences publication.
    let owned = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.lab_evaluation_runs
         WHERE id=$1 AND lease_token=$2 AND status='running' AND deleted_at IS NULL
         FOR UPDATE",
    )
    .bind(run)
    .bind(token)
    .fetch_optional(&mut *tx)
    .await?;
    if owned.is_none() {
        tx.rollback().await?;
        return Ok(None);
    }
    Ok(Some(tx))
}

/// Called with the run locked, including from the claim path when cancellation
/// or the budget stops execution before a new token is allocated.
pub(super) async fn finish_run(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    stop: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(include_str!("publication/finish.sql"))
        .bind(id)
        .bind(stop)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(super) async fn finish_owned_run(
    pool: &PgPool,
    run_id: Uuid,
    token: Uuid,
) -> Result<(), sqlx::Error> {
    let Some(mut tx) = lock_owned_run(pool, run_id, token).await? else {
        return Ok(());
    };
    finish_run(&mut tx, run_id, None).await?;
    tx.commit().await
}

pub(super) async fn publish_case(
    pool: &PgPool,
    run_id: Uuid,
    token: Uuid,
    evaluation: CaseEvaluation,
) -> Result<(), sqlx::Error> {
    let Some(mut tx) = lock_owned_run(pool, run_id, token).await? else {
        return Ok(());
    };
    let cancelled: bool = sqlx::query_scalar(include_str!("publication/candidate.sql"))
        .bind(run_id)
        .bind(evaluation.case_id)
        .bind(evaluation.case_snapshot)
        .bind(evaluation.actual_output)
        .bind(evaluation.score_details)
        .bind(evaluation.judge_output)
        .bind(evaluation.score_percent)
        .bind(evaluation.structured_score_percent)
        .bind(evaluation.cost)
        .bind(evaluation.duration)
        .bind(evaluation.error)
        .fetch_one(&mut *tx)
        .await?;
    if cancelled {
        finish_run(&mut tx, run_id, None).await?;
    }
    tx.commit().await
}

pub(super) async fn publish_judgment(
    pool: &PgPool,
    work: &RunClaim,
    evaluation: CaseEvaluation,
) -> Result<(), sqlx::Error> {
    let Some(mut tx) = lock_owned_run(pool, work.run_id, work.token).await? else {
        return Ok(());
    };
    let (Some(campaign), Some(result)) = (work.campaign_id, work.result_id) else {
        return Err(sqlx::Error::Protocol(
            "Judgment publication requires a campaign and candidate result".into(),
        ));
    };
    let finished: bool = sqlx::query_scalar(include_str!("publication/judgment.sql"))
        .bind(work.run_id)
        .bind(campaign)
        .bind(result)
        .bind(evaluation.score_details)
        .bind(evaluation.judge_output)
        .bind(evaluation.score_percent)
        .bind(evaluation.cost)
        .bind(evaluation.duration)
        .bind(evaluation.error)
        .fetch_one(&mut *tx)
        .await?;
    if finished {
        finish_run(&mut tx, work.run_id, None).await?;
    }
    tx.commit().await
}
