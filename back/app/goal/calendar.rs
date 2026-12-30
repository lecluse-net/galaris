//! Goal-owned schedule segments and durable eligibility passages.
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{
    cadence::{Cadence, passage_id},
    commands, manual_run, schedule::Schedule,
};
use crate::core::params::crypto::Encryption;
use crate::core::events::{self, Fact};

const MATERIALIZE_LIMIT: usize = 100;
const CANDIDATE_LIMIT: i64 = 16;

#[derive(FromRow)]
struct Plan {
    title: String,
    config: sqlx::types::Json<Cadence>,
    valid_until: Option<DateTime<Utc>>,
    next_at: Option<DateTime<Utc>>,
}

/// Caller holds Goal, including during creation. Elapsed schedule segments
/// survive transitions, with their original title and next unprocessed instant.
pub(super) async fn sync_plan(
    tx: &mut Transaction<'_, Postgres>,
    goal: Uuid,
    active: bool,
) -> Result<(), sqlx::Error> {
    let (title, raw, now, current, unchanged): (String, Option<Value>, DateTime<Utc>, Option<Uuid>, bool) = sqlx::query_as(
        "SELECT g.title,g.recurrence,statement_timestamp(),p.id,
                coalesce(g.title=p.title AND g.recurrence=p.config,false)
         FROM public.goals g
         LEFT JOIN LATERAL (
             SELECT id,title,config FROM public.goal_calendar_plans
             WHERE goal_id=g.id AND valid_until IS NULL FOR UPDATE
         ) p ON true WHERE g.id=$1",
    )
    .bind(goal)
    .fetch_one(&mut **tx)
    .await?;
    if let Some(id) = current {
        if active && unchanged {
            return Ok(());
        }
        sqlx::query(
            "UPDATE public.goal_calendar_plans SET valid_until=$2,
            next_at=CASE WHEN next_at<$2 THEN next_at END WHERE id=$1",
        )
        .bind(id)
        .bind(now)
        .execute(&mut **tx)
        .await?;
    }
    if let (true, Some(raw)) = (active, raw) {
        let config: Cadence = serde_json::from_value(raw.clone())
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        if !config.valid() {
            return Err(sqlx::Error::Protocol("invalid Goal cadence".into()));
        }
        sqlx::query(
            "INSERT INTO public.goal_calendar_plans(id,goal_id,title,config,valid_from,next_at)
            VALUES($1,$2,$3,$4,$5,$6)",
        )
        .bind(Uuid::new_v4())
        .bind(goal)
        .bind(title)
        .bind(raw)
        .bind(now)
        .bind(config.next(now, true))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn lock_goal(tx: &mut Transaction<'_, Postgres>, goal: Uuid) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.goals WHERE id=$1
        AND deleted_at IS NULL FOR NO KEY UPDATE SKIP LOCKED",
    )
    .bind(goal)
    .fetch_optional(&mut **tx)
    .await?
    .is_some())
}

pub(super) fn expires(config: &Cadence, at: DateTime<Utc>) -> DateTime<Utc> {
    i64::try_from(config.max_lateness_minutes)
        .ok()
        .and_then(TimeDelta::try_minutes)
        .and_then(|delay| at.checked_add_signed(delay))
        .unwrap_or(DateTime::<Utc>::MAX_UTC)
}

pub(super) async fn materialize(pool: &PgPool, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let candidates: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT p.id,p.goal_id FROM public.goal_calendar_plans p
         JOIN public.goals g ON g.id=p.goal_id AND g.deleted_at IS NULL
         WHERE p.next_at <= $1 AND (p.valid_until IS NULL OR p.next_at < p.valid_until)
         ORDER BY p.next_at,p.id LIMIT $2",
    )
    .bind(now)
    .bind(CANDIDATE_LIMIT)
    .fetch_all(pool)
    .await?;
    let mut budget = MATERIALIZE_LIMIT;
    for (id, goal) in candidates {
        if budget == 0 {
            break;
        }
        budget -= materialize_plan(pool, now, id, goal, budget).await?;
    }

    let expired: Vec<Uuid> = sqlx::query_scalar(
        "SELECT o.goal_id FROM public.goal_occurrences o
        JOIN public.goals g ON g.id=o.goal_id AND g.deleted_at IS NULL
        WHERE o.state='waiting' AND o.expires_at<$1
        GROUP BY o.goal_id ORDER BY min(o.expires_at),o.goal_id LIMIT $2",
    )
    .bind(now)
    .bind(CANDIDATE_LIMIT)
    .fetch_all(pool)
    .await?;
    for goal in expired {
        let mut tx = pool.begin().await?;
        if !lock_goal(&mut tx, goal).await? {
            continue;
        }
        let expired = sqlx::query("UPDATE public.goal_occurrences SET state='skipped' WHERE id IN (
            SELECT id FROM public.goal_occurrences WHERE goal_id=$1 AND state='waiting' AND expires_at<$2
            ORDER BY expires_at,id LIMIT 100)")
            .bind(goal).bind(now).execute(&mut *tx).await?;
        events::commit(tx, vec![Fact::GoalOccurrenceSkipped; expired.rows_affected() as usize]).await?;
    }
    Ok(())
}

