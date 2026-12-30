//! A Process-backed Goal cycle never falls back to Work or to the LLM judge.
use super::{calendar, commands::LockedGoal, cycles};
use crate::app::{
    llm::model_admission::contact_budget_blocked,
    memory,
    process::scheduled_admission::{Error, admit_goal},
};
use chrono::{DateTime, Utc};
use sqlx::{Acquire, FromRow, PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

#[cfg(test)]
#[path = "tests/process/mod.rs"]
pub(super) mod tests;

#[derive(Debug)]
pub(super) enum Admission {
    Started(Uuid, String),
    Deferred,
    Unavailable,
}

pub(super) async fn stage(
    tx: &mut Transaction<'_, Postgres>,
    goal: &LockedGoal,
    cycle: Uuid,
) -> Result<Admission, sqlx::Error> {
    let Some(definition) = goal.process_definition_id else {
        return Ok(Admission::Unavailable);
    };
    let user = goal.requester_user_id.or_else(|| {
        if goal.referrer_type.as_deref() == Some("AGENT") {
            goal.created_by
        } else {
            None
        }
    });
    if let Some(user) = user
        && contact_budget_blocked(tx, user)
            .await
            .map_err(|error| sqlx::Error::Protocol(format!("Goal budget check failed: {error}")))?
    {
        return Ok(Admission::Deferred);
    }
    let mut nested = tx.begin().await?;
    match admit_goal(
        &mut nested,
        goal.agent_id,
        definition,
        cycle,
        goal.requester_user_id,
    )
    .await
    {
        Ok((id, engine)) => {
            nested.commit().await?;
            Ok(Admission::Started(id, engine))
        }
        Err(Error::Unavailable | Error::Unsupported) => {
            nested.rollback().await?;
            Ok(Admission::Unavailable)
        }
        Err(Error::Storage(error)) => Err(error),
    }
}

/// Check the durable admission before n8n delivery, independently of HTTP user grants.
pub(crate) async fn owns_run(
    db: &mut PgConnection,
    agent: i32,
    run: Uuid,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Uuid>(
        "SELECT c.id FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         WHERE g.agent_id=$1 AND c.process_run_reference=$2 AND c.process_run_engine='n8n'
           AND c.status='RUNNING' AND c.work_id IS NULL AND g.deleted_at IS NULL
         FOR SHARE OF g,c,a",
    )
    .bind(agent)
    .bind(run)
    .fetch_optional(db)
    .await?
    .is_some())
}

#[derive(FromRow)]
struct Ended {
    goal: Uuid,
    cycle: Uuid,
    goal_status: String,
    relational: bool,
    outcome: Option<String>,
    finished_at: DateTime<Utc>,
}

pub(super) async fn finish(pool: &PgPool) -> Result<(), sqlx::Error> {
    finish_one(pool, None).await.map(|_| ())
}

async fn finish_one(pool: &PgPool, selected: Option<Uuid>) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Only operational outcome fields are needed. Missing or detached references
    // must not stall the queue or expose another agent's result.
    let Some(row) = sqlx::query_as::<_, Ended>(
        "SELECT g.id AS goal,c.id AS cycle,g.status::text AS goal_status,
                c.trigger_kind='RELATIONAL' AS relational,r.status::text AS outcome,
                coalesce(r.finished_at,statement_timestamp()) AS finished_at
           FROM public.goals g JOIN public.goal_cycles c ON c.goal_id=g.id
           LEFT JOIN public.process_runs r ON r.id=c.process_run_reference
             AND r.launcher_agent_id=g.agent_id AND r.deleted_at IS NULL
          WHERE c.status='RUNNING' AND c.verdict IS NULL AND c.work_id IS NULL
             AND c.process_run_reference IS NOT NULL AND g.deleted_at IS NULL
             AND ($1::uuid IS NULL OR g.id=$1)
             AND (r.id IS NULL OR r.status IN ('success','error','cancelled'))
          ORDER BY c.created_at,c.id LIMIT 1 FOR NO KEY UPDATE OF g,c SKIP LOCKED",
    )
    .bind(selected)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    let stopped = row.goal_status == "COMPLETED";
    let error = match row.outcome.as_deref() {
        Some("success") => None,
        Some("error") => Some("The process execution failed."),
        Some("cancelled") => Some("The process execution was cancelled."),
        _ => Some("The process execution is unavailable."),
    };
    sqlx::query(
        "UPDATE public.goal_cycles SET status='DECIDED',
          verdict=CASE WHEN $2 THEN 'STOP'::goalverdict ELSE 'CONTINUE'::goalverdict END,
          process_finished_at=$3,error=$4,updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(row.cycle)
    .bind(stopped)
    .bind(row.finished_at)
    .bind(error)
    .execute(&mut *tx)
    .await?;
    if !stopped {
        sqlx::query(
            "UPDATE public.goals SET last_error=$2,
            next_cycle_at=CASE WHEN NOT $3 AND cycle_delay_seconds IS NOT NULL
              THEN $4::timestamptz+greatest(0,cycle_delay_seconds)*interval '1 second'
              ELSE next_cycle_at END,revision=revision+1,updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(row.goal)
        .bind(error)
        .bind(row.relational)
        .bind(row.finished_at)
        .execute(&mut *tx)
        .await?;
    }
    cycles::enqueue_children(&mut tx, row.goal, row.cycle).await?;
    calendar::sync_plan(&mut tx, row.goal, row.goal_status == "ACTIVE").await?;
    memory::stage_goal_projections(&mut tx, &[row.goal]).await?;
    crate::core::websocket::notify(
        &mut tx,
        "goal.update",
        None,
        serde_json::json!({"id": row.goal}),
    )
    .await?;
    // Missing references allow reconciliation but do not prove execution.
    let facts = cycles::decision_facts(stopped, row.outcome.is_some());
    crate::core::events::commit(tx, facts).await?;
    Ok(true)
}
