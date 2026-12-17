//! Revision-checked Goal edits for human and agent callers.
use super::*;
use crate::core::authorize;

type Tx<'a> = Transaction<'a, Postgres>;

pub(in crate::app::goal) async fn snapshot_cycle_titles(
    tx: &mut Tx<'_>,
    id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO public.goal_occurrences(id,goal_id,cycle_id,scheduled_at,title,timezone,state)
        SELECT c.id,c.goal_id,c.id,c.created_at,g.title,'UTC','linked'
        FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id
        WHERE g.id=$1 AND NOT EXISTS(SELECT FROM public.goal_occurrences o WHERE o.cycle_id=c.id)
        ON CONFLICT DO NOTHING").bind(id).execute(&mut **tx).await?;
    Ok(())
}

pub(in crate::app::goal) async fn create_shared(
    tx: &mut Tx<'_>,
    actor: &Actor,
    global: bool,
    mut input: NewGoal,
) -> Result<Uuid, ApiError> {
    input.referrer.user_id = input.referrer.user_id.trim().to_owned();
    insert(
        tx,
        actor.user.id,
        global,
        input,
        Uuid::new_v4(),
        Some((actor,false)),
    )
    .await
}

pub(super) async fn native_referrer(
    tx: &mut Tx<'_>,
    agent: i32,
    connection: i32,
    identity: &str,
) -> Result<(Option<i32>, String), ApiError> {
    if let Some(user) = referrers::lock_requester(tx, agent, connection, identity).await? {
        return Ok((Some(user), referrers::PLATFORM.to_owned()));
    }
    referrers::external_requester(tx, agent, connection, identity)
        .await?
        .ok_or_else(|| conflict("The selected Messenger referrer or connection is not available."))
}

impl Referrer {
    pub(super) async fn resolve(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
        native: bool,
    ) -> Result<(Option<i32>, String), ApiError> {
        if self.connection_id < 1
            || self.user_id.trim().is_empty()
            || self.user_id.chars().count() > 400
            || self.display_name.trim().is_empty()
            || self.display_name.chars().count() > 500
            || self.user_id.contains('\0')
            || self.display_name.contains('\0')
        {
            return Err(invalid("Invalid human referrer."));
        }
        if native {
            return native_referrer(tx, agent, self.connection_id, self.user_id.trim()).await;
        }
        referrers::resolve(tx, agent, self.connection_id, self.user_id.trim()).await
    }
}

pub(super) async fn validate_process(
    tx: &mut Tx<'_>,
    actor: manual_run::Operator,
    agent: i32,
    definition: Option<i32>,
    changed: bool,
) -> Result<(), ApiError> {
    if let Some(id) = definition {
        if changed
            && !authorize::lock_any(
                tx,
                actor.user,
                actor.role,
                &["PROCESS_LAUNCH", "PROCESS_ADMIN"],
            )
            .await?
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Process launch privilege required",
            ));
        }
        if crate::app::process::scheduled_definition::options(tx, agent, Some(id))
            .await?
            .is_empty()
        {
            return Err(conflict("Process not available to the Goal's agent."));
        }
    }
    Ok(())
}

pub(super) async fn validate_parent(
    tx: &mut Tx<'_>,
    actor: manual_run::Operator,
    global: bool,
    goal: Uuid,
    parent: Option<Uuid>,
    enabled: bool,
) -> Result<(), ApiError> {
    let Some(parent) = parent else { return Ok(()) };
    if enabled {
        return Err(conflict(
            "A parent-driven Goal cannot define its own time window.",
        ));
    }
    let agent: i32 = sqlx::query_scalar(
        "SELECT agent_id FROM public.goals WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(parent)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(missing)?;
    lock_managed_agent(tx, agent, actor.user, global).await?;
    let cyclic: bool = sqlx::query_scalar(
        "WITH RECURSIVE ancestors AS (
            SELECT id,parent_goal_id FROM public.goals WHERE id=$1 AND deleted_at IS NULL
            UNION ALL
            SELECT g.id,g.parent_goal_id FROM public.goals g
            JOIN ancestors p ON p.parent_goal_id=g.id WHERE g.deleted_at IS NULL
         ) CYCLE id SET cyclic USING path
         SELECT EXISTS(SELECT FROM ancestors WHERE id=$2 OR cyclic)",
    )
    .bind(parent)
    .bind(goal)
    .fetch_one(&mut **tx)
    .await?;
    if cyclic {
        return Err(conflict("This parent would create a Goal hierarchy cycle."));
    }
    Ok(())
}