/// Preserve the original calendar segment and publish only passages actually
/// inserted. A competing scheduler may have advanced the plan since discovery.
async fn materialize_plan(
    pool: &PgPool,
    now: DateTime<Utc>,
    id: Uuid,
    goal: Uuid,
    budget: usize,
) -> Result<usize, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if !lock_goal(&mut tx, goal).await? {
        return Ok(0);
    }
    let Some(mut plan) = sqlx::query_as::<_, Plan>(
        "SELECT title,config,valid_until,next_at
         FROM public.goal_calendar_plans WHERE id=$1 AND goal_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(goal)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(0);
    };
    let config = &plan.config.0;
    if !config.valid() {
        return Ok(0);
    }
    let mut ids = Vec::new();
    let mut scheduled = Vec::new();
    let mut expiries = Vec::new();
    while ids.len() < budget {
        let Some(at) = plan.next_at.filter(|at| *at <= now && plan.valid_until.is_none_or(|end| *at < end)) else {
            break;
        };
        ids.push(passage_id(id, at));
        scheduled.push(at);
        expiries.push(expires(config, at));
        plan.next_at = config
            .next(at, false)
            .filter(|next| plan.valid_until.is_none_or(|end| *next < end));
    }
    if ids.is_empty() {
        return Ok(0);
    }
    let skipped: Vec<bool> = sqlx::query_scalar(
        "WITH added AS (
            INSERT INTO public.goal_occurrences
                (id,goal_id,plan_id,scheduled_at,title,timezone,expires_at,state)
            SELECT id,$1,$2,scheduled,$3,$4,expiry,
                   CASE WHEN expiry<$5 THEN 'skipped' ELSE 'waiting' END
            FROM unnest($6::uuid[],$7::timestamptz[],$8::timestamptz[]) AS batch(id,scheduled,expiry)
            ON CONFLICT (plan_id,scheduled_at) DO NOTHING RETURNING scheduled_at,state
         ), advanced AS (
            UPDATE public.goal_calendar_plans SET next_at=$9 WHERE id=$2
         )
         SELECT state='skipped' FROM added ORDER BY scheduled_at",
    )
    .bind(goal)
    .bind(id)
    .bind(&plan.title)
    .bind(&config.timezone)
    .bind(now)
    .bind(&ids)
    .bind(scheduled)
    .bind(expiries)
    .bind(plan.next_at)
    .fetch_all(&mut *tx)
    .await?;
    let facts = skipped.into_iter().map(|skipped| {
        if skipped { Fact::GoalOccurrenceSkipped } else { Fact::GoalOccurrenceDue }
    }).collect();
    events::commit(tx, facts).await?;
    Ok(ids.len())
}

pub(super) type AdmissionCursor = Option<(DateTime<Utc>, Uuid)>;

/// Retire the obsolete automatic pauses without touching a human pause or
/// a wait for a referrer's answer.
pub(super) async fn recover_pause(pool: &PgPool, only: Option<Uuid>) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(goal) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM goals WHERE status='PAUSED' AND deleted_at IS NULL
          AND pause_reason IN ('BLOCKED','REVIEW_UNAVAILABLE') AND ($1::uuid IS NULL OR id=$1)
          ORDER BY updated_at,id LIMIT 1 FOR UPDATE SKIP LOCKED",
    )
    .bind(only)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    sqlx::query("UPDATE goals SET status='ACTIVE',pause_reason=NULL,
       revision=revision+1,updated_at=clock_timestamp(),
       next_cycle_at=CASE WHEN cycle_delay_seconds IS NULL THEN next_cycle_at ELSE
        coalesce((SELECT work_finished_at FROM goal_cycles WHERE goal_id=$1
            ORDER BY sequence DESC LIMIT 1),clock_timestamp())+cycle_delay_seconds*interval '1 second' END
       WHERE id=$1").bind(goal).execute(&mut *tx).await?;
    sync_plan(&mut tx, goal, true).await?;
    crate::app::memory::stage_goal_projections(&mut tx, &[goal]).await?;
    crate::core::websocket::notify(&mut tx, "goal.update", None, serde_json::json!({"id":goal}))
        .await?;
    tx.commit().await
}

