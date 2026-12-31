//! A recovery request belongs to one active physical generation, not merely
//! to the Work ID. Only the worker holding both leases can interrupt it.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(Deserialize)]
pub(super) struct Command {
    run_id: Uuid,
    request_id: Uuid,
    expected_control_version: u32,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Control {
    run_id: Uuid,
    request_id: Uuid,
    version: u32,
    state: Status,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Status {
    Requested,
    Accepted,
    Refused,
}

#[derive(FromRow)]
struct Active {
    work_id: Uuid,
    attempt: Uuid,
    run: String,
    generation: Option<Uuid>,
    control: Option<Value>,
}

impl Active {
    fn control(&self) -> Option<Control> {
        let value: Control = serde_json::from_value(self.control.clone()?).ok()?;
        (value.run_id.to_string() == self.run).then_some(value)
    }
}

// Text generations with no tools or a sealed, completed batch. No Claude checkpoint,
// external dispatch, planner, synthesizer or unsettled tool execution.
const ACTIVE: &str = r#"
SELECT w.id work_id,a.id attempt,a.data#>>'{agent_run,request_run_id}' AS run,
       a.data->'call_recovery' AS control, current_call.id AS generation
FROM public.work w
JOIN public.work_attempts a ON a.work_id=w.id AND a.lease_token=w.lease_token
  AND a.worker_id=$2 AND a.attempt_number=w.attempt_count AND a.phase='DISPATCH'
  AND a.status='CLAIMED' AND a.finished_at IS NULL
LEFT JOIN LATERAL (
    SELECT c.id FROM public.llm_calls c
    JOIN public.llm_inference_attempts ia ON ia.id=c.inference_attempt_id
        AND ia.status='running' AND ia.lease_expires_at>clock_timestamp()
    JOIN public.llm_inferences i ON i.id=ia.inference_id AND i.generation=ia.number
        AND i.status='running' AND to_jsonb(i.id)=a.data#>'{native_text,inference_id}'
        AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(w.lease_token)
    WHERE c.work_id=w.id AND c.work_attempt_id=a.id AND c.status='running'
      AND c.agent_id=w.agent_id AND c.purpose='agent.exec'
      AND to_jsonb(c.agent_run_id)=a.data#>'{agent_run,request_run_id}'
      AND (a.data#>>'{call_recovery,state}' IS DISTINCT FROM 'accepted'
           OR a.data->'native_recovery_call' IS DISTINCT FROM to_jsonb(c.id))
      AND (SELECT count(*) FROM public.llm_calls p WHERE p.agent_run_id=c.agent_run_id
           AND p.agent_id=w.agent_id AND p.work_id=w.id AND p.purpose='agent.exec')
          < CASE WHEN jsonb_typeof(a.data#>'{agent_run,request_limit}')='number'
             THEN (a.data#>'{agent_run,request_limit}')::numeric ELSE 0 END
    ORDER BY c.started_at DESC LIMIT 1
) current_call ON true
WHERE w.id=ANY($1) AND w.status='EXEC' AND w.deleted_at IS NULL
  AND NOT w.paused AND NOT w.cancel_requested AND w.lease_owner=$2
  AND w.lease_expires_at>clock_timestamp()
  AND w.data->'_agent_run_identity'=a.data->'agent_run'
  AND a.data#>>'{agent_run,driver_code}'='internal'
  AND a.data#>'{agent_run,local_interrupt}'='true'::jsonb
  AND a.data#>'{agent_run,call_recovery}'='true'::jsonb
  AND NOT a.data ? 'native_pending_effect'
  AND a.data#>>'{agent_run,request_run_id}' IS NOT NULL
  AND (NOT (a.data ? 'native_tools') OR jsonb_typeof(a.data#>'{native_tools,recovery}')='string')
  AND NOT (a.data ? 'agent_checkpoint' OR a.data ? 'native_wait' OR w.data ? '_agent_run_checkpoint')
"#;

pub(super) async fn annotate(db: &mut PgConnection, rows: &mut [Value]) -> Result<(), sqlx::Error> {
    let ids: Vec<Uuid> = rows
        .iter()
        .filter(|row| {
            row["phase"] == "EXEC" && row["operational"]["operational_state"] == "RUNNING"
        })
        .filter_map(|row| row["work_id"].as_str()?.parse().ok())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let active = sqlx::query_as::<_, Active>(ACTIVE)
        .bind(ids)
        .bind(super::native_text::WORKER)
        .fetch_all(db)
        .await?;
    for item in active {
        if let Some(row) = rows.iter_mut().find(|row| {
            row["work_id"] == json!(item.work_id)
                && row["run_id"] == item.run
                && row["latest_attempt"]["id"] == json!(item.attempt)
        }) {
            row["call_recovery_supported"] = json!(item.generation.is_some());
            row["call_recovery"] = json!(item.control());
        }
    }
    Ok(())
}

pub(super) enum Conflict {
    Missing,
    Unavailable,
    Stale,
    Database(sqlx::Error),
}
impl From<sqlx::Error> for Conflict {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

pub(super) async fn request(
    db: &mut PgConnection,
    scope: super::native_read::Scope,
    work: Uuid,
    command: Command,
) -> Result<Control, Conflict> {
    let visible = sqlx::query_scalar::<_, Uuid>(
        "SELECT w.id FROM public.work w JOIN public.agents a ON a.id=w.agent_id
         WHERE w.id=$1 AND w.deleted_at IS NULL AND a.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    )
    .bind(work)
    .bind(scope.global)
    .bind(scope.user)
    .fetch_optional(&mut *db)
    .await?;
    if visible.is_none() {
        return Err(Conflict::Missing);
    }
    let active = sqlx::query_as::<_, Active>(sqlx::AssertSqlSafe(format!("{ACTIVE} FOR UPDATE OF a")))
        .bind([work])
        .bind(super::native_text::WORKER)
        .fetch_optional(&mut *db)
        .await?
        .ok_or(Conflict::Unavailable)?;
    if active.run != command.run_id.to_string() {
        return Err(Conflict::Stale);
    }
    let previous = active.control();
    if let Some(control) = previous.as_ref() {
        if control.request_id == command.request_id {
            return Ok(previous.unwrap());
        }
        if control.state == Status::Requested {
            return Err(Conflict::Stale);
        }
    } else if active.control.is_some() {
        return Err(Conflict::Unavailable);
    }
    if command.expected_control_version != previous.map_or(0, |state| state.version) {
        return Err(Conflict::Stale);
    }
    let generation = active.generation.ok_or(Conflict::Unavailable)?;
    let control = Control {
        run_id: command.run_id,
        request_id: command.request_id,
        version: command
            .expected_control_version
            .checked_add(1)
            .ok_or(Conflict::Stale)?,
        state: Status::Requested,
    };
    let patch = json!({"call_recovery":control,"native_recovery_call":generation});
    sqlx::query("UPDATE public.work_attempts
                 SET data=coalesce(nullif(data,'null'::jsonb),'{}'::jsonb)||$2::jsonb WHERE id=$1")
        .bind(active.attempt).bind(patch).execute(&mut *db).await?;
    super::control::wake_owner(db, work).await?;
    Ok(control)
}

/// Only an isolated direct text execution can park a resumable request.
/// The caller has already locked this Work and its management scope.
pub(super) async fn hold_active(
    db: &mut PgConnection,
    id: Uuid,
    user: i32,
    paused: bool,
) -> Result<bool, sqlx::Error> {
    if paused {
        return sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.work w JOIN public.work_attempts a
            ON a.work_id=w.id AND a.lease_token=w.lease_token AND a.worker_id=$2
            WHERE w.id=$1 AND w.status='EXEC' AND w.paused AND NOT w.cancel_requested
              AND a.data ? 'native_pause_by' AND a.status='CLAIMED' AND a.finished_at IS NULL)",
        )
        .bind(id)
        .bind(super::native_text::WORKER)
        .fetch_one(db)
        .await;
    }
    let Some(attempt) = hold_target(db, id, true).await? else {
        return Ok(false);
    };
    sqlx::query("UPDATE public.work_attempts SET data=data||jsonb_build_object('native_pause_by',$2::integer) WHERE id=$1")
        .bind(attempt).bind(user).execute(db).await?;
    Ok(true)
}

/// Use the same eligibility for advertised controls and the locked command.
pub(super) async fn hold_target(
    db: &mut PgConnection,
    id: Uuid,
    lock: bool,
) -> Result<Option<Uuid>, sqlx::Error> {
    // Claude generations are detached from the parent inference. Only pause
    // while the gateway is waiting for the model, between committed effects.
    // Never advertise Rig's single-call recovery for an SDK session.
    let mut claude = String::from(
        r#"SELECT a.id FROM public.work w
        JOIN public.work_attempts a ON a.work_id=w.id AND a.lease_token=w.lease_token
        JOIN public.llm_inferences i ON i.id=CASE WHEN pg_input_is_valid(a.data#>>'{native_text,inference_id}','uuid')
          THEN (a.data#>>'{native_text,inference_id}')::uuid END
        JOIN public.llm_inference_attempts ia ON ia.inference_id=i.id AND ia.number=i.generation
        WHERE w.id=$1 AND w.status='EXEC' AND NOT w.paused AND NOT w.cancel_requested
          AND w.deleted_at IS NULL AND w.lease_owner=$2 AND w.lease_expires_at>clock_timestamp()
          AND w.parent_id IS NULL AND w.goal_id IS NULL AND w.source_work_id IS NULL
          AND w.project_task_id IS NULL AND w.topic_id IS NULL AND w.contact_memory_item_id IS NULL
          AND w.requester_user_id=(SELECT user_id FROM public.agents WHERE id=w.agent_id AND deleted_at IS NULL)
          AND w.requester_agent_id IS NULL AND NOT w.auto_approve AND w.plan IS NULL
          AND w.messenger_connection_id IS NULL AND w.message_platform IS NULL
          AND w.messenger_message_id IS NULL AND w.message_group_id IS NULL
          AND (w.messages IS NULL OR w.messages='[]')
          AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)
          AND w.data->>'organization'='direct' AND w.data->'_agent_run_identity'=a.data->'agent_run'
          AND a.phase='DISPATCH' AND a.worker_id=$2 AND a.attempt_number=w.attempt_count
          AND a.status='CLAIMED' AND a.finished_at IS NULL
          AND a.data#>>'{agent_run,driver_code}'='claude_embedded'
          AND NOT a.data ?| ARRAY['native_pending_effect','native_wait','native_children',
              'native_synthesis_children','native_chat_work_link','native_text_only','agent_checkpoint']
          AND (a.data->'native_exec_forced'='true' OR
              (w.data#>'{execution_scope,grants}'='[]' AND w.dispatch_result#>>'{decision,route}'='EXEC'
               AND w.dispatch_result#>>'{decision,organization}'='direct'
               AND w.dispatch_result#>>'{decision_inference,inference_id}' IS NOT NULL))
          AND NOT EXISTS (SELECT FROM public.work child WHERE (child.parent_id=w.id OR child.source_work_id=w.id)
                      AND NOT COALESCE(NOT child.ai AND child.parent_id=child.source_work_id
                          AND NOT child.data ? 'plan_step' AND child.data#>>'{awaiting_reply,kind}'='process',false))
          AND (NOT a.data ? 'native_mutations' OR a.data ? 'native_tools')
          AND (NOT a.data ? 'native_tools' OR (a.data#>'{native_tools,effects,0}' IS NOT NULL
               AND jsonb_typeof(a.data#>'{native_tools,record}')='string'))
          AND i.status='running' AND ia.status='running' AND ia.lease_expires_at>clock_timestamp()
          AND i.authority->'manual_driver'='true' AND i.requester_user_id=w.requester_user_id
          AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(w.lease_token)
          AND i.authority#>'{origin_claim,claim}'=a.data#>'{native_text,claim}'
          AND EXISTS (SELECT FROM public.llm_calls c
              JOIN public.llm_call_events e ON e.call_id=c.id AND e.sequence=1
              WHERE c.work_id=w.id AND c.work_attempt_id=a.id AND c.agent_id=w.agent_id
                AND c.agent_run_id::text=a.data#>>'{agent_run,request_run_id}'
                AND c.purpose='agent.exec' AND c.status='running' AND c.deleted_at IS NULL
                AND c.inference_attempt_id IS NULL AND c.tool_calls='[]'
                AND e.payload#>'{producer,parent,attempt_id}'=to_jsonb(ia.id))
          AND (SELECT count(*) FROM public.llm_calls c WHERE c.work_id=w.id
              AND c.agent_id=w.agent_id AND c.purpose IN ('agent.exec','memory.conversation_summary')
              AND c.agent_run_id::text=a.data#>>'{agent_run,request_run_id}')
              < CASE WHEN jsonb_typeof(a.data#>'{agent_run,request_limit}')='number'
                THEN (a.data#>>'{agent_run,request_limit}')::numeric ELSE 0 END"#,
    );
    if lock {
        claude.push_str(" FOR UPDATE OF a");
    }
    if let Some(attempt) = sqlx::query_scalar(sqlx::AssertSqlSafe(claude.as_str()))
        .bind(id)
        .bind(super::native_text::WORKER)
        .fetch_optional(&mut *db)
        .await?
    {
        return Ok(Some(attempt));
    }
    let mut eligible=format!("{ACTIVE}
        AND w.parent_id IS NULL AND w.goal_id IS NULL AND w.source_work_id IS NULL
        AND w.requester_user_id IS NOT NULL AND w.requester_agent_id IS NULL
        AND NOT w.auto_approve AND w.plan IS NULL AND w.messenger_connection_id IS NULL
        AND w.message_platform IS NULL
        AND w.messenger_message_id IS NULL AND w.data->>'organization'='direct'
        AND (NOT (a.data ?| ARRAY['native_tools','native_mutations']) OR (
            NOT (a.data ? 'native_text_only') AND (a.data->'native_exec_forced'='true'
              OR (w.project_task_id IS NULL AND w.data#>'{{execution_scope,grants}}'='[]'::jsonb))
            AND w.requester_user_id=(SELECT user_id FROM public.agents WHERE id=w.agent_id)
            AND jsonb_typeof(a.data#>'{{native_tools,record}}')='string'
            AND a.data#>'{{native_tools,effects,0}}' IS NOT NULL
            ))
        AND (a.data->'native_exec_forced'='true'::jsonb OR (
           w.dispatch_result#>>'{{decision,route}}'='EXEC' AND w.dispatch_result#>>'{{decision,organization}}'='direct'
           AND w.dispatch_result#>>'{{decision_inference,inference_id}}' IS NOT NULL
           AND (a.attempt_number=2 OR a.data#>'{{agent_run,retry_dispatch}}'=w.dispatch_result#>'{{decision_inference,inference_id}}')))
        AND NOT (a.data ? 'native_chat_work_link')
        AND NOT EXISTS(SELECT FROM public.work child WHERE (child.parent_id=w.id OR child.source_work_id=w.id)
                      AND NOT COALESCE(NOT child.ai AND child.parent_id=child.source_work_id
                          AND NOT child.data ? 'plan_step' AND child.data#>>'{{awaiting_reply,kind}}'='process',false))
        AND NOT EXISTS(SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)");
    if lock {
        eligible.push_str(" FOR UPDATE OF a");
    }
    let Some(active) = sqlx::query_as::<_, Active>(sqlx::AssertSqlSafe(eligible.as_str()))
        .bind([id])
        .bind(super::native_text::WORKER)
        .fetch_optional(&mut *db)
        .await?
    else {
        return Ok(None);
    };
    if active.generation.is_none()
        || active
            .control()
            .is_some_and(|control| control.state == Status::Requested)
    {
        return Ok(None);
    }
    Ok(Some(active.attempt))
}
