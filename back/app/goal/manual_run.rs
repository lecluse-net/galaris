//! Manual requests have operator receipts. Automatic admissions share the
//! cycle transaction without claiming an operator's identity.
mod context;

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    calendar,
    commands::{self, LockedGoal},
    schedule::Schedule, terminal, windows,
};
use crate::{
    app::work::{
        LaunchError,
        scheduled_admission::{GoalDraft, admit_goal},
    },
    core::{authorize, http::ApiError, params::crypto::Encryption, user::Actor},
};

pub(super) const EDIT: &[&str] = &["GOAL_EDIT"];
pub(super) const MANAGE_ALL: &[&str] = &["AGENT_MANAGE_ALL"];

#[derive(Clone, Copy)]
pub(super) struct Operator {
    pub(super) user: i32,
    pub(super) role: Option<i32>,
    pub(super) auth_version: Option<i32>,
}
impl From<&Actor> for Operator {
    fn from(actor: &Actor) -> Self {
        Self {
            user: actor.user.id,
            role: actor.role_id,
            auth_version: actor.web_session.then_some(actor.auth_version),
        }
    }
}

pub(super) async fn record(
    tx: &mut Transaction<'_, Postgres>,
    goal: Uuid,
    target: &LockedGoal,
    actor: Operator,
    requested_at: DateTime<Utc>,
    revision: i32,
) -> Result<(), ApiError> {
    // A repeat by the same live operator preserves the ID of an open intent.
    // A new explicit authorization can adopt a legacy timestamp or replace a
    // revoked/stale receipt. Background processing can never do either.
    sqlx::query(
        "INSERT INTO public.goal_manual_runs AS r
            (id,goal_id,goal_revision,requested_at,operator_user_id,operator_role_id,
             operator_auth_version,manager_user_id,global_scope)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)
         ON CONFLICT (goal_id) DO UPDATE SET
            id=excluded.id,goal_revision=excluded.goal_revision,requested_at=excluded.requested_at,
            operator_user_id=excluded.operator_user_id,operator_role_id=excluded.operator_role_id,
            operator_auth_version=excluded.operator_auth_version,manager_user_id=excluded.manager_user_id,
            global_scope=excluded.global_scope,next_attempt_at=clock_timestamp()
         WHERE (r.goal_revision,r.requested_at,r.operator_user_id,r.operator_role_id,
                r.operator_auth_version,r.manager_user_id,r.global_scope) IS DISTINCT FROM
               (excluded.goal_revision,excluded.requested_at,excluded.operator_user_id,
                excluded.operator_role_id,excluded.operator_auth_version,excluded.manager_user_id,
                excluded.global_scope)",
    )
    .bind(Uuid::new_v4())
    .bind(goal)
    .bind(revision)
    .bind(requested_at)
    .bind(actor.user)
    .bind(actor.role)
    .bind(actor.auth_version)
    .bind(target.manager_user_id)
    .bind(target.manager_user_id != actor.user)
    .execute(&mut **tx)
    .await?;
    crate::core::websocket::notify(tx, "goal.wake", None, serde_json::Value::Null).await?;
    Ok(())
}

/// Under the Goal lock, carry an existing manual intent over an edit
/// that leaves its authorized execution unchanged. Never adopt a stale
/// receipt or alter the operator, timestamp, identity or permissions.
pub(super) async fn preserve_manual_request(
    db: &mut sqlx::PgConnection,
    goals: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.goal_manual_runs r SET goal_revision=g.revision
         FROM public.goals g
         WHERE g.id=ANY($1) AND r.goal_id=g.id AND g.status='ACTIVE'
           AND g.deleted_at IS NULL AND g.manual_run_requested_at=r.requested_at
           AND r.goal_revision=g.revision-1",
    )
    .bind(goals)
    .execute(db)
    .await?;
    Ok(())
}

