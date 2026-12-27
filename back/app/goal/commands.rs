mod shared;
pub(super) use shared::{snapshot_cycle_titles, update_shared};
use shared::{validate_parent, validate_process};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{
    cadence::Cadence,
    calendar, manual_run, referrers,
    windows::{self, Window},
};
use crate::{
    app::document,
    core::{editorial, events::Fact, http::ApiError, user::Actor},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewGoal {
    title: String,
    description: String,
    agent_id: i32,
    referrer: Referrer,
    #[serde(default = "default_delay")]
    cycle_delay_seconds: Option<i32>,
    process_definition_id: Option<i32>,
    parent_goal_id: Option<Uuid>,
    category_id: Option<i32>,
    recurrence: Option<Cadence>,
    #[serde(default)]
    schedule_enabled: bool,
    #[serde(default)]
    schedule: Vec<Window>,
    #[serde(default = "default_reminders")]
    referrer_max_reminders: i32,
    #[serde(default = "active")]
    active: bool,
}

#[derive(Deserialize)]
enum ReferrerType {
    #[serde(rename = "MESSENGER")]
    Messenger,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Referrer {
    #[serde(rename = "type")]
    _kind: ReferrerType,
    connection_id: i32,
    user_id: String,
    display_name: String,
}

fn default_delay() -> Option<i32> {
    Some(3600)
}

fn default_reminders() -> i32 {
    1
}

fn active() -> bool {
    true
}

pub(super) fn goal_description(value: &str) -> Option<String> {
    let (html, visible) = editorial::text_instruction(value)?;
    if editorial::safe_text(&html) && editorial::safe_text(&visible) {
        return Some(html);
    }
    let sanitized = editorial::redact_secrets(&html)?;
    let (clean, text) = editorial::text_instruction(&sanitized)?;
    if editorial::safe_text(&clean) && editorial::safe_text(&text) {
        return Some(clean);
    }
    // A value split across inline HTML nodes must be removed as a whole.
    let text = editorial::redact_secrets(&visible)?;
    let escaped = editorial::fragment::escape_text(&text);
    editorial::text_instruction(&format!("<p>{escaped}</p>")).map(|p| p.0)
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

pub(super) fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Goal not found")
}

pub(super) async fn lock_managed_agent(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    actor: i32,
    global: bool,
) -> Result<(), ApiError> {
    crate::app::agent::lock_managed_active(tx, &[agent], actor, global)
        .await?
        .then_some(())
        .ok_or_else(missing)
}

pub(super) async fn create(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    global: bool,
    mut input: NewGoal,
) -> Result<Uuid, ApiError> {
    input.referrer.user_id = input.referrer.user_id.trim().to_owned();
    insert(tx, actor.user.id, global, input, Uuid::new_v4(), Some(actor)).await
}

/// Only an exact, automatically runnable process can be selected by an agent.
/// The serialized selection is part of the approval and is resolved again at use.
#[derive(serde::Serialize)]
pub(super) struct ScheduledProcess {
    agent: i32,
    definition: i32,
    revision: i32,
    label: String,
}

impl ScheduledProcess {
    pub(super) async fn resolve(
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
        code: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        Ok(crate::app::process::scheduled_admission::scheduled_target(tx, agent, code)
            .await?
            .map(|(definition, revision, label)| Self { agent, definition, revision, label }))
    }

    pub(super) fn definition(&self) -> i32 {
        self.definition
    }
}

pub(super) async fn create_as(
    tx: &mut Transaction<'_, Postgres>,
    operator: i32,
    global: bool,
    mut input: NewGoal,
    goal: Uuid,
    process: Option<ScheduledProcess>,
) -> Result<Uuid, ApiError> {
    if process.as_ref().is_some_and(|p| p.agent != input.agent_id) {
        return Err(conflict("Process owner changed."));
    }
    input.process_definition_id = process.map(|p| p.definition);
    insert(tx, operator, global, input, goal, None).await
}

async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    operator: i32,
    global: bool,
    input: NewGoal,
    goal: Uuid,
    actor: Option<&Actor>,
) -> Result<Uuid, ApiError> {
    let masked = editorial::redact_secrets(input.title.trim())
        .ok_or_else(|| invalid("Remove private key material from the Goal title."))?;
    let title = masked.as_str();
    let referrer_name = input.referrer.display_name.trim();
    if title.is_empty()
        || title.chars().count() > 400
        || title.contains('\0')
        || !editorial::safe_text(title)
        || referrer_name.is_empty()
        || referrer_name.chars().count() > 500
        || referrer_name.contains('\0')
        || input.agent_id < 1
        || input.referrer.connection_id < 1
        || input.category_id.is_some_and(|id| id < 1)
        || input.process_definition_id.is_some_and(|id| id < 1)
        || input.cycle_delay_seconds.is_some_and(|delay| delay < 0)
        || input.referrer_max_reminders < 0
    {
        return Err(invalid("Invalid Goal title, referrer, or cycle settings."));
    }
    let modes = u8::from(input.cycle_delay_seconds.is_some())
        + u8::from(input.parent_goal_id.is_some())
        + u8::from(input.recurrence.is_some());
    if modes != 1 {
        return Err(invalid("A Goal requires exactly one trigger mode."));
    }
    if actor.is_none() && input.parent_goal_id.is_some() {
        return Err(conflict("Agent-created Goals require a delay or fixed recurrence."));
    }
    if input
        .recurrence
        .as_ref()
        .is_some_and(|cadence| !cadence.valid())
        || !windows::valid(input.schedule_enabled, &input.schedule)
    {
        return Err(invalid("Invalid Goal recurrence or schedule."));
    }
    let description = goal_description(&input.description)
        .ok_or_else(|| invalid("Provide a valid text-only Goal description."))?;
    if !super::categories::lock_assignment(tx, operator, input.category_id).await? {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Goal category not found"));
    }
    lock_managed_agent(tx, input.agent_id, operator, global).await?;
    let (requester, platform) = if let Some(actor) = actor {
        validate_parent(tx, actor.into(), global, goal, input.parent_goal_id, input.schedule_enabled).await?;
        validate_process(tx, actor.into(), input.agent_id, input.process_definition_id, true).await?;
        input.referrer.resolve(tx, input.agent_id).await?
    } else {
        shared::native_referrer(tx, input.agent_id, input.referrer.connection_id, &input.referrer.user_id).await?
    };
    let tracking =
        document::create_goal_tracking_as(tx, operator, goal, input.agent_id, title).await?;
    sqlx::query(
        "INSERT INTO public.goals
            (id,category_id,agent_id,requester_user_id,referrer_type,referrer_connection_id,
             referrer_user_id,referrer_display_name,referrer_platform,title,description,tracking_document_id,
             cycle_delay_seconds,referrer_max_reminders,status,pause_reason,next_cycle_at,created_by,
             recurrence,schedule_enabled,schedule,parent_goal_id,process_definition_id)
         VALUES($1,$2,$3,$4,'MESSENGER',$5,$6,$7,$8,$9,$10,$11,$12,$13,
             CASE WHEN $14 THEN 'ACTIVE'::goalstatus ELSE 'PAUSED'::goalstatus END,
             CASE WHEN NOT $14 THEN 'MANUAL' END,
             CASE WHEN $14 AND $12::integer IS NOT NULL THEN clock_timestamp() END,$15,$16,$17,$18,$19,$20)",
    )
    .bind(goal).bind(input.category_id).bind(input.agent_id).bind(requester)
    .bind(input.referrer.connection_id).bind(&input.referrer.user_id).bind(referrer_name).bind(platform)
    .bind(title).bind(description).bind(tracking).bind(input.cycle_delay_seconds)
    .bind(input.referrer_max_reminders).bind(input.active).bind(operator)
    .bind(input.recurrence.as_ref().map(sqlx::types::Json)).bind(input.schedule_enabled)
    .bind(sqlx::types::Json(&input.schedule))
    .bind(input.parent_goal_id).bind(input.process_definition_id)
    .execute(&mut **tx).await?;
    if input.recurrence.is_some() && input.active {
        calendar::sync_plan(tx, goal, true).await?;
    }
    crate::app::memory::stage_goal_projections(tx, &[goal]).await?;
    Ok(goal)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Revision {
    pub(super) expected_revision: i32,
}

pub(super) enum Action {
    Complete,
    Pause,
    Resume,
    RunNow,
}

#[derive(FromRow)]
pub(super) struct LockedGoal {
    pub(super) agent_id: i32,
    pub(super) manager_user_id: i32,
    pub(super) revision: i32,
    pub(super) status: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) tracking_document_id: Uuid,
    pub(super) is_weekly_retrospective: bool,
    pub(super) requester_user_id: Option<i32>,
    pub(super) created_by: Option<i32>,
    pub(super) referrer_type: Option<String>,
    pub(super) referrer_agent_id: Option<i32>,
    referrer_connection_id: Option<i32>,
    referrer_max_reminders: i32,
    referrer_user_id: Option<String>,
    referrer_platform: Option<String>,
    pub(super) cycle_delay_seconds: Option<i32>,
    pub(super) next_cycle_at: Option<DateTime<Utc>>,
    pub(super) recurrence: Option<Value>,
    pub(super) parent_goal_id: Option<Uuid>,
    pub(super) process_definition_id: Option<i32>,
    pub(super) schedule_enabled: bool,
    pub(super) schedule: sqlx::types::Json<Vec<Window>>,
    pub(super) manual_run_requested_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct PreviousCycle {
    status: String,
    verdict: Option<String>,
    finished_at: Option<DateTime<Utc>>,
}

impl PreviousCycle {
    async fn latest(
        db: &mut sqlx::PgConnection,
        goal: Uuid,
        for_retry: bool,
    ) -> Result<Option<Self>, sqlx::Error> {
        let lock = if for_retry { " FOR UPDATE" } else { "" };
        sqlx::query_as(&format!(
            "SELECT status::text,verdict::text,coalesce(process_finished_at,work_finished_at) AS finished_at
             FROM public.goal_cycles WHERE goal_id=$1 ORDER BY sequence DESC LIMIT 1{lock}",
        ))
        .bind(goal)
        .fetch_optional(db)
        .await
    }
}

pub(super) async fn lock_target(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    global: bool,
    goal: Uuid,
) -> Result<Option<LockedGoal>, sqlx::Error> {
    lock_goal(tx, Some(actor), global, goal, false).await
}

pub(super) async fn lock_decision_target(
    tx: &mut Transaction<'_, Postgres>,
    goal: Uuid,
) -> Result<Option<LockedGoal>, sqlx::Error> {
    // A worker already owns the decision. Contention is not a revoked grant.
    lock_goal(tx, None, false, goal, false).await
}

pub(super) async fn lock_scheduled_target(
    tx: &mut Transaction<'_, Postgres>,
    goal: Uuid,
) -> Result<Option<LockedGoal>, sqlx::Error> {
    // The trigger is a persisted Goal resource, not a synthetic HTTP actor.
    lock_goal(tx, None, false, goal, true).await
}

async fn lock_goal(
    tx: &mut Transaction<'_, Postgres>,
    actor: Option<i32>,
    global: bool,
    goal: Uuid,
    skip: bool,
) -> Result<Option<LockedGoal>, sqlx::Error> {
    let tail = if skip {
        " FOR NO KEY UPDATE OF g SKIP LOCKED FOR SHARE OF a,u"
    } else {
        " FOR NO KEY UPDATE OF g FOR SHARE OF a,u"
    };
    sqlx::query_as(
        &format!("SELECT g.agent_id,a.user_id AS manager_user_id,g.revision,g.status::text,g.title,g.description,g.tracking_document_id,
                g.is_weekly_retrospective,g.requester_user_id,g.referrer_type::text,g.referrer_connection_id,g.referrer_user_id,g.referrer_max_reminders,
                g.referrer_platform,g.referrer_agent_id,g.created_by,g.next_cycle_at,g.cycle_delay_seconds,g.process_definition_id,
                g.recurrence,g.parent_goal_id,g.schedule_enabled,g.schedule,g.manual_run_requested_at
         FROM public.goals g
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         JOIN public.users u ON u.id=a.user_id AND u.is_active
         WHERE g.id=$1 AND g.deleted_at IS NULL AND ($2::integer IS NULL OR $3 OR (a.user_id=$2 AND (
             g.referrer_agent_id IS NULL OR EXISTS (SELECT 1 FROM public.agents r
                 WHERE r.id=g.referrer_agent_id AND r.user_id=$2 AND r.deleted_at IS NULL)
         ))){tail}"),
    )
    .bind(goal)
    .bind(actor)
    .bind(global)
    .fetch_optional(&mut **tx)
    .await
}

impl LockedGoal {
    pub(super) fn managed_mode(&self) -> bool {
        !self.is_weekly_retrospective
            && (self.cycle_delay_seconds.is_some() || self.recurrence.is_some())
            && self.parent_goal_id.is_none()
    }

    pub(super) fn review_mode(&self) -> bool {
        self.is_weekly_retrospective
            && self
                .recurrence
                .as_ref()
                .and_then(|v| serde_json::from_value::<Cadence>(v.clone()).ok())
                .is_some_and(|cadence| cadence.valid())
            && self.parent_goal_id.is_none()
            && self.process_definition_id.is_none()
            && self.cycle_delay_seconds.is_none()
            && self.requester_user_id.is_none()
            && self.referrer_type.is_none()
    }

    pub(super) async fn live_requester(
        &self,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<Option<i32>, sqlx::Error> {
        if self.referrer_type.as_deref() == Some("AGENT") {
            return sqlx::query_scalar(
                "SELECT u.id FROM public.agents a JOIN public.users u ON u.id=$3
                 WHERE a.id=$1 AND a.id<>$2 AND a.deleted_at IS NULL
                   AND u.is_active AND NOT u.invitation_pending FOR SHARE OF a,u",
            )
            .bind(self.referrer_agent_id)
            .bind(self.agent_id)
            .bind(self.requester_user_id.or(self.created_by))
            .fetch_optional(&mut **tx).await;
        }
        let (Some(connection), Some(identity), Some(requester)) = (
            self.referrer_connection_id,
            self.referrer_user_id.as_deref(),
            self.requester_user_id,
        ) else {
            return Ok(None);
        };
        if self.referrer_type.as_deref() == Some("MESSENGER") {
            if self.referrer_platform.as_deref() == Some(referrers::PLATFORM) {
                return Ok(referrers::lock_requester(tx,self.agent_id,connection,identity)
                    .await?.filter(|id|*id==requester));
            }
            match referrers::resolve(tx,self.agent_id,connection,identity).await {
                Ok((Some(id),platform)) if id==requester &&
                    self.referrer_platform.as_deref()==Some(platform.as_str())=>{
                        return Ok(crate::core::user::lock_auth_version(tx, id).await?.map(|_| id));
                    },
                Err(error) if error.status().is_server_error()=>return Err(sqlx::Error::Protocol(
                    "Goal referrer verification failed".into())),
                _=>{}
            }
        }
        Ok(None)
    }
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    global: bool,
    goal: Uuid,
    expected: i32,
    action: Action,
) -> Result<Vec<Fact>, ApiError> {
    apply_as(
        tx,
        manual_run::Operator::from(actor),
        global,
        goal,
        expected,
        action,
    )
    .await
}

pub(super) async fn apply_as(
    tx: &mut Transaction<'_, Postgres>,
    actor: manual_run::Operator,
    global: bool,
    goal: Uuid,
    expected: i32,
    action: Action,
) -> Result<Vec<Fact>, ApiError> {
    let operator = actor.user;
    if expected < 1 {
        return Err(invalid("Expected Goal revision must be positive."));
    }
    let target = lock_target(tx, operator, global, goal)
        .await?
        .ok_or_else(missing)?;
    if target.revision != expected {
        return Err(conflict(
            "Goal revision conflict. Read the current Goal before retrying.",
        ));
    }
    if target.is_weekly_retrospective && !matches!(action, Action::Pause | Action::Complete) {
        if !target.review_mode() {
            return Err(conflict("Invalid self-learning Goal configuration."));
        }
        if matches!(action, Action::RunNow) && target.status == "PAUSED" {
            return Err(conflict("Resume the Goal before starting another cycle."));
        }
    }
    let mut facts = vec![Fact::GoalUpdated];
    if matches!(action, Action::Pause | Action::Complete) {
        if matches!(action, Action::Complete) {
            if target.is_weekly_retrospective {
                return Err(conflict("The self-learning Goal can be paused instead of completed."));
            }
            super::cycles::stop_failed_judgement(tx, goal).await?;
            if target.status != "COMPLETED" {
                facts.push(Fact::GoalCompleted);
            }
            sqlx::query("UPDATE public.goals SET status='COMPLETED',completed_at=clock_timestamp(),pause_reason=NULL,last_error=NULL,next_cycle_at=NULL,manual_run_requested_at=NULL,revision=revision+1,updated_by=$2,updated_at=clock_timestamp() WHERE id=$1").bind(goal).bind(operator).execute(&mut **tx).await?;
        } else {
            if target.status == "COMPLETED" {
                return Err(conflict("A completed Goal cannot be paused."));
            }
            if target.status != "PAUSED" {
                facts.push(Fact::GoalPaused);
            }
            sqlx::query("UPDATE public.goals SET status='PAUSED',pause_reason='MANUAL',
            manual_run_requested_at=NULL,revision=revision+1,updated_by=$2,updated_at=clock_timestamp()
            WHERE id=$1").bind(goal).bind(operator).execute(&mut **tx).await?;
        }
        sqlx::query("DELETE FROM public.goal_manual_runs WHERE goal_id=$1")
            .bind(goal)
            .execute(&mut **tx)
            .await?;
        calendar::sync_plan(tx, goal, false).await?;
        crate::app::memory::stage_goal_projections(tx, &[goal]).await?;
        return Ok(facts);
    }
    if !target.is_weekly_retrospective && target.live_requester(tx).await?.is_none() {
        return Err(conflict(
            "The Goal's Chat referrer or connection is no longer available.",
        ));
    }
    let previous = PreviousCycle::latest(tx, goal, false).await?;
    if previous
        .as_ref()
        .is_some_and(|cycle| cycle.status == "ERROR" && cycle.verdict.is_none())
    {
        return Err(conflict(
            "The previous Goal judgement must be resolved before another run.",
        ));
    }
    let run_now = matches!(action, Action::RunNow);
    if run_now {
        if target.status == "COMPLETED" {
            return Err(conflict(
                "Resume a completed Goal before requesting a new cycle.",
            ));
        }
        if previous
            .as_ref()
            .is_some_and(|cycle| cycle.verdict.is_none())
        {
            return Err(conflict("The current Goal cycle is still running."));
        }
        if let Some(requested_at) = target.manual_run_requested_at
            && target.status == "ACTIVE"
        {
            manual_run::record(tx, goal, &target, actor, requested_at, expected).await?;
            return Ok(Vec::new());
        }
    }
    let mut next = None;
    if let Some(p) = previous
        .as_ref()
        .filter(|p| p.verdict.as_deref() == Some("CONTINUE"))
        && let Some(finish) = p.finished_at
        && let Some(delay) = target.cycle_delay_seconds
    {
        next = finish.checked_add_signed(chrono::TimeDelta::seconds(i64::from(delay)));
    }
    let restart = target.status == "COMPLETED";
    let (revision, requested_at): (i32, Option<DateTime<Utc>>) = sqlx::query_as(
        "UPDATE public.goals
         SET status='ACTIVE', completed_at=NULL, pause_reason=NULL, last_error=NULL,
             next_cycle_at=CASE WHEN $2 THEN statement_timestamp()
                               WHEN cycle_delay_seconds IS NULL THEN NULL
                               WHEN $3 THEN statement_timestamp()
                               WHEN manual_run_requested_at IS NOT NULL THEN manual_run_requested_at
                               WHEN $4 THEN statement_timestamp()
                               WHEN $5::timestamptz IS NOT NULL THEN $5 ELSE next_cycle_at END,
             manual_run_requested_at=CASE WHEN $2 THEN statement_timestamp()
                                          WHEN $3 THEN NULL ELSE manual_run_requested_at END,
             revision=revision+1, updated_by=$6, updated_at=clock_timestamp()
         WHERE id=$1 RETURNING revision,manual_run_requested_at",
    )
    .bind(goal)
    .bind(run_now)
    .bind(restart)
    .bind(previous.is_none())
    .bind(next)
    .bind(operator)
    .fetch_one(&mut **tx)
    .await?;
    if target.recurrence.is_some() {
        calendar::sync_plan(tx, goal, true).await?;
    }
    crate::app::memory::stage_goal_projections(tx, &[goal]).await?;
    if target.status != "ACTIVE" {
        facts.push(Fact::GoalResumed);
    }
    if run_now {
        manual_run::record(
            tx,
            goal,
            &target,
            actor,
            requested_at.ok_or_else(ApiError::internal)?,
            revision,
        )
        .await?;
        facts.push(Fact::GoalRunRequested);
    }
    Ok(facts)
}

pub(super) async fn notify_updates(db: &mut sqlx::PgConnection, ids: &[Uuid]) -> Result<(), sqlx::Error> {
    for chunk in ids.chunks(256) {
        let notices = chunk.iter().map(|id| serde_json::json!({"id":id})).collect();
        crate::core::websocket::notify_many(db, "goal.update", None, notices).await?;
    }
    Ok(())
}

/// Mirror the Goal observer after a Document classification commits.
/// Ordered locks also serialize two concurrent batches touching the same Goals.
pub(crate) async fn tracking_documents_changed(
    pool: &sqlx::PgPool,
    documents: &[Uuid],
    author: i32,
) -> Result<Vec<Uuid>, sqlx::Error> {
    if documents.is_empty() {
        return Ok(Vec::new());
    }
    let mut tx = pool.begin().await?;
    let ids = sqlx::query_scalar::<_, Uuid>(
        "WITH tracked AS (
            SELECT id FROM public.goals
            WHERE tracking_document_id = ANY($1) AND deleted_at IS NULL
            ORDER BY id FOR UPDATE
         )
         UPDATE public.goals g
         SET revision = g.revision + 1, updated_by = $2, updated_at = clock_timestamp()
         FROM tracked t WHERE t.id = g.id RETURNING g.id",
    )
    .bind(documents)
    .bind(author)
    .fetch_all(&mut *tx)
    .await?;
    notify_updates(&mut tx, &ids).await?;
    tx.commit().await?;
    Ok(ids)
}

pub(super) async fn remove(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    user: i32,
) -> Result<bool, sqlx::Error> {
    // Exclude concurrent FK insertion between the last check and soft deletion.
    sqlx::query("SELECT id FROM public.goals WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
    let removed = sqlx::query(
        "UPDATE public.goals SET deleted_at=clock_timestamp(),deleted_by=$2,
            revision=revision+1,updated_by=$2,updated_at=clock_timestamp()
         WHERE id=$1 AND deleted_at IS NULL AND NOT is_weekly_retrospective
           AND NOT EXISTS(SELECT FROM public.goal_cycles WHERE goal_id=$1 AND verdict IS NULL)
           AND NOT EXISTS(SELECT FROM public.goals WHERE parent_goal_id=$1 AND deleted_at IS NULL)",
    ).bind(id).bind(user).execute(&mut **tx).await?;
    if removed.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query("DELETE FROM public.goal_manual_runs WHERE goal_id=$1")
        .bind(id).execute(&mut **tx).await?;
    calendar::sync_plan(tx, id, false).await?;
    crate::app::memory::stage_goal_projections(tx, &[id]).await?;
    crate::core::websocket::notify(tx, "goal.delete", None, serde_json::json!({"id":id})).await?;
    Ok(true)
}