pub(in crate::app::goal) async fn activate(
    tx: &mut Tx<'_>,
    operator: i32,
    global: bool,
    goal: Uuid,
    expected: i32,
    manual: bool,
) -> Result<(), ApiError> {
    let row = lock_target(tx, operator, global, goal)
        .await?
        .ok_or_else(missing)?;
    if expected < 1 {
        return Err(invalid("Invalid Goal revision."));
    }
    if expected != row.revision {
        return Err(conflict("Goal revision conflict."));
    }
    if manual
        && (row.status == "COMPLETED" || (row.is_weekly_retrospective && row.status == "PAUSED"))
    {
        return Err(conflict("Resume the Goal before starting another cycle."));
    }
    let mut requester = row.requester_user_id;
    if !row.is_weekly_retrospective {
        match row.referrer_type.as_deref() {
            Some("AGENT") => {
                let present: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM public.agents a JOIN public.goals g ON a.id=g.referrer_agent_id
                        WHERE g.id=$1 AND a.deleted_at IS NULL AND a.id<>g.agent_id)",
                ).bind(goal).fetch_one(&mut **tx).await?;
                if !present {
                    return Err(conflict("Referring agent unavailable."));
                }
            }
            Some("MESSENGER") => {
                let (Some(connection), Some(user)) =
                    (row.referrer_connection_id, row.referrer_user_id.as_deref())
                else {
                    return Err(conflict("Messenger referrer unavailable."));
                };
                let (account, platform) =
                    referrers::resolve(tx, row.agent_id, connection, user).await?;
                if row
                    .referrer_platform
                    .as_deref()
                    .is_some_and(|kind| !kind.is_empty() && kind != platform)
                {
                    return Err(conflict("Messenger platform changed."));
                }
                requester = requester.or(account);
            }
            _ => return Err(conflict("Select a human referrer first.")),
        }
    }
    let previous: Option<PreviousCycle> = sqlx::query_as(
        "SELECT status::text,verdict::text,coalesce(process_finished_at,work_finished_at) AS finished_at
         FROM public.goal_cycles WHERE goal_id=$1 ORDER BY sequence DESC LIMIT 1 FOR UPDATE",
    ).bind(goal).fetch_optional(&mut **tx).await?;
    let retry = previous
        .as_ref()
        .is_some_and(|c| c.status == "ERROR" && c.verdict.is_none());
    if retry {
        sqlx::query(
            "UPDATE public.goal_cycles SET status='RUNNING',error=NULL,lease_token=NULL,lease_owner=NULL,
                lease_expires_at=NULL,updated_at=statement_timestamp()
             WHERE id=(SELECT id FROM public.goal_cycles WHERE goal_id=$1 ORDER BY sequence DESC LIMIT 1)",
        ).bind(goal).execute(&mut **tx).await?;
    } else if manual && previous.as_ref().is_some_and(|c| c.verdict.is_none()) {
        return Err(conflict("The current Goal cycle is still running."));
    }
    let finished = previous
        .as_ref()
        .filter(|c| c.verdict.as_deref() == Some("CONTINUE"))
        .and_then(|c| c.finished_at);
    // Keep a single durable request in goals. Only the Python scheduler consumes
    // this marker, so no native manual-run receipt is enqueued in coexistence.
    sqlx::query(
        "UPDATE public.goals SET status='ACTIVE',pause_reason=NULL,last_error=NULL,completed_at=NULL,
         requester_user_id=$2,manual_run_requested_at=CASE WHEN $3 THEN statement_timestamp()
              WHEN status='COMPLETED' THEN NULL ELSE manual_run_requested_at END,
         next_cycle_at=CASE WHEN $3 THEN statement_timestamp()
              WHEN status='COMPLETED' THEN CASE WHEN cycle_delay_seconds IS NOT NULL THEN statement_timestamp() END
              WHEN $4 THEN NULL WHEN $5 AND cycle_delay_seconds IS NOT NULL THEN statement_timestamp()
              WHEN $6::timestamptz IS NOT NULL AND cycle_delay_seconds IS NOT NULL
                  THEN $6 + cycle_delay_seconds * interval '1 second' ELSE next_cycle_at END,
         revision=revision+1,updated_by=$7,updated_at=statement_timestamp() WHERE id=$1",
    ).bind(goal).bind(requester).bind(manual).bind(retry).bind(previous.is_none()).bind(finished)
        .bind(operator).execute(&mut **tx).await?;
    calendar::sync_plan(tx, goal, true).await?;
    crate::app::memory::stage_goal_projections(tx, &[goal]).await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    expected_revision: i32,
    title: Option<String>,
    description: Option<String>,
    tracking_content: Option<String>,
    category_id: Option<i32>,
    process_definition_id: Option<i32>,
    parent_goal_id: Option<Uuid>,
    recurrence: Option<Cadence>,
    cycle_delay_seconds: Option<i32>,
    schedule_enabled: Option<bool>,
    schedule: Option<Vec<Window>>,
    referrer_max_reminders: Option<i32>,
    agent_id: Option<i32>,
    referrer: Option<Referrer>,
}