#[derive(FromRow)]
struct Receipt {
    id: Uuid,
    goal_id: Uuid,
    goal_revision: i32,
    requested_at: DateTime<Utc>,
    operator_user_id: i32,
    operator_role_id: Option<i32>,
    operator_auth_version: Option<i32>,
    manager_user_id: i32,
    global_scope: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Admission {
    Started(Uuid),
    ProcessAdmitted(Uuid),
    Failed,
    Deferred,
    Obsolete,
}

impl Admission {
    pub(super) async fn finish(&self, tx: Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
        use crate::core::events::{self, Fact};
        let facts = match self {
            Self::Started(_) | Self::ProcessAdmitted(_) => {
                let mut facts = vec![Fact::GoalCycleStarted, Fact::GoalOccurrenceLinked];
                // A Process admission does not yet prove execution by its engine.
                if matches!(self, Self::Started(_)) {
                    facts.push(Fact::GoalCycleWorkAdmitted);
                }
                facts
            }
            Self::Failed => vec![Fact::GoalFailed],
            Self::Deferred | Self::Obsolete => return tx.rollback().await,
        };
        events::commit(tx, facts).await
    }
}

#[derive(Debug)]
struct AdmissionError;

impl std::fmt::Display for AdmissionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Goal manual admission database operation failed")
    }
}

impl std::error::Error for AdmissionError {}

impl From<sqlx::Error> for AdmissionError {
    fn from(error: sqlx::Error) -> Self {
        let code = error.as_database_error().and_then(|error| error.code());
        tracing::warn!(
            sqlstate = code.as_deref().unwrap_or("unavailable"),
            "Goal manual admission database operation failed"
        );
        Self
    }
}

async fn reserve(
    pool: &PgPool,
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    receipt: &Receipt,
) -> Result<Admission, AdmissionError> {
    // Same authority and lock ordering as the HTTP Goal write. A selected
    // role never falls back to the operator's other roles after revocation.
    let grants = authorize::lock_granted_codes_in(
        tx, receipt.operator_user_id, receipt.operator_role_id,
        &["GOAL_EDIT", "AGENT_MANAGE_ALL"],
    ).await?;
    if !grants.contains("GOAL_EDIT")
        || (receipt.global_scope && !grants.contains("AGENT_MANAGE_ALL"))
    {
        return Ok(Admission::Deferred);
    }
    let version = crate::core::user::lock_auth_version(tx, receipt.operator_user_id).await?;
    if version.is_none() || receipt.operator_auth_version.is_some_and(|expected| version != Some(expected)) {
        return Ok(Admission::Deferred);
    }
    let Some(goal) = commands::lock_target(
        tx,
        receipt.operator_user_id,
        receipt.global_scope,
        receipt.goal_id,
    )
    .await?
    else {
        return Ok(Admission::Deferred);
    };
    if goal.manager_user_id != receipt.manager_user_id {
        return Ok(Admission::Deferred);
    }
    if goal.status != "ACTIVE"
        || goal.revision != receipt.goal_revision
        || goal.manual_run_requested_at != Some(receipt.requested_at)
    {
        return Ok(Admission::Obsolete);
    }
    // The operator may have replaced this receipt without changing the Goal
    // timestamp, so pin the exact receipt again under the Goal lock.
    if sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.goal_manual_runs WHERE id=$1 FOR UPDATE",
    )
    .bind(receipt.id)
    .fetch_optional(&mut **tx)
    .await?
    .is_none()
    {
        return Ok(Admission::Obsolete);
    }
    if windows::group_paused(tx, goal.is_weekly_retrospective).await? {
        return Ok(Admission::Deferred);
    }
    let Some(requester) = calendar::cycle_requester(tx, &goal).await? else {
        return Ok(Admission::Deferred);
    };
    let result = stage_cycle(
        pool,
        tx,
        encryption,
        CycleDraft {
            goal_id: receipt.goal_id,
            goal: &goal,
            id: receipt.id,
            requester,
            cause: Cause::Manual(receipt.operator_user_id),
        },
    )
    .await?;
    let Some(admission) = result else {
        return Ok(Admission::Deferred);
    };
    sqlx::query("DELETE FROM public.goal_manual_runs WHERE id=$1")
        .bind(receipt.id)
        .execute(&mut **tx)
        .await?;
    Ok(admission)
}

