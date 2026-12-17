//! Reconcile already committed Work. Decision routes through LLM's durable
//! queue; this transaction never invokes a provider.
use chrono::{DateTime, Utc};
use sqlx::{Acquire, FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{calendar, cycles, judgement};
use crate::core::events::{self, Fact};
use crate::{
    app::{
        llm::profile_selection::goal_decision_declared,
        work::{goal_outcome::load_terminal, release_goal_judgement_for_terminal_work},
    },
    core::{params::crypto::Encryption, user::lock_account_sharing},
};

const LIMIT: i64 = 16;
pub(super) type Cursor = Option<(DateTime<Utc>, Uuid)>;

#[derive(FromRow)]
struct Candidate {
    goal: Uuid,
    cycle: Uuid,
    work: Uuid,
    work_revision: i32,
    work_updated_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct LockedGoal {
    agent_id: i32,
    status: String,
    is_weekly_retrospective: bool,
}

#[derive(FromRow)]
struct LockedCycle {
    work_finished_at: Option<DateTime<Utc>>,
    work_cost: f64,
    status: String,
    relational: bool,
    error: Option<String>,
    lease_token: Option<Uuid>,
    lease_owner: Option<String>,
    judge_attempt_count: i32,
    retry_open: bool,
}

#[derive(Debug, Eq, PartialEq)]
enum Transition {
    Unchanged,
    Changed(Vec<Fact>),
}

async fn candidates(pool: &PgPool, cursor: Cursor) -> Result<Vec<Candidate>, sqlx::Error> {
    sqlx::query_as(
        "SELECT g.id AS goal,c.id AS cycle,w.id AS work,w.revision AS work_revision,
                w.updated_at AS work_updated_at
         FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id
         JOIN public.work w ON w.id=c.work_id AND w.goal_id=g.id
         WHERE g.deleted_at IS NULL AND c.verdict IS NULL AND c.status IN ('RUNNING','JUDGING')
           AND (c.lease_token IS NULL OR c.lease_expires_at<=statement_timestamp() OR c.lease_owner IN ($4,$5))
           AND w.deleted_at IS NULL AND w.status IN ('SUCCESS','ERROR')
           AND w.lease_token IS NULL AND NOT w.cancel_requested
           AND ($1::timestamptz IS NULL OR (w.updated_at,c.id)>($1,$2))
         ORDER BY w.updated_at,c.id LIMIT $3",
    )
    .bind(cursor.map(|(at, _)| at))
    .bind(cursor.map(|(_, cycle)| cycle))
    .bind(LIMIT)
    .bind(judgement::ACTIVE_OWNER)
    .bind(judgement::NO_CALL_OWNER)
    .fetch_all(pool)
    .await
}

async fn reconcile(
    tx: &mut Transaction<'_, Postgres>,
    candidate: &Candidate,
    runtime: Option<&judgement::Runtime<'_>>,
) -> Result<Transition, sqlx::Error> {
    if runtime.is_some() {
        lock_account_sharing(tx).await?;
    }
    // Work publishes first. Goal owns its own lock, then takes the exact
    // cycle and Work in the same order used by force stop and plan admission.
    let Some(goal) = sqlx::query_as::<_, LockedGoal>(
        "SELECT agent_id,status::text,is_weekly_retrospective FROM public.goals
         WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE SKIP LOCKED",
    )
    .bind(candidate.goal)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Transition::Unchanged);
    };
    let Some(cycle) = sqlx::query_as::<_, LockedCycle>(
        "SELECT work_finished_at,work_cost,status::text,trigger_kind='RELATIONAL' AS relational,
                error,lease_token,lease_owner,judge_attempt_count,
                coalesce(lease_expires_at<=statement_timestamp(),true) AS retry_open
         FROM public.goal_cycles
         WHERE id=$1 AND goal_id=$2 AND work_id=$3 AND verdict IS NULL
           AND status IN ('RUNNING','JUDGING') AND
           (lease_token IS NULL OR lease_expires_at<=statement_timestamp() OR lease_owner IN ($4,$5))
         FOR NO KEY UPDATE",
    ).bind(candidate.cycle).bind(candidate.goal).bind(candidate.work)
        .bind(judgement::ACTIVE_OWNER).bind(judgement::NO_CALL_OWNER)
        .fetch_optional(&mut **tx).await? else {
        return Ok(Transition::Unchanged);
    };
    let Some(work) = load_terminal(tx, candidate.goal, candidate.cycle, candidate.work).await?
    else {
        return Ok(Transition::Unchanged);
    };
    if work.revision != candidate.work_revision {
        return Ok(Transition::Unchanged);
    }
    if cycle.lease_owner.as_deref() == Some(judgement::ACTIVE_OWNER) {
        let (Some(runtime), Some(id)) = (runtime, cycle.lease_token) else {
            return Ok(Transition::Unchanged);
        };
        let result = judgement::poll(
            tx,
            runtime.pool,
            judgement::Source {
                goal: candidate.goal,
                cycle: candidate.cycle,
                work: candidate.work,
                outcome: &work,
            },
            id,
            cycle.relational,
            cycle.retry_open,
        )
        .await?;
        return Ok(match result {
            judgement::Poll::Waiting => Transition::Unchanged,
            judgement::Poll::Observed => Transition::Changed(Vec::new()),
            judgement::Poll::Decided { stop, failure } => {
                let mut facts = cycles::decision_facts(stop, false);
                if failure {
                    facts.push(Fact::GoalCycleJudgementFailed);
                }
                if stop {
                    facts.push(Fact::GoalCompleted);
                }
                Transition::Changed(facts)
            }
        });
    }

    let stopped = goal.status == "COMPLETED";
    let (needs_judge, profile_error) = if stopped || goal.is_weekly_retrospective {
        (false, None)
    } else {
        let mut profile = tx.begin().await?;
        match goal_decision_declared(&mut profile, goal.agent_id).await {
            Ok(declared) => {
                profile.commit().await?;
                (declared, None)
            }
            Err(_) => {
                profile.rollback().await?;
                (
                    true,
                    Some("The Goal decision profile could not be resolved."),
                )
            }
        }
    };
    if needs_judge {
        let unchanged = cycle.status == "JUDGING"
            && cycle.work_finished_at == Some(work.finished_at)
            && cycle.work_cost == work.cost
            && (cycle.error.as_deref() == profile_error
                || matches!(
                    cycle.lease_owner.as_deref(),
                    Some(judgement::OBSERVED_OWNER | judgement::NO_CALL_OWNER)
                ));
        if !unchanged {
            sqlx::query(
                "UPDATE public.goal_cycles SET status='JUDGING',
                work_finished_at=$2,work_cost=$3,error=$4,updated_at=clock_timestamp()
                WHERE id=$1",
            )
            .bind(candidate.cycle)
            .bind(work.finished_at)
            .bind(work.cost)
            .bind(profile_error)
            .execute(&mut **tx)
            .await?;
            crate::app::memory::stage_goal_projections(tx, &[candidate.goal]).await?;
        }
        let mut reserved = false;
        if profile_error.is_none()
            && let Some(runtime) = runtime
        {
            let observed = cycle.lease_token.filter(|_| {
                matches!(
                    cycle.lease_owner.as_deref(),
                    Some(judgement::OBSERVED_OWNER | judgement::NO_CALL_OWNER)
                )
            });
            reserved = judgement::reserve(
                tx,
                runtime,
                judgement::Source {
                    goal: candidate.goal,
                    cycle: candidate.cycle,
                    work: candidate.work,
                    outcome: &work,
                },
                judgement::Previous {
                    id: observed,
                    attempt: cycle.judge_attempt_count,
                    retry_without_call: cycle.lease_owner.as_deref()
                        == Some(judgement::NO_CALL_OWNER)
                        && cycle.retry_open,
                },
            )
            .await?;
        }
        return Ok(if unchanged && !reserved {
            Transition::Unchanged
        } else {
            let mut facts = Vec::new();
            if cycle.work_finished_at.is_none() {
                facts.push(Fact::GoalCycleExecutionFinished);
            }
            if cycle.status != "JUDGING" {
                facts.push(Fact::GoalCycleJudging);
            }
            Transition::Changed(facts)
        });
    }

    let Some(cost) =
        release_goal_judgement_for_terminal_work(tx, candidate.work, work.revision).await?
    else {
        return Ok(Transition::Unchanged);
    };
    let reason = if stopped {
        "The Goal was stopped manually before post-work evaluation."
    } else if goal.status == "PAUSED" {
        "The Goal remains paused by its existing control state."
    } else if goal.is_weekly_retrospective {
        "The self-learning Goal continues on its existing schedule."
    } else {
        "Monitoring is disabled; continue scheduled work."
    };
    sqlx::query(
        "UPDATE public.goal_cycles SET status='DECIDED',
            verdict=CASE WHEN $2 THEN 'STOP'::goalverdict ELSE 'CONTINUE'::goalverdict END,
            reason=$3,work_finished_at=$4,work_cost=$5,
            continuation_context=CASE WHEN $2 THEN continuation_context ELSE $6 END,
            progress_changed=NULL,progress_summary=NULL,evidence='[]'::jsonb,
            judge_llm_id=NULL,judge_finished_at=clock_timestamp(),error=NULL,
            lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,updated_at=clock_timestamp()
         WHERE id=$1",
    )
    .bind(candidate.cycle)
    .bind(stopped)
    .bind(reason)
    .bind(work.finished_at)
    .bind(cost)
    .bind(work.context)
    .execute(&mut **tx)
    .await?;
    if !stopped {
        sqlx::query(
            "UPDATE public.goals SET last_error=NULL,completed_at=NULL,
                next_cycle_at=CASE WHEN $2 THEN next_cycle_at WHEN cycle_delay_seconds IS NOT NULL
                    THEN $3::timestamptz+greatest(0,cycle_delay_seconds)*interval '1 second' END,
                updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1",
        )
        .bind(candidate.goal)
        .bind(cycle.relational)
        .bind(work.finished_at)
        .execute(&mut **tx)
        .await?;
    }
    calendar::sync_plan(tx, candidate.goal, goal.status == "ACTIVE").await?;
    cycles::enqueue_children(tx, candidate.goal, candidate.cycle).await?;
    crate::app::memory::stage_goal_projections(tx, &[candidate.goal]).await?;
    Ok(Transition::Changed(cycles::decision_facts(stopped, cycle.work_finished_at.is_none())))
}

pub(super) async fn advance(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    cursor: &mut Cursor,
) -> Result<(), sqlx::Error> {
    let ready = candidates(pool, *cursor).await?;
    let wrap = ready.len() < LIMIT as usize;
    for candidate in ready {
        *cursor = Some((candidate.work_updated_at, candidate.cycle));
        let mut tx = pool.begin().await?;
        let runtime = encryption.map(|encryption| judgement::Runtime { pool, encryption });
        match reconcile(&mut tx, &candidate, runtime.as_ref()).await? {
            Transition::Unchanged => tx.rollback().await?,
            Transition::Changed(facts) => events::commit(tx, facts).await?,
        }
    }
    if wrap {
        *cursor = None;
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests;