pub(in crate::app::goal) async fn update_shared(
    tx: &mut Tx<'_>,
    actor: manual_run::Operator,
    global: bool,
    id: Uuid,
    body: Value,
    native: bool,
    process: Option<ScheduledProcess>,
) -> Result<Vec<Fact>, ApiError> {
    let bad = || invalid("Invalid Goal update.");
    let input: Update = serde_json::from_value(body.clone()).map_err(|_| bad())?;
    let fields = body.as_object().ok_or_else(bad)?;
    let sent = |key: &str| fields.contains_key(key);
    if fields.iter().any(|(key, v)| {
        v.is_null()
            && !matches!(
                key.as_str(),
                "category_id"
                    | "process_definition_id"
                    | "parent_goal_id"
                    | "cycle_delay_seconds"
                    | "recurrence"
            )
    }) || input.expected_revision < 1
        || input.agent_id.is_some_and(|x| x < 1)
        || input.category_id.is_some_and(|x| x < 1)
        || input.process_definition_id.is_some_and(|x| x < 1)
        || input.cycle_delay_seconds.is_some_and(|x| x < 0)
        || input.referrer_max_reminders.is_some_and(|x| x < 0)
        || input.recurrence.as_ref().is_some_and(|c| !c.valid())
    {
        return Err(bad());
    }
    let operator = actor.user;
    if let Some(category) = input.category_id {
        sqlx::query("SELECT id FROM public.goal_categories WHERE id=$1 AND created_by=$2 AND deleted_at IS NULL FOR SHARE")
            .bind(category).bind(operator).fetch_optional(&mut **tx).await?.ok_or_else(missing)?;
    }
    let row = lock_target(tx, operator, global, id)
        .await?
        .ok_or_else(missing)?;
    if row.revision != input.expected_revision {
        return Err(conflict("Goal revision conflict."));
    }
    let agent = input.agent_id.unwrap_or(row.agent_id);
    // Admission pins the exact revision authorized by run-now. An edit must
    // neither strand that receipt nor authorize a different execution.
    if native && row.manual_run_requested_at.is_some() {
        return Err(conflict(
            "Wait for the pending manual run or pause the Goal before editing.",
        ));
    }
    let transfer = agent != row.agent_id;
    if row.is_weekly_retrospective
        && (transfer
            || sent("description")
            || sent("referrer")
            || sent("referrer_max_reminders")
            || sent("parent_goal_id")
            || sent("process_definition_id")
            || input.cycle_delay_seconds.is_some()
            || (sent("recurrence") && input.recurrence.is_none()))
    {
        return Err(conflict(
            "The self-learning Goal's assignment and purpose are managed by Galaris.",
        ));
    }
    if sent("category_id") && sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM public.goals g JOIN public.goal_categories c ON c.id=g.category_id
         WHERE g.id=$1 AND c.deleted_at IS NULL AND c.created_by IS DISTINCT FROM $2)",
    ).bind(id).bind(operator).fetch_one(&mut **tx).await? {
        return Err(conflict("This Goal's category belongs to another user."));
    }
    let enabled = input.schedule_enabled.unwrap_or(row.schedule_enabled);
    let schedule_changed = input.schedule.as_ref().is_some_and(|s| s != &row.schedule.0);
    let schedule = input.schedule.unwrap_or(row.schedule.0);
    if !windows::valid(enabled, &schedule) {
        return Err(conflict("Invalid Goal schedule."));
    }
    let delay = if sent("cycle_delay_seconds") {
        input.cycle_delay_seconds
    } else {
        row.cycle_delay_seconds
    };
    let parent = if sent("parent_goal_id") {
        input.parent_goal_id
    } else {
        row.parent_goal_id
    };
    let (recurrence, recurrence_changed) = if sent("recurrence") {
        let value = input
            .recurrence
            .map(serde_json::to_value)
            .transpose()
            .map_err(|_| bad())?;
        let changed = value != row.recurrence;
        (value, changed)
    } else {
        (row.recurrence, false)
    };
    let mut facts = vec![Fact::GoalUpdated];
    if recurrence_changed || schedule_changed || enabled != row.schedule_enabled
        || delay != row.cycle_delay_seconds || parent != row.parent_goal_id
    {
        facts.push(Fact::GoalCadenceChanged);
    }
    if u8::from(delay.is_some()) + u8::from(parent.is_some()) + u8::from(recurrence.is_some()) != 1
        || (enabled && parent.is_some())
    {
        return Err(conflict("A Goal requires exactly one compatible trigger."));
    }
    let definition = if sent("process_definition_id") {
        input.process_definition_id
    } else {
        row.process_definition_id
    };
    if native && row.is_weekly_retrospective
        && recurrence.as_ref().is_none_or(|r| r["frequency"] != "WEEKLY")
    {
        return Err(conflict(
            "This Goal scheduling mode is not available in the native runtime.",
        ));
    }
    if sent("parent_goal_id") {
        validate_parent(tx, actor, global, id, parent, enabled).await?;
    }
    if transfer {
        lock_managed_agent(tx, agent, operator, global).await?;
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.goal_cycles WHERE goal_id=$1) OR EXISTS(
             SELECT FROM public.goals WHERE id=$1 AND referrer_agent_id=$2)",
        )
        .bind(id)
        .bind(agent)
        .fetch_one(&mut **tx)
        .await?
        {
            return Err(conflict(
                "The selected Goal owner is incompatible with its history or referrer.",
            ));
        }
    }
    if sent("process_definition_id") || transfer {
        let selected_by_agent = process.as_ref().is_some_and(|p| {
            p.agent == agent && Some(p.definition) == definition
        });
        if process.is_some() && !selected_by_agent {
            return Err(conflict("Process selection changed."));
        }
        validate_process(
            tx,
            actor,
            agent,
            definition,
            !selected_by_agent && (transfer || definition != row.process_definition_id),
        )
        .await?;
    }
    if let Some(refer) = input.referrer {
        if transfer
            || row.referrer_connection_id != Some(refer.connection_id)
            || row.referrer_user_id.as_deref() != Some(refer.user_id.trim())
        {
            let (requester, platform) = refer.resolve(tx, agent, native).await?;
            facts.push(Fact::GoalReferrerChanged);
            sqlx::query("UPDATE public.goals SET requester_user_id=$2,referrer_type='MESSENGER',referrer_agent_id=NULL,
                referrer_connection_id=$3,referrer_user_id=$4,referrer_display_name=$5,referrer_platform=$6 WHERE id=$1")
                .bind(id).bind(requester).bind(refer.connection_id).bind(refer.user_id.trim())
                .bind(refer.display_name.trim()).bind(platform).execute(&mut **tx).await?;
        }
    } else if transfer && row.referrer_type.as_deref() == Some("MESSENGER") {
        let connection = row
            .referrer_connection_id
            .ok_or_else(|| conflict("Select a new Messenger referrer."))?;
        let identity = row.referrer_user_id.as_deref().unwrap_or_default();
        if native {
            native_referrer(tx, agent, connection, identity).await?;
        } else {
            referrers::resolve(tx, agent, connection, identity).await?;
        }
    }
    let title = input
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| *title != row.title);
    if title.is_some_and(|v| {
        v.is_empty() || v.chars().count() > 400 || v.contains('\0') || !editorial::safe_text(v)
    }) {
        return Err(bad());
    }
    let description = input
        .description
        .as_deref()
        .map(|text| goal_description(text).ok_or_else(bad))
        .transpose()?;
    if title.is_some() {
        snapshot_cycle_titles(tx, id).await?;
    }
    if title.is_some() || input.tracking_content.is_some() {
        document::update_goal_tracking_as(
            tx,
            operator,
            global,
            row.agent_id,
            id,
            row.tracking_document_id,
            title,
            input.tracking_content.as_deref(),
        )
        .await?;
    }
    if transfer {
        document::transfer_goal_tracking(tx, id, row.tracking_document_id, row.agent_id, agent)
            .await?;
    }
    sqlx::query(
        "WITH last_cycle AS (SELECT verdict,coalesce(process_finished_at,work_finished_at) AS finished
            FROM public.goal_cycles WHERE goal_id=$1 ORDER BY sequence DESC LIMIT 1)
         UPDATE public.goals SET title=coalesce($2,title),description=coalesce($3,description),agent_id=$4,
         category_id=CASE WHEN $5 THEN $6 ELSE category_id END,process_definition_id=$7,parent_goal_id=$8,
         recurrence=$9,schedule_enabled=$10,schedule=$11,referrer_max_reminders=coalesce($12,referrer_max_reminders),
         next_cycle_at=CASE WHEN status='COMPLETED' OR cycle_delay_seconds IS NOT DISTINCT FROM $13 THEN next_cycle_at
              WHEN $13::integer IS NULL THEN NULL
              WHEN EXISTS(SELECT FROM last_cycle WHERE verdict='CONTINUE' AND finished IS NOT NULL)
                   THEN (SELECT finished FROM last_cycle)+$13 * interval '1 second'
              WHEN status='ACTIVE' AND NOT EXISTS(SELECT FROM last_cycle) THEN statement_timestamp()
              ELSE next_cycle_at END,
         cycle_delay_seconds=$13,updated_by=$14,updated_at=statement_timestamp(),revision=revision+1 WHERE id=$1",
    ).bind(id).bind(title).bind(description).bind(agent).bind(sent("category_id")).bind(input.category_id)
        .bind(definition).bind(parent).bind(recurrence).bind(enabled).bind(sqlx::types::Json(schedule))
        .bind(input.referrer_max_reminders).bind(delay).bind(operator).execute(&mut **tx).await?;
    calendar::sync_plan(tx, id, row.status == "ACTIVE").await?;
    crate::app::memory::stage_goal_projections(tx, &[id]).await?;
    Ok(facts)
}