#[derive(Clone, Copy)]
pub(super) enum Cause {
    Manual(i32),
    Occurrence(Uuid),
    Delay(DateTime<Utc>),
    Relational { trigger: Uuid, source: Uuid },
    Recovery,
}

pub(super) struct CycleDraft<'a> {
    pub(super) goal_id: Uuid,
    pub(super) goal: &'a LockedGoal,
    pub(super) id: Uuid,
    pub(super) requester: i32,
    pub(super) cause: Cause,
}

/// Caller owns Goal and exact receipt/occurrence locks. Nothing durable has
/// happened until this transaction, including Work's savepoint, commits.
pub(super) async fn stage_cycle(
    pool: &PgPool,
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    draft: CycleDraft<'_>,
) -> Result<Option<Admission>, sqlx::Error> {
    let CycleDraft {
        goal_id,
        goal,
        id,
        requester,
        cause,
    } = draft;
    let (open, sequence): (bool, i32) = sqlx::query_as(
        "SELECT coalesce(bool_or(verdict IS NULL),false),coalesce(max(sequence),0)+1
         FROM public.goal_cycles WHERE goal_id=$1",
    )
    .bind(goal_id)
    .fetch_one(&mut **tx)
    .await?;
    if open {
        return Ok(None);
    }
    // Same transaction lock as the Work scheduler. Recheck pending drafts,
    // including paused work whose lease is still live.
    if !crate::app::work::lock_idle_agent(tx, goal.agent_id).await? {
        return Ok(None);
    }
    let (work, run, engine) = if goal.process_definition_id.is_some() {
        use super::process;
        match Box::pin(process::stage(tx, goal, id)).await? {
            process::Admission::Started(run, engine) => (None, Some(run), Some(engine)),
            process::Admission::Deferred => return Ok(None),
            process::Admission::Unavailable => {
                sqlx::query("UPDATE goals SET status='ERROR',revision=revision+1,updated_at=clock_timestamp(),
                    last_error='The process could not start. Check the agent''s access, the start event and the required inputs.'
                    WHERE id=$1").bind(goal_id).execute(&mut **tx).await?;
                calendar::sync_plan(tx, goal_id, false).await?;
                crate::app::memory::stage_goal_projections(tx, &[goal_id]).await?;
                crate::core::websocket::notify(
                    tx,
                    "goal.update",
                    None,
                    serde_json::json!({"id":goal_id}),
                )
                .await?;
                return Ok(Some(Admission::Failed));
            }
        }
    } else {
        let label = format!("{} — cycle {sequence}", goal.title);
        let Some(objective) = context::objective(tx, &draft, sequence).await? else {
            return Ok(None);
        };
        let work = match Box::pin(admit_goal(
            pool,
            tx,
            encryption,
            GoalDraft {
                cycle: id,
                goal: goal_id,
                agent: goal.agent_id,
                requester: Some(requester),
                label: &label,
                objective: &objective,
                original_demand: if goal.review_mode() {
                    &objective
                } else {
                    &goal.description
                },
            },
        ))
        .await
        {
            Ok(work) => work,
            Err(LaunchError::Storage(error)) => return Err(error),
            // The Work savepoint leaves nothing to clean up. A release of a slot,
            // restoration of a policy/key, or an explicit retry can unblock this.
            Err(_) => return Ok(None),
        };

        (Some(work), None, None)
    };
    let (trigger, source) = match cause {
        Cause::Manual(_) => ("MANUAL", None),
        Cause::Relational { source, .. } => ("RELATIONAL", Some(source)),
        _ => ("TEMPORAL", None),
    };
    sqlx::query(
        "INSERT INTO public.goal_cycles (id,goal_id,sequence,work_id,trigger_kind,status,
          source_cycle_id,process_run_reference,process_run_engine)
         VALUES($1,$2,$3,$4,$5::goalcycletriggerkind,'RUNNING',$6,$7,$8)",
    )
    .bind(id)
    .bind(goal_id)
    .bind(sequence)
    .bind(work)
    .bind(trigger)
    .bind(source)
    .bind(run)
    .bind(engine)
    .execute(&mut **tx)
    .await?;
    let operator = match cause {
        Cause::Manual(_) | Cause::Relational { .. } | Cause::Delay(_) | Cause::Recovery => {
            let scheduled = if let Cause::Delay(due) = cause {
                Some(due)
            } else {
                None
            };
            // The review tools read the cadence in force at admission, even after edits.
            let plan: Option<Uuid> = if goal.review_mode() {
                Some(sqlx::query_scalar(
                    "SELECT id FROM public.goal_calendar_plans WHERE goal_id=$1 AND valid_until IS NULL FOR SHARE",
                ).bind(goal_id).fetch_one(&mut **tx).await?)
            } else {
                None
            };
            sqlx::query(
                "INSERT INTO public.goal_occurrences (id,goal_id,cycle_id,scheduled_at,title,timezone,state,plan_id)
                 VALUES($1,$2,$3,coalesce($5,statement_timestamp()),$4,
                     coalesce((SELECT recurrence->>'timezone' FROM public.goals WHERE id=$2),'UTC'),'linked',$6)",
            ).bind(Uuid::new_v4()).bind(goal_id).bind(id).bind(&goal.title).bind(scheduled).bind(plan).execute(&mut **tx).await?;
            if let Cause::Relational { trigger, .. } = cause {
                let result=sqlx::query("UPDATE goal_cycle_triggers SET consumed_cycle_id=$2,consumed_at=clock_timestamp()
                   WHERE id=$1 AND goal_id=$3 AND consumed_cycle_id IS NULL")
                   .bind(trigger).bind(id).bind(goal_id).execute(&mut **tx).await?;
                if result.rows_affected() != 1 {
                    return Err(sqlx::Error::Protocol("Goal trigger was replaced".into()));
                }
            }
            if let Cause::Manual(operator) = cause {
                Some(operator)
            } else {
                None
            }
        }
        Cause::Occurrence(occurrence) => {
            let updated = sqlx::query(
                "UPDATE public.goal_occurrences SET cycle_id=$2,state='linked' WHERE id=$1 AND goal_id=$3
                    AND state='waiting' AND cycle_id IS NULL AND expires_at>=clock_timestamp()",
            ).bind(occurrence).bind(id).bind(goal_id).execute(&mut **tx).await?;
            if updated.rows_affected() != 1 {
                return Err(sqlx::Error::Protocol(
                    "Goal passage expired or was replaced during admission".into(),
                ));
            }
            None
        }
    };
    sqlx::query(
        "UPDATE public.goals SET manual_run_requested_at=NULL,last_error=NULL,
            next_cycle_at=CASE WHEN $3 THEN next_cycle_at END,
            revision=revision+1,updated_by=coalesce($2,updated_by),updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(goal_id)
    .bind(operator)
    .bind(source.is_some())
    .execute(&mut **tx)
    .await?;
    crate::app::memory::stage_goal_projections(tx, &[goal_id]).await?;
    crate::core::websocket::notify(tx, "goal.update", None, serde_json::json!({"id":goal_id}))
        .await?;
    Ok(Some(match work {
        Some(work) => Admission::Started(work),
        None => Admission::ProcessAdmitted(run.expect("one Goal execution")),
    }))
}

async fn candidates(pool: &PgPool) -> Result<Vec<Receipt>, AdmissionError> {
    Ok(sqlx::query_as::<_, Receipt>(
        "SELECT r.id,r.goal_id,r.goal_revision,r.requested_at,r.operator_user_id,
                r.operator_role_id,r.operator_auth_version,r.manager_user_id,r.global_scope
         FROM public.goal_manual_runs r JOIN public.goals g ON g.id=r.goal_id
         WHERE r.next_attempt_at<=clock_timestamp() AND g.deleted_at IS NULL AND g.status='ACTIVE'
           AND g.revision=r.goal_revision AND g.manual_run_requested_at=r.requested_at
         ORDER BY r.next_attempt_at,r.id LIMIT 8",
    )
    .fetch_all(pool)
    .await?)
}

async fn attempt(
    pool: &PgPool,
    encryption: &Encryption,
    receipt: &Receipt,
) -> Result<Admission, AdmissionError> {
    let mut tx = pool.begin().await?;
    let result = reserve(pool, &mut tx, encryption, receipt).await?;
    result.finish(tx).await?;
    Ok(result)
}

pub(crate) async fn serve_manual_runs(
    pool: PgPool,
    encryption: Arc<Encryption>,
    shutdown: CancellationToken,
) {
    let state = crate::core::http::AppState {
        pool: pool.clone(),
        encryption: Some(encryption.clone()),
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    tokio::join!(
        super::mcp::question::external::serve(state),
        run_scheduler(pool, encryption, shutdown)
    );
}

/// A failed discovery must not leave the queue asleep until its safety scan.
fn scan_result<T>(
    result: Result<T, sqlx::Error>,
    stage: &'static str,
    tick: &mut crate::app::signals::Clock,
) -> Option<T> {
    match result {
        Ok(value) => return Some(value),
        Err(error) => {
            let code = error.as_database_error().and_then(|error| error.code());
            tracing::warn!(stage, sqlstate = code.as_deref().unwrap_or("unavailable"), "Goal scheduler awaits retry");
        }
    }
    tick.retry();
    None
}

async fn run_scheduler(pool: PgPool, encryption: Arc<Encryption>, shutdown: CancellationToken) {
    let mut tick = crate::app::signals::GOAL.clock(Duration::from_secs(1));
    let mut agenda_cursor = None;
    let mut terminal_cursor = None;
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = tick.tick() => {}
        }
        let Some(schedule) = (tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = Schedule::load(&pool) => {
                scan_result(result, "discovery", &mut tick)
            }
        }) else {
            continue;
        };
        schedule.arm(&mut tick);
        if schedule.repair || schedule.process {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                result = async {
                    if schedule.repair {
                        calendar::recover_pause(&pool, None).await?;
                    }
                    if schedule.process {
                        super::process::finish(&pool).await?;
                    }
                    Ok::<_, sqlx::Error>(())
                } => {
                    let _ = scan_result(result, "recovery", &mut tick);
                }
            }
        }
        if schedule.terminal || terminal_cursor.is_some() {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                result = terminal::advance(&pool, Some(&encryption), &mut terminal_cursor) => {
                    if scan_result(result, "terminal", &mut tick) == Some(true) {
                        tick.retry();
                    }
                }
            }
        }
        if schedule.reminders {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                result = super::mcp::question::advance(&pool) => {
                    if result.is_err() {
                        tick.retry();
                        tracing::warn!("Goal referrer reminders await retry");
                    }
                }
            }
        }
        let candidates = if schedule.manual {
            candidates(&pool).await.unwrap_or_else(|_| {
                tracing::warn!("Goal manual discovery awaits retry");
                Vec::new()
            })
        } else {
            Vec::new()
        };
        for receipt in candidates {
            let result = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                result = attempt(&pool, &encryption, &receipt) => result,
            };
            if matches!(
                result,
                Ok(Admission::Started(_)
                    | Admission::ProcessAdmitted(_)
                    | Admission::Failed
                    | Admission::Obsolete)
            ) {
                continue;
            }
            if result.is_err() {
                tracing::warn!(goal_id = %receipt.goal_id, "Goal manual admission awaits retry");
            }
            // Fairness during saturation or revoked authority. The ID check
            // does not delay a newly authorized replacement.
            if let Err(error) = sqlx::query(
                "UPDATE public.goal_manual_runs SET next_attempt_at=clock_timestamp()+interval '10 seconds'
                 WHERE id=$1",
            ).bind(receipt.id).execute(&pool).await {
                let _: AdmissionError = error.into();
            }
        }
        if schedule.materialize || schedule.automatic || agenda_cursor.is_some() {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                result = calendar::advance(&pool, &encryption, &mut agenda_cursor, &schedule) => {
                    let _ = scan_result(result, "calendar", &mut tick);
                }
            }
        }
        if terminal_cursor.is_some() || agenda_cursor.is_some() {
            tick.retry();
        }
    }
}

#[cfg(test)]
#[path = "tests/manual_run/mod.rs"]
mod tests;
