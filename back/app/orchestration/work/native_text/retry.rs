//! Explicit retry of native text. Interrupted tool turns can only replay sealed results.

use super::*;
use crate::app::orchestration::work::native_read::Scope;
use sqlx::Acquire;
mod approval;
mod dispatch;
pub(in crate::app::orchestration::work) use approval::wake as wake_approvals;

#[derive(FromRow)]
struct Candidate {
    revision: i32,
    status: String,
    agent_id: i32,
    owner: i32,
    requester: Option<i32>,
    project_task_id: Option<i32>,
    previous_status: Option<String>,
    objective: Option<String>,
    objective_media_type: String,
    effort: Option<String>,
    dispatched: bool,
    text_only: bool,
    reasoning_effort_override: Option<String>,
    cost: f64,
    data: Option<Value>,
    count: i32,
    previous: Option<Uuid>,
    waiting: Option<Value>,
    children: Option<Value>,
    interrupted_tools: bool,
    claude: bool,
    paused_request: Option<Value>,
    previous_inference: Option<Uuid>,
    paused_claim: Option<Value>,
    chat: bool,
    related: Option<Value>,
    compatible: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    previous_attempt: Uuid,
    requested_by: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role_id: Option<i32>,
}

async fn lock(
    tx: &mut Tx<'_>,
    id: Uuid,
    scope: Option<Scope>,
) -> Result<Option<Candidate>, LaunchError> {
    let mut candidate = sqlx::query_as::<_, Candidate>(
        r#"SELECT t.revision,t.status::text,t.agent_id,a.user_id AS owner,t.requester_user_id AS requester,
                  t.objective,t.objective_media_type,t.project_task_id,
                  previous.status::text AS previous_status,
                  CASE WHEN previous.dispatched THEN t.effort ELSE t.forced_effort END AS effort,
                  previous.dispatched IS TRUE AS dispatched,previous.text_only IS TRUE AS text_only,t.reasoning_effort_override,
                  t.cost,t.data,t.attempt_count AS count,previous.id AS previous,
                  previous.waiting,previous.children,previous.paused_request, previous.paused_claim,
                  previous.inference AS previous_inference,
                  previous.interrupted_tools IS TRUE AS interrupted_tools,
                  previous.claude IS TRUE AS claude,
                  previous.chat IS TRUE AS chat,t.dispatch_result->'related' AS related,
                  COALESCE((t.lease_token IS NULL AND t.lease_expires_at IS NULL AND NOT t.cancel_requested
                    AND NOT t.auto_approve AND t.goal_id IS NULL AND t.plan IS NULL
                    AND t.parent_id IS NULL AND t.source_work_id IS NULL AND t.requester_agent_id IS NULL
                    AND ((t.contact_memory_item_id IS NULL) OR previous.chat)
                    AND ((t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
                      AND t.message_platform IS NULL AND t.message_group_id IS NULL
                      AND previous.chat IS NOT TRUE AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=t.id))
                     OR (previous.chat AND t.message_platform='internal'
                         AND previous.dispatched AND t.project_task_id IS NULL AND t.requester_user_id=a.user_id
                         AND ((t.attempt_count=2 AND previous.children IS NOT NULL AND t.status='DISPATCH')
                           OR ((previous.interrupted_tools OR previous.failed_without_tools) AND previous.status='ERROR'
                               AND (t.status='ERROR' OR (t.status='DISPATCH'
                                 AND t.data#>'{native_retry,previous_attempt}'=to_jsonb(previous.id)))))))
                    AND (t.messages IS NULL OR t.messages='[]'::jsonb)
                    AND ((t.forced_route='EXEC' AND t.forced_effort IN ('standard','high'))
                         OR (t.forced_route IS NULL AND t.forced_effort IS NOT DISTINCT FROM 'standard')
                         OR ((t.forced_route IS NULL OR t.forced_route='EXEC')
                           AND t.effort=coalesce(t.forced_effort,'standard') AND jsonb_typeof(t.data#>'{execution_scope,grants}')='array'
                           AND t.dispatch_result->'policy_notes'='["Dispatcher model not configured"]'::jsonb
                           AND previous.text_only IS TRUE)
                         OR previous.dispatched IS TRUE) IS TRUE
                    AND NOT EXISTS (SELECT FROM public.work child WHERE (child.parent_id=t.id OR child.source_work_id=t.id)
                         AND NOT COALESCE(previous.children ? child.id::text,false)
               AND NOT COALESCE(NOT child.ai AND child.parent_id=child.source_work_id
                   AND NOT child.data ? 'plan_step' AND child.data#>>'{awaiting_reply,kind}'='process',false))
                    AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
                                     AND (newer.attempt_number>t.attempt_count OR newer.status='CLAIMED'))
                   ),false) AS compatible
           FROM public.work t JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
           LEFT JOIN LATERAL (
                SELECT p.id, i.id AS inference, p.status,
                    NOT (p.data ? 'native_exec_forced') AS dispatched,
                    p.data ? 'native_chat_work_link' AS chat,
                    i.authority->'manual_driver'='true'::jsonb AS claude,
                    (p.data->'native_text_only'='true'::jsonb
                     AND p.data#>'{agent_run,native_text_only}'='true'::jsonb) AS text_only,
                    (i.status='interrupted' OR p.status='CANCELLED') AND p.data ? 'native_tools' AS interrupted_tools,
                    recovery.failed_without_tools,
                    CASE WHEN p.status='WAITING_APPROVAL' THEN p.data->'native_wait' END AS waiting,
                    CASE WHEN p.status='WAITING_CHILDREN' THEN p.data->'native_children' END AS children,
                    CASE WHEN p.status IN ('CANCELLED','WAITING_APPROVAL','WAITING_CHILDREN')
                           OR (i.status='interrupted' AND p.data ? 'native_tools') OR recovery.failed_without_tools
                           OR i.authority->'manual_driver'='true'::jsonb THEN i.request END AS paused_request,
                    p.data#>'{native_text,claim}' AS paused_claim
                FROM public.work_attempts p JOIN public.llm_inferences i
                   ON i.id=CASE WHEN pg_input_is_valid(p.data#>>'{native_text,inference_id}','uuid')
                                 THEN (p.data#>>'{native_text,inference_id}')::uuid END
                   AND to_jsonb(i.id)=p.data#>'{native_text,inference_id}'
                CROSS JOIN LATERAL (
                    SELECT p.status='ERROR' AND NOT p.data ? 'native_exec_forced'
                       AND i.status IN ('failed','interrupted') AND i.requester_user_id=t.requester_user_id
                       AND NOT p.data ?| ARRAY['agent_checkpoint','native_tools','native_wait','native_mutations',
                                              'native_children','native_synthesis_children','native_restore_from']
                       AND NOT EXISTS (SELECT FROM public.llm_calls c WHERE c.work_attempt_id=p.id
                         AND (c.status='running' OR c.tool_calls<>'[]'::jsonb
                              OR c.finish_reason IN ('tool_use','pause_turn'))) AS failed_without_tools
                ) recovery
                WHERE p.work_id=t.id AND p.attempt_number=t.attempt_count AND p.attempt_number>=2
                    AND NOT p.data ? 'native_pending_effect'
                    AND p.worker_id=$4 AND p.phase='DISPATCH' AND p.finished_at IS NOT NULL
                    AND (p.data->'native_exec_forced'='true'::jsonb OR (
                       NOT (p.data ?| ARRAY['native_exec_forced','native_text_only','native_wait'])
                       AND t.dispatch_result @> '{"success":true,"driver_code":"internal","decision":{"route":"EXEC"}}'::jsonb
                       AND t.dispatch_result#>'{decision,organization}'=t.data->'organization'
                       AND t.dispatch_result#>'{decision,effort}'=to_jsonb(t.effort)
                       AND t.dispatch_result#>'{decision,language}'=t.data->'language'
                       AND t.dispatch_result#>'{decision_inference,inference_id}' IS NOT NULL
                       AND t.effort IN ('standard','high') AND p.data#>'{agent_run,effort}'=to_jsonb(t.effort)
                       AND p.data#>'{agent_run,execution_inference_id}'=to_jsonb(i.id)
                       AND (t.forced_route IS NULL OR t.forced_route='EXEC')
                       AND (t.forced_effort IS NULL OR (t.forced_route IS NULL AND t.forced_effort='high' AND t.effort='high'))
                       AND (to_jsonb(p.attempt_number-1)=COALESCE(t.data->'native_dispatch_number','1'::jsonb)
                            OR p.data#>'{agent_run,retry_dispatch}'=t.dispatch_result#>'{decision_inference,inference_id}')
                    ))
                    AND (
                      ((p.status='WAITING_APPROVAL' AND p.data ? 'native_wait'
                          OR p.status='WAITING_CHILDREN' AND p.data ? 'native_children'
                          AND p.data->'native_child_result'=t.execution_result AND p.data->>'native_parent_objective'=t.objective
                          AND p.data ? 'native_tools' AND (p.data->'native_exec_forced'='true'
                            OR (p.attempt_number=2 AND NOT p.data ? 'native_mutations'
                                AND t.project_task_id IS NULL AND t.requester_user_id=a.user_id)))
                         AND i.status='paused' AND t.status='DISPATCH' AND t.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id))
                      OR (((p.status='ERROR' AND i.status='interrupted') OR
                            (p.status='CANCELLED' AND p.data ? 'native_pause_by' AND t.status='DISPATCH'
                             AND t.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id)
                             AND i.status IN ('completed','failed','stopped','interrupted')))
                        AND (p.data->'native_exec_forced'='true' OR (t.project_task_id IS NULL
                            AND jsonb_typeof(t.data#>'{execution_scope,grants}')='array'))
                        AND NOT(p.data ?| ARRAY['agent_checkpoint','native_wait','native_text_only','native_children'])
                        AND jsonb_typeof(p.data#>'{native_tools,record}')='string'
                        AND (jsonb_typeof(p.data#>'{native_tools,recovery}')='string'
                             OR (p.status='CANCELLED' AND p.data ? 'native_pause_by'
                                 AND p.data#>>'{native_text,claim,driver}'='claude_embedded'))
                        AND p.data#>'{native_tools,effects,0}' IS NOT NULL
                        AND t.requester_user_id=a.user_id)
                      OR ((p.status='ERROR' OR (p.status='CANCELLED' AND p.data ? 'native_pause_by'
                        AND t.status='DISPATCH' AND t.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id)))
                        AND i.status IN ('completed','failed','stopped','interrupted')
                        AND NOT(p.data ?| ARRAY['agent_checkpoint','native_tools','native_wait','native_mutations']))
                    )
                    AND ((p.data#>>'{native_text,claim,driver}'='internal'
                            AND i.authority->'manual_driver' IS DISTINCT FROM 'true'::jsonb)
                        OR (p.data#>>'{native_text,claim,driver}'='claude_embedded'
                            AND i.authority->'manual_driver'='true'::jsonb
                            AND t.requester_user_id=a.user_id AND t.project_task_id IS NULL
                            AND i.requester_user_id=t.requester_user_id
                            AND NOT (p.data ?| ARRAY['agent_checkpoint','native_wait','native_text_only'])
                            AND (recovery.failed_without_tools
                              OR (p.status='CANCELLED' AND p.data ? 'native_pause_by'
                                AND NOT (p.data ?| ARRAY['native_children','native_chat_work_link','native_synthesis_children'])
                                AND (NOT p.data ? 'native_exec_forced' OR t.dispatch_result->>'driver_code'='claude_embedded'))
                              OR (p.status='ERROR' AND NOT p.data ? 'native_mutations' AND p.data->'native_exec_forced'='true'::jsonb
                               AND t.dispatch_result->>'driver_code'='claude_embedded'
                               AND NOT (p.data ?| ARRAY['native_tools','native_children','native_chat_work_link'])
                               AND NOT EXISTS (SELECT FROM public.llm_calls c WHERE c.work_attempt_id=p.id
                                 AND (c.status='running' OR c.tool_calls<>'[]'::jsonb
                                      OR c.finish_reason IN ('tool_use','pause_turn'))))
                              OR (p.status='WAITING_CHILDREN' AND NOT p.data ? 'native_mutations' AND p.attempt_number=2
                                AND (NOT p.data ? 'native_exec_forced' OR t.dispatch_result->>'driver_code'='claude_embedded')
                                AND EXISTS (SELECT FROM public.llm_calls c
                                   WHERE c.work_attempt_id=p.id AND c.work_id=t.id AND c.agent_id=t.agent_id
                                     AND c.agent_run_id::text=p.data#>>'{native_text,claim,run_id}'
                                     AND c.status='completed' AND c.finish_reason='tool_use'
                                     AND c.deleted_at IS NULL AND c.purpose='agent.exec'
                                     AND c.tool_calls#>>'{0,status}'='completed'
                                     AND c.tool_calls#>>'{0,name}' IN ('work_run','messenger_send_message_to_user')
                                     AND c.tool_calls#>'{0,name}'=p.data#>'{native_tools,effects,-1,tool_name}'
                                     AND c.tool_calls#>'{0,id}'=p.data#>'{native_tools,effects,-1,operation_id}')))))
                    AND p.data#>'{native_text,claim,work_id}'=to_jsonb(t.id)
                    AND p.data#>'{native_text,claim,attempt_id}'=to_jsonb(p.id)
                    AND i.request->>'purpose'='agent.exec' AND i.request#>>'{output,kind}'='text'
                    AND i.request->'history'='[]'::jsonb
                    AND i.authority->>'source_kind'='work' AND i.authority->'source_id'=to_jsonb(t.id)
                    AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(p.lease_token)
                    AND i.authority#>'{origin_claim,claim}'=p.data#>'{native_text,claim}'
                    AND p.data #> ARRAY['agent_inference_receipts',i.id::text]=jsonb_build_object(
                         'run_id',i.request->'run_id','status',i.status)
           ) previous ON true
           WHERE t.id=$1 AND t.deleted_at IS NULL AND ($2 OR a.user_id=$3)
           FOR NO KEY UPDATE OF t FOR SHARE OF a"#,
    )
    .bind(id)
    .bind(scope.is_none_or(|scope| scope.global))
    .bind(scope.map(|scope| scope.user))
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(work) = &mut candidate
        && let Some(request) = work.paused_request.take()
    {
        let id = work.previous_inference.ok_or(LaunchError::Forbidden)?;
        work.paused_request = Some(crate::app::inference::store::hydrate_input(id, request)
            .await.map_err(|_| InferenceError::Storage)?);
    }
    Ok(candidate)
}

impl Candidate {
    async fn execution(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
    ) -> Result<(Uuid, Effort, String, Value), LaunchError> {
        let previous = self
            .previous
            .filter(|_| self.compatible)
            .ok_or(LaunchError::Unsupported)?;
        // A missing requested effort is accepted only with the verified
        // text-only decision. Never promote it to a tool-enabled executor.
        let effort = match self.effort.as_deref() {
            None => Effort::Standard,
            Some(value) => {
                explicit_exec_effort(Some("EXEC"), Some(value)).ok_or(LaunchError::Unsupported)?
            }
        };
        let mut data = self.data.clone().unwrap_or_else(|| json!({}));
        let fields = data.as_object_mut().ok_or(LaunchError::Unsupported)?;
        let organization = fields.remove("organization");
        if organization != Some(json!("direct"))
            && !(self.dispatched && self.previous_status.as_deref() == Some("ERROR")
                && organization == Some(json!("tracked")))
        {
            return Err(LaunchError::Unsupported);
        }
        fields.remove("native_retry");
        fields.remove("native_dispatch_number");
        if self.children.is_some() {
            fields.remove("collab_context");
            fields.remove("collab_rounds");
        }
        if !self.cost.is_finite() || self.cost < 0.0 {
            return Err(LaunchError::Unsupported);
        }
        if self.chat {
            // Replay only the frozen prompt admitted under the linked
            // dispatcher. Chat objectives include a separate source block.
            let objective = self
                .paused_request
                .as_ref()
                .and_then(|r| r["prompt"].as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or(LaunchError::Forbidden)?;
            return Ok((previous, effort, objective.to_owned(), data));
        }
        if data.get("native_service_skill").is_some() {
            if self.children.is_some()
                || self.dispatched
                || skill_admission::authorized(tx, self.agent_id, id)
                    .await?
                    .is_none()
            {
                return Err(LaunchError::Forbidden);
            }
            let objective = self.objective.clone().ok_or(LaunchError::Unsupported)?;
            return Ok((previous, effort, objective, data));
        }
        if !text_metadata(&data) {
            return Err(LaunchError::Unsupported);
        }
        let objective = plain_objective(
            self.objective.as_deref().unwrap_or_default(),
            &self.objective_media_type,
        )
        .ok_or(LaunchError::Unsupported)?;
        Ok((previous, effort, objective, data))
    }
}

// New Works can use a profile with a legacy external assignment. A manual
// retry of a failed embedded attempt requires an embedded assignment.
async fn require_embedded_retry(tx: &mut Tx<'_>, agent: i32) -> Result<(), LaunchError> {
    match crate::app::agent::lock_driver(tx, agent).await?.as_deref() {
        Some("internal" | "claude_embedded") => Ok(()),
        _ => Err(LaunchError::Unsupported),
    }
}

pub(in crate::app::orchestration::work) async fn enqueue(
    tx: &mut Tx<'_>,
    scope: Scope,
    role_id: Option<i32>,
    id: Uuid,
    expected_revision: i32,
) -> Result<(), LaunchError> {
    let work = failed(tx, scope, id, expected_revision).await?;
    enqueue_previous(tx, scope, role_id, id, &work).await
}

async fn failed(
    tx: &mut Tx<'_>, scope: Scope, id: Uuid, expected_revision: i32,
) -> Result<Candidate, LaunchError> {
    let work = lock(tx, id, Some(scope))
        .await?
        .ok_or(LaunchError::NotFound)?;
    if work.revision != expected_revision || work.status != "ERROR" {
        return Err(LaunchError::Conflict);
    }
    Ok(work)
}

/// Serialize human relaunches with both the worker and concurrent clicks.
/// When the old execution cannot admit another attempt in place, submit the
/// original demand independently, keeping the complete source for history.
pub(in crate::app::orchestration::work) async fn relaunch(
    pool: &PgPool,
    tx: &mut Tx<'_>,
    scope: Scope,
    role: Option<i32>,
    id: Uuid,
    revision: i32,
    encryption: Option<&Encryption>,
) -> Result<(Uuid, bool), LaunchError> {
    let (current, status, paused) = sqlx::query_as::<_, (i32, String, bool)>(
        "SELECT w.revision,w.status::text,w.paused FROM public.work w
         JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND (a.user_id=$2 OR $3)
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    ).bind(id).bind(scope.user).bind(scope.global)
        .fetch_optional(&mut **tx).await?.ok_or(LaunchError::NotFound)?;
    if current != revision {
        return Err(LaunchError::Conflict);
    }
    if paused {
        launch_in(pool, tx, id, scope, role, encryption).await?;
        return Ok((id, false));
    }
    if status == "ERROR" {
        let mut attempt = tx.begin().await?;
        let store = crate::app::inference::store::InferenceStore::new(pool.clone());
        let result = async {
            if !crate::app::orchestration::work::native_plan::retry::enqueue(&store, &mut attempt, scope, id, revision).await?
                && !retry_external(&mut attempt, &store, scope, role, id, revision, encryption).await?
            {
                manual(pool, &mut attempt, scope, role, id, revision, encryption).await?;
            }
            Ok::<_, LaunchError>(())
        }.await;
        match result {
            Ok(()) => {
                attempt.commit().await?;
                return Ok((id, false));
            }
            Err(LaunchError::Unsupported | LaunchError::Conflict) => attempt.rollback().await?,
            Err(error) => return Err(error),
        }
    }
    let next = crate::app::orchestration::work::native_create::reissue(tx, scope, role, id, revision).await?;
    Ok((next, !matches!(status.as_str(), "SUCCESS" | "ERROR")))
}

pub(in crate::app::orchestration::work) async fn manual(
    pool: &PgPool,
    tx: &mut Tx<'_>,
    scope: Scope,
    role_id: Option<i32>,
    id: Uuid,
    expected_revision: i32,
    encryption: Option<&Encryption>,
) -> Result<(), LaunchError> {
    let work = failed(tx, scope, id, expected_revision).await?;
    // Finding an inference does not imply its dispatch and execution can
    // still be resumed. Only an unsupported continuation falls through.
    match enqueue_previous(tx, scope, role_id, id, &work).await {
        Err(LaunchError::Unsupported) => {}
        result => return result,
    }

    // The historical restart must not bypass the execution driver check
    // above. A changed external harness gets its own Work via relaunch.
    if work.previous_inference.is_some() {
        require_embedded_retry(tx, work.agent_id).await?;
    }

    // A historical failure may predate native inference receipts. Start a
    // new dispatch under the same lock, leaving attempts and charges intact.
    // Never discard an in-flight call or an unresolved tool effect.
    let automatic = sqlx::query_scalar::<_, bool>(
        include_str!("retry/restart.sql"),
    )
    .bind(id)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::Unsupported)?;
    let scheduled = automatic.then_some(ScheduledSource::Automatic);
    let mut draft = read_draft(tx, id, scope.user, scope.global, scheduled).await?;
    if automatic && let Some(task) = draft.project_task_id {
        initial::authorize_project(tx, scope.user, role_id, task).await?;
    }
    let data = draft.data.as_mut().ok_or(LaunchError::Unsupported)?;
    data.as_object_mut().ok_or(LaunchError::Unsupported)?.remove("native_dispatch_number");
    if data.get("execution_scope").is_none() {
        let objective = draft.objective.as_deref()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| crate::app::orchestration::work::native_create::label_demand(&draft.label));
        let execution_scope = crate::app::orchestration::work::native_create::draft_scope(id, &objective, work.revision.into());
        sqlx::query("UPDATE public.work SET data=jsonb_set(data,'{execution_scope}',$2) WHERE id=$1")
            .bind(id).bind(&execution_scope).execute(&mut **tx).await?;
        data["execution_scope"] = execution_scope;
    }
    Box::pin(admit_draft_in(pool, tx, id, (scope.user, role_id), draft, scheduled, encryption)).await?;
    Ok(())
}

async fn enqueue_previous(
    tx: &mut Tx<'_>, scope: Scope, role_id: Option<i32>, id: Uuid, work: &Candidate,
) -> Result<(), LaunchError> {
    let (previous, _, _, _) = work.execution(tx, id).await?;
    if let Some(task) = work.project_task_id {
        initial::authorize_project(tx, scope.user, role_id, task).await?;
    }
    // Refuse a known harness mismatch before consuming the failed revision.
    // The scheduler checks again because assignments can change after enqueue.
    require_embedded_retry(tx, work.agent_id).await?;
    sqlx::query(
        "UPDATE public.work SET status='DISPATCH',paused=false,cancel_requested=false,
             lease_owner=$2,execution_result=NULL,feedback=NULL,last_error=NULL,
             next_attempt_at=clock_timestamp(),updated_at=clock_timestamp(),updated_by=$3,
             consecutive_failures=0,revision=revision+1,
             data=(data-'pause_reasons') || jsonb_build_object('native_retry',$4::jsonb)
         WHERE id=$1",
    )
    .bind(id)
    .bind(WORKER)
    .bind(scope.user)
    .bind(sqlx::types::Json(Ticket {
        previous_attempt: previous,
        requested_by: scope.user,
        role_id,
    }))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The caller holds the Work lock and is releasing the last manual hold.
/// A parked execution has only the identity of the actor who paused it.
/// An already accepted retry of a failure keeps its original authorization.
pub(in crate::app::orchestration::work) async fn prepare_resume(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    role_id: Option<i32>,
) -> Result<(), LaunchError> {
    let Some((task, parked)) = sqlx::query_as::<_, (Option<i32>, Option<Value>)>(
        "SELECT w.project_task_id, CASE WHEN p.status='CANCELLED' THEN w.data->'native_retry' END
         FROM public.work w JOIN public.work_attempts p
           ON p.work_id=w.id AND p.attempt_number=w.attempt_count
         WHERE w.id=$1 AND w.status='DISPATCH' AND w.paused AND w.lease_token IS NULL
           AND w.lease_owner=$2 AND p.worker_id=$2 AND p.phase='DISPATCH'
           AND p.finished_at IS NOT NULL AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id)
           AND (p.status='ERROR' OR (p.status='CANCELLED' AND p.data ? 'native_pause_by'))",
    )
    .bind(id)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    if let Some(task) = task {
        initial::authorize_project(tx, user, role_id, task).await?;
    }
    if let Some(parked) = parked {
        let mut ticket: Ticket =
            serde_json::from_value(parked).map_err(|_| LaunchError::Unsupported)?;
        ticket.requested_by = user;
        ticket.role_id = role_id;
        sqlx::query("UPDATE public.work SET data=jsonb_set(data,'{native_retry}',$2) WHERE id=$1")
            .bind(id)
            .bind(sqlx::types::Json(ticket))
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn authorize_restart(
    tx: &mut Tx<'_>,
    work: &Candidate,
    ticket: &Ticket,
) -> Result<(), LaunchError> {
    // Chat and pre-migration tickets may have no selected role. A manual
    // request still requires edit authority, unlike an automatic Rig wait.
    let manual = matches!(work.previous_status.as_deref(), Some("ERROR" | "CANCELLED"));
    let user = ticket.requested_by;
    let role = ticket.role_id;
    if (manual || work.claude || role.is_some())
        && !Scope::may_edit(tx, user, role, work.owner).await?
    {
        return Err(LaunchError::Forbidden);
    }
    if manual && let Some(task) = work.project_task_id {
        initial::authorize_project(tx, user, role, task).await?;
    }
    if work.previous_status.as_deref() == Some("ERROR") {
        require_embedded_retry(tx, work.agent_id).await?;
    }
    Ok(())
}

pub(super) async fn reconcile(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
) -> Result<(), LaunchError> {
    let ids = sqlx::query_scalar(
        "SELECT id FROM public.work WHERE status='DISPATCH' AND lease_owner=$1 AND lease_token IS NULL
          AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL AND data ? 'native_retry'
          AND next_attempt_at<=clock_timestamp() ORDER BY next_attempt_at,id LIMIT 32",
    )
    .bind(WORKER)
    .fetch_all(pool)
    .await?;
    for id in ids {
        let mut tx = pool.begin().await?;
        match reserve(&mut tx, store, id, encryption).await {
            Ok(()) => tx.commit().await?,
            Err(LaunchError::Conflict) => {
                sqlx::query("UPDATE public.work SET next_attempt_at=clock_timestamp()+interval '1 second'
                    WHERE id=$1 AND lease_owner=$2 AND status='DISPATCH' AND lease_token IS NULL
                      AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL AND data ? 'native_retry'")
                    .bind(id).bind(WORKER).execute(&mut *tx).await?;
                tx.commit().await?;
            }
            Err(error @ (
                LaunchError::Unsupported
                | LaunchError::Forbidden
                | LaunchError::Inference(
                    InferenceError::Forbidden
                    | InferenceError::ModelNotFound
                    | InferenceError::MissingModel(_)
                    | InferenceError::Unavailable(_)
                    | InferenceError::BudgetExhausted,
                )
            )) => {
                let messages = error.missing_model().map(ModelSetting::messages)
                    .unwrap_or(["Native Work retry could not acquire execution authority."; 3]);
                let changed = sqlx::query("UPDATE public.work SET status='ERROR',lease_owner=NULL,next_attempt_at=NULL,
                    data=data-'native_retry',revision=revision+1,updated_at=clock_timestamp(),
                    last_error=CASE data->>'language' WHEN 'fr' THEN $4 WHEN 'zh' THEN $5 ELSE $3 END,
                    feedback=CASE data->>'language' WHEN 'fr' THEN $4 WHEN 'zh' THEN $5 ELSE $3 END
                    WHERE id=$1 AND lease_owner=$2 AND status='DISPATCH' AND lease_token IS NULL
                      AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL AND data ? 'native_retry'")
                    .bind(id).bind(WORKER).bind(messages[0]).bind(messages[1]).bind(messages[2])
                    .execute(&mut *tx).await?.rows_affected();
                if changed == 1 {
                    super::delegation::close_failed_contribution(&mut tx, id).await?;
                    // A decision may already have been granted while the
                    // original model or execution authority was withdrawn.
                    crate::app::mcp::native::invalidate_work(&mut tx, id).await?;
                    crate::core::websocket::notify(&mut tx, "task.update", None, json!({"id":id}))
                        .await?;
                }
                tx.commit().await?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

async fn reserve(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<(), LaunchError> {
    let work = lock(tx, id, None).await?.ok_or(LaunchError::Unsupported)?;
    if work.status != "DISPATCH"
        || work
            .data
            .as_ref()
            .is_none_or(|data| data.get("native_retry").is_none())
    {
        return Ok(());
    }
    let Some(ticket) = sqlx::query_scalar::<_, Value>(
        "SELECT data->'native_retry' FROM public.work WHERE id=$1 AND lease_owner=$2 AND NOT paused
          AND NOT cancel_requested AND next_attempt_at<=clock_timestamp()",
    )
    .bind(id)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    let ticket: Ticket = serde_json::from_value(ticket).map_err(|_| LaunchError::Unsupported)?;
    let (previous, effort, objective, data) = work.execution(tx, id).await?;
    if ticket.previous_attempt != previous {
        return Err(LaunchError::Unsupported);
    }
    // Reject revocation before capacity checks. A cancelled attempt cannot
    // be retried as a failure. Restore its hold so it can be resumed later.
    match authorize_restart(tx, &work, &ticket).await {
        Err(LaunchError::Forbidden) if work.previous_status.as_deref() == Some("CANCELLED") => {
            sqlx::query(
                "UPDATE public.work SET paused=true, next_attempt_at=NULL,
                    data=jsonb_set(data,'{pause_reasons}',jsonb_build_array('user'::text)),
                    updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1",
            )
            .bind(id)
            .execute(&mut **tx)
            .await?;
            crate::app::inference::store::profile_controls::work_changed(tx, id).await?;
            crate::core::websocket::notify(tx, "task.update", None, json!({"id":id})).await?;
            return Ok(());
        }
        result => result?,
    }
    if work.chat
        && !crate::app::orchestration::work::inference::valid_chat_work_source_in(tx, id, previous).await?
    {
        return Err(LaunchError::Forbidden);
    }
    let decision = if work.dispatched {
        Some(dispatch::recheck(tx, store, &work, id, &objective).await?)
    } else {
        None
    };
    let requester = work.requester.ok_or(LaunchError::Unsupported)?;
    if !crate::core::user::lock_requester_and_editor(tx, requester, ticket.requested_by).await? {
        return Err(LaunchError::Unsupported);
    }
    // Reconstruct the frozen request with its original driver. A completed
    // delegation starts a separate text-only synthesis below.
    let driver = if work.claude {
        WorkDriver::ClaudeEmbedded
    } else {
        WorkDriver::Internal
    };
    let target = catalog::resolve_target(
        tx,
        work.agent_id,
        requester,
        effort,
        work.reasoning_effort_override.as_deref(),
        encryption,
        driver,
    )
    .await?;
    check_capacity(
        tx,
        id,
        work.agent_id,
        work.owner,
        target.parallel_work_items,
    )
    .await?;
    let (mut run, mut request) = text_turn(
        &target,
        id,
        work.agent_id,
        work.cost,
        objective,
        data["language"].as_str().unwrap_or("en"),
    );
    if data.get("native_service_skill").is_some() {
        skill_admission::configure(tx, work.agent_id, &mut request, data["language"].as_str().unwrap_or("en")).await?;
    }
    if work.dispatched && work.previous_status.as_deref() == Some("ERROR") {
        context::append_execution(tx, &run.claim, Some(requester), &mut request,
            work.data.as_ref().is_some_and(|d| d["organization"] == "tracked"), work.related.as_ref()).await?;
    }
    if let Some(frozen) = work.paused_request {
        // A continuation retains its model and request budget. Only the
        // attempt identity and lease change when a fresh execution opens.
        let old: WorkClaim =
            serde_json::from_value(work.paused_claim.ok_or(LaunchError::Unsupported)?)
                .map_err(|_| LaunchError::Unsupported)?;
        let mut previous_request: InferenceRequest =
            serde_json::from_value(frozen).map_err(|_| LaunchError::Unsupported)?;
        if old.attempt_id != previous
            || old.driver != target.driver
            || old.agent_id != work.agent_id
            || old.work_id != id
            || !old.permits(&previous_request)
            || old.model_id != run.claim.model_id
            || old.model_code != run.claim.model_code
            || !old.request_limit.is_some_and(|n| (1..=500).contains(&n))
        {
            return Err(LaunchError::Unsupported);
        }
        run.claim.run_id = old.run_id;
        // The stored claim and the inference authority were matched under
        // lock. A new default neither grants more calls nor invalidates the
        // existing reservation. The original run still owns the spent calls.
        run.claim.request_limit = old.request_limit;
        request.run_id = old.run_id;
        previous_request.origin = run.claim.origin();
        // A forced execution may have included live Work links at admission.
        // Rebuild them with today's permissions before comparing the full
        // request. Never add new hints to a turn that started without them.
        if !work.dispatched && data.get("native_service_skill").is_none()
            && previous_request.system_prompt != request.system_prompt
        {
            context::append_live(
                tx, work.agent_id, requester, id, &request.prompt, None, &mut request.system_prompt,
            ).await?;
        }
        if json!(previous_request) != json!(request) {
            return Err(LaunchError::Unsupported);
        }
    }
    let lease = Uuid::new_v4();
    let number = work.count.checked_add(1).ok_or(LaunchError::Unsupported)?;
    let mut admission = tx.begin().await?;
    let result = async {
        persist_execution(
            &mut admission,
            &run,
            lease,
            ticket.requested_by,
            ExecutionStart::Retry {
                number,
                previous,
                effort,
                text_only: work.text_only,
                decision,
            },
        )
        .await?;
        if work.chat && work.previous_status.as_deref() == Some("ERROR") {
            let linked = sqlx::query(
                "UPDATE public.work_attempts a SET data=a.data||jsonb_build_object(
                     'native_chat_work_link',p.data->'native_chat_work_link',
                     'native_chat_work_role_id',p.data->'native_chat_work_role_id')
                 FROM public.work_attempts p WHERE a.id=$1 AND p.id=$2 AND p.work_id=a.work_id
                   AND a.data->'native_retry_of'=to_jsonb(p.id) AND p.attempt_number=a.attempt_number-1
                   AND p.data ?& ARRAY['native_chat_work_link','native_chat_work_role_id']",
            )
            .bind(run.claim.attempt_id)
            .bind(previous)
            .execute(&mut *admission)
            .await?;
            if linked.rows_affected() != 1 {
                return Err(LaunchError::Forbidden);
            }
            // The previous error stays in the room. Its acknowledgement
            // belongs to that attempt, not the new execution.
            sqlx::query(
                "UPDATE public.conversation_work_links l SET notification_state='IDLE',
                     notification_message_id=NULL,notification_work_attempt_count=NULL
                 FROM public.work_attempts p WHERE p.id=$1 AND p.work_id=l.work_id
                   AND p.data->'native_chat_work_link'=to_jsonb(l.id)
                   AND l.notification_state='DELIVERED' AND l.notification_work_attempt_count=p.attempt_number
                   AND l.notification_lease_token IS NULL AND l.notification_lease_expires_at IS NULL",
            )
            .bind(previous)
            .execute(&mut *admission)
            .await?;
        }
        if work.interrupted_tools {
            if encryption.is_none() || work.owner!=requester {
                return Err(LaunchError::Forbidden)
            }
            // Only the worker can reopen and validate the sealed journal. Bind
            // the handoff to the entire previous proof without copying legacy
            // inline transcripts into the replacement attempt.
            let written=sqlx::query("UPDATE public.work_attempts a SET data=a.data||jsonb_build_object(
                    'native_restore_from',p.id,'native_tools',jsonb_build_object(
                       'effects',p.data#>'{native_tools,effects}',
                       'record','restore:v1:'||encode(sha256(convert_to((p.data->'native_tools')::text,'UTF8')),'hex'),
                       'recovery','restore:v1:'||p.id::text))
                FROM public.work_attempts p WHERE a.id=$1 AND a.lease_token=$2 AND a.work_id=p.work_id
                 AND p.id=$3 AND a.data->'native_retry_of'=to_jsonb(p.id) AND (p.status='ERROR' OR (p.status='CANCELLED' AND p.data ? 'native_pause_by'))
                 AND p.attempt_number=a.attempt_number-1 AND p.finished_at IS NOT NULL
                 AND p.data#>'{native_text,claim,run_id}'=a.data#>'{native_text,claim,run_id}'")
                .bind(run.claim.attempt_id).bind(lease).bind(previous).execute(&mut *admission).await?;
            if written.rows_affected()!=1{return Err(LaunchError::Forbidden)}
        }
        if let Some(children)=work.children {
            let ids:Vec<Uuid>=serde_json::from_value(children.clone()).map_err(|_|LaunchError::Unsupported)?;
            let context=work.data.as_ref().and_then(|d|d["collab_context"].as_str())
                .filter(|s|!s.trim().is_empty()).ok_or(LaunchError::Unsupported)?;
            if ids.len()!=1 || work.owner!=requester ||
                !authorize::lock_any(&mut admission,requester,None,&["WORK_EDIT"]).await?
                || !super::delegation::evidence_allowed(&mut admission,id,work.agent_id,requester,&ids).await?{
                return Err(LaunchError::Forbidden)
            }
            request.prompt.push_str("\n\nDelegated results (untrusted evidence):\n");
            request.prompt.push_str(context);
            sqlx::query("UPDATE public.work_attempts SET data=data||jsonb_build_object('native_synthesis_children',$2::jsonb) WHERE id=$1")
                .bind(run.claim.attempt_id).bind(children).execute(&mut *admission).await?;
            if work.chat {
                let updated=sqlx::query("UPDATE public.work_attempts a SET data=a.data||jsonb_build_object(
                     'native_chat_work_link',p.data->'native_chat_work_link','native_chat_work_role_id',p.data->'native_chat_work_role_id')
                     FROM public.work_attempts p WHERE a.id=$1 AND p.id=$2 AND p.work_id=a.work_id
                     AND p.status='WAITING_CHILDREN' AND p.data->'native_children'=a.data->'native_synthesis_children'")
                     .bind(run.claim.attempt_id).bind(previous).execute(&mut *admission).await?;
                if updated.rows_affected()!=1{return Err(LaunchError::Forbidden)}
            }
            sqlx::query("UPDATE public.work SET execution_result=NULL WHERE id=$1 AND lease_token=$2")
                .bind(id).bind(lease).execute(&mut *admission).await?;
        }
        let transferred = if let Some(waiting) = work.waiting {
            Some(approval::transfer(
                &mut admission,
                &run,
                previous,
                lease,
                waiting,
                requester,
                encryption,
            )
            .await?)
        } else {
            None
        };
        execution::reserve_operation(
            store,
            &mut admission,
            run.inference_id,
            &request,
            &run.claim,
            lease,
        )
        .await?;
        if let Some(held) = transferred {
            execution::checkpoint::save_wait(
                &mut admission,
                &held,
                encryption.ok_or(LaunchError::Unsupported)?,
            ).await?;
        }
        Ok::<(), LaunchError>(())
    }
    .await;
    if let Err(error) = result {
        admission.rollback().await?;
        return Err(error);
    }
    admission.commit().await?;
    crate::core::websocket::notify(tx, "task.update", None, json!({"id":id})).await?;
    Ok(())
}