pub(super) async fn advance(
    pool: &PgPool,
    encryption: &Encryption,
    cursor: &mut AdmissionCursor,
    schedule: &Schedule,
) -> Result<(), sqlx::Error> {
    let now = schedule.observed_at;
    if schedule.materialize {
        materialize(pool, now).await?;
    }
    let candidates: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(concat!(
        "WITH pending AS (", include_str!("calendar/due.sql"), ")
         SELECT id,due_at FROM pending g WHERE due_at<=$1
           AND NOT EXISTS(SELECT FROM work w WHERE w.agent_id=g.agent_id AND w.deleted_at IS NULL
             AND w.status IN ('CREATE','DISPATCH','EXEC','PLAN')
             AND (NOT w.paused OR (w.lease_token IS NOT NULL AND w.lease_expires_at>$1)))
           AND ($2::timestamptz IS NULL OR (due_at,g.id)>($2,$3))
         ORDER BY due_at,g.id LIMIT $4",
    ))
    .bind(now)
    .bind(cursor.as_ref().map(|(due, _)| due))
    .bind(cursor.as_ref().map(|(_, goal)| goal))
    .bind(CANDIDATE_LIMIT)
    .fetch_all(pool)
    .await?;
    let wrap = candidates.len() < CANDIDATE_LIMIT as usize;
    for (goal_id, due) in candidates {
        // A page of refused/blocked older Goals cannot starve the next page.
        // The cursor is only for fairness, never for durability.
        *cursor = Some((due, goal_id));
        advance_one(pool, encryption, goal_id).await?;
    }
    if wrap {
        *cursor = None;
    }
    Ok(())
}

pub(super) async fn cycle_requester(
    tx: &mut Transaction<'_, Postgres>,
    goal: &commands::LockedGoal,
) -> Result<Option<i32>, sqlx::Error> {
    if !goal.is_weekly_retrospective {
        return goal.live_requester(tx).await;
    }
    if !goal.review_mode() {
        return Ok(None);
    }
    use crate::app::services::native_capabilities::ReviewOperation;
    match ReviewOperation::cycle_account(tx, goal.agent_id).await {
        Ok(_) => Ok(Some(goal.manager_user_id)),
        Err(crate::app::harness::contracts::InferenceError::Storage) => {
            Err(sqlx::Error::Protocol("Goal review Service unavailable".into()))
        }
        Err(_) => Ok(None),
    }
}

pub(super) async fn advance_one(
    pool: &PgPool,
    encryption: &Encryption,
    goal_id: Uuid,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(goal) = commands::lock_scheduled_target(&mut tx, goal_id).await? else {
        return Ok(());
    };
    if goal.status != "ACTIVE"
        || (goal.is_weekly_retrospective && !goal.review_mode())
        || goal.manual_run_requested_at.is_some()
    {
        return Ok(());
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    if !super::windows::allowed(&mut tx, &goal, now).await? {
        return Ok(());
    }
    let Some(requester) = cycle_requester(&mut tx, &goal).await? else {
        return Ok(());
    };
    let occurrence = if goal.recurrence.is_some() {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.goal_occurrences WHERE goal_id=$1 AND plan_id IS NOT NULL AND state='waiting'
               AND scheduled_at<=$2 AND expires_at>=$2 ORDER BY scheduled_at,id LIMIT 1 FOR UPDATE",
        ).bind(goal_id).bind(now).fetch_optional(&mut *tx).await?
    } else {
        None
    };
    let relational = if let Some(parent) = goal.parent_goal_id {
        sqlx::query_as::<_, (Uuid, Uuid)>(
            "SELECT t.id,t.source_cycle_id FROM goal_cycle_triggers t
             JOIN goal_cycles c ON c.id=t.source_cycle_id AND c.goal_id=$2
             WHERE t.goal_id=$1 AND t.consumed_cycle_id IS NULL
             ORDER BY t.created_at,t.id LIMIT 1 FOR UPDATE OF t SKIP LOCKED",
        )
        .bind(goal_id)
        .bind(parent)
        .fetch_optional(&mut *tx)
        .await?
    } else {
        None
    };
    use manual_run::Cause;
    let (cycle, cause) = if let Some(occurrence) = occurrence {
        (
            Uuid::new_v5(&occurrence, b"galaris:goal:recurrence-cycle/v1"),
            Cause::Occurrence(occurrence),
        )
    } else if let Some((trigger, source)) = relational {
        (
            Uuid::new_v5(&trigger, b"galaris:goal:relational-cycle/v1"),
            Cause::Relational { trigger, source },
        )
    } else if let Some(due) = goal
        .next_cycle_at
        .filter(|at| *at <= now && goal.cycle_delay_seconds.is_some())
    {
        (Uuid::new_v4(), Cause::Delay(due))
    } else if goal.process_definition_id.is_none() && !goal.is_weekly_retrospective {
        (Uuid::new_v4(), Cause::Recovery)
    } else {
        return Ok(());
    };
    if let Some(admission) = manual_run::stage_cycle(
        pool,
        &mut tx,
        encryption,
        manual_run::CycleDraft {
            goal_id,
            goal: &goal,
            id: cycle,
            requester,
            cause,
        },
    )
    .await?
    {
        admission.finish(tx).await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/calendar/mod.rs"]
mod tests;
