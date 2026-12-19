//! Goal-owned schedule segments and durable eligibility passages.
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{
    cadence::{Cadence, passage_id},
    commands, manual_run,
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
    let (title, raw, now): (String, Option<Value>, DateTime<Utc>) = sqlx::query_as(
        "SELECT title,recurrence,statement_timestamp() FROM public.goals WHERE id=$1",
    )
    .bind(goal)
    .fetch_one(&mut **tx)
    .await?;
    let current: Option<(Uuid, String, Value)> = sqlx::query_as(
        "SELECT id,title,config FROM public.goal_calendar_plans WHERE goal_id=$1 AND valid_until IS NULL FOR UPDATE",
    ).bind(goal).fetch_optional(&mut **tx).await?;
    if let Some((id, snapshot, config)) = current {
        if active && raw.as_ref() == Some(&config) && title == snapshot {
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
    at + TimeDelta::minutes(i64::from(config.max_lateness_minutes))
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
        let mut tx = pool.begin().await?;
        if !lock_goal(&mut tx, goal).await? {
            continue;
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
            continue;
        };
        let config = &plan.config.0;
        if !config.valid() {
            continue;
        }
        let mut facts = Vec::new();
        while let Some(at) = plan
            .next_at
            .filter(|at| *at <= now && plan.valid_until.is_none_or(|end| *at < end))
        {
            let expiry = expires(config, at);
            let inserted = sqlx::query(
                "INSERT INTO public.goal_occurrences
                    (id,goal_id,plan_id,scheduled_at,title,timezone,expires_at,state)
                 VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (plan_id,scheduled_at) DO NOTHING",
            )
            .bind(passage_id(id, at))
            .bind(goal)
            .bind(id)
            .bind(at)
            .bind(&plan.title)
            .bind(&config.timezone)
            .bind(expiry)
            .bind(if now > expiry { "skipped" } else { "waiting" })
            .execute(&mut *tx)
            .await?;
            if inserted.rows_affected() == 1 {
                facts.push(if now > expiry {
                    Fact::GoalOccurrenceSkipped
                } else {
                    Fact::GoalOccurrenceDue
                });
            }
            plan.next_at = config
                .next(at, false)
                .filter(|next| plan.valid_until.is_none_or(|end| *next < end));
            budget -= 1;
            if budget == 0 {
                break;
            }
        }
        sqlx::query("UPDATE public.goal_calendar_plans SET next_at=$2 WHERE id=$1")
            .bind(id)
            .bind(plan.next_at)
            .execute(&mut *tx)
            .await?;
        events::commit(tx, facts).await?;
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
) -> Result<(), sqlx::Error> {
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT statement_timestamp()")
        .fetch_one(pool)
        .await?;
    materialize(pool, now).await?;
    let candidates: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(include_str!("calendar/due.sql"))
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
    for op in [ReviewOperation::Evidence, ReviewOperation::Record] {
        match op.account(tx, goal.agent_id).await {
            Ok(_) => (),
            Err(crate::app::harness::contracts::InferenceError::Storage) => {
                return Err(sqlx::Error::Protocol(
                    "Goal review Service unavailable".into(),
                ));
            }
            Err(_) => return Ok(None),
        }
    }
    Ok(Some(goal.manager_user_id))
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
    let occurrence = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.goal_occurrences WHERE goal_id=$1 AND plan_id IS NOT NULL AND state='waiting'
           AND scheduled_at<=$2 AND expires_at>=$2 ORDER BY scheduled_at,id LIMIT 1 FOR UPDATE",
    ).bind(goal_id).bind(now).fetch_optional(&mut *tx).await?;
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
    let (cycle, cause) = if let Some(occurrence) = occurrence.filter(|_| goal.recurrence.is_some())
    {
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
mod tests;
