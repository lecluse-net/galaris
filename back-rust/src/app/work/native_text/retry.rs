//! Explicit retry of a settled, effect-free native text execution.

use super::*;
use crate::app::work::native_read::Scope;
use sqlx::Acquire;

#[derive(FromRow)]
struct Candidate {
    revision: i32,
    status: String,
    agent_id: i32,
    owner: i32,
    requester: Option<i32>,
    objective: Option<String>,
    objective_media_type: String,
    effort: Option<String>,
    reasoning_effort_override: Option<String>,
    cost: f64,
    data: Option<Value>,
    count: i32,
    previous: Option<Uuid>,
    compatible: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    previous_attempt: Uuid,
    requested_by: i32,
}

async fn lock(
    tx: &mut Tx<'_>,
    id: Uuid,
    scope: Option<Scope>,
) -> Result<Option<Candidate>, LaunchError> {
    Ok(sqlx::query_as(
        r#"SELECT t.revision,t.status::text,t.agent_id,a.user_id AS owner,t.requester_user_id AS requester,
                  t.objective,t.objective_media_type,t.forced_effort AS effort,t.reasoning_effort_override,
                  t.cost,t.data,t.attempt_count AS count,previous.id AS previous,
                  (t.lease_token IS NULL AND t.lease_expires_at IS NULL AND NOT t.cancel_requested
                    AND NOT t.ai AND NOT t.auto_approve AND t.goal_id IS NULL AND t.plan IS NULL
                    AND t.parent_id IS NULL AND t.source_work_id IS NULL AND t.requester_agent_id IS NULL
                    AND t.topic_id IS NULL AND t.contact_memory_item_id IS NULL
                    AND t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
                    AND t.message_platform IS NULL AND t.message_group_id IS NULL
                    AND (t.messages IS NULL OR t.messages='[]'::jsonb) AND t.forced_route IS NOT DISTINCT FROM 'EXEC'
                    AND NOT EXISTS (SELECT FROM public.work child WHERE child.parent_id=t.id OR child.source_work_id=t.id)
                    AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=t.id)
                    AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
                                     AND (newer.attempt_number>t.attempt_count OR newer.status='CLAIMED'))
                   ) AS compatible
           FROM public.work t JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
           LEFT JOIN LATERAL (
                SELECT p.id FROM public.work_attempts p JOIN public.llm_inferences i
                   ON i.id=CASE WHEN pg_input_is_valid(p.data#>>'{native_text,inference_id}','uuid')
                                 THEN (p.data#>>'{native_text,inference_id}')::uuid END
                   AND to_jsonb(i.id)=p.data#>'{native_text,inference_id}'
                WHERE p.work_id=t.id AND p.attempt_number=t.attempt_count AND p.attempt_number>=2
                    AND p.worker_id=$4 AND p.phase='DISPATCH' AND p.status='ERROR' AND p.finished_at IS NOT NULL
                    AND p.data->'native_exec_forced'='true'::jsonb
                    AND NOT (p.data ? 'agent_checkpoint')
                    AND p.data#>>'{native_text,claim,driver}'='internal'
                    AND p.data#>'{native_text,claim,work_id}'=to_jsonb(t.id)
                    AND p.data#>'{native_text,claim,attempt_id}'=to_jsonb(p.id)
                    AND i.status IN ('completed','failed','stopped','interrupted')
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
    .await?)
}

impl Candidate {
    fn execution(&self) -> Result<(Uuid, Effort, String, Value), LaunchError> {
        let previous = self
            .previous
            .filter(|_| self.compatible)
            .ok_or(LaunchError::Unsupported)?;
        let effort = explicit_exec_effort(Some("EXEC"), self.effort.as_deref())
            .ok_or(LaunchError::Unsupported)?;
        let mut data = self.data.clone().unwrap_or_else(|| json!({}));
        let fields = data.as_object_mut().ok_or(LaunchError::Unsupported)?;
        if fields.remove("organization") != Some(json!("direct")) {
            return Err(LaunchError::Unsupported);
        }
        fields.remove("native_retry");
        if !self.cost.is_finite() || self.cost < 0.0 || !text_metadata(&data) {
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

pub(in crate::app::work) async fn enqueue(
    tx: &mut Tx<'_>,
    scope: Scope,
    id: Uuid,
    expected_revision: i32,
) -> Result<(), LaunchError> {
    let work = lock(tx, id, Some(scope))
        .await?
        .ok_or(LaunchError::NotFound)?;
    if work.revision != expected_revision || work.status != "ERROR" {
        return Err(LaunchError::Conflict);
    }
    let (previous, _, _, _) = work.execution()?;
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
    }))
    .execute(&mut **tx)
    .await?;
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
            Err(
                LaunchError::Unsupported
                | LaunchError::Inference(
                    InferenceError::ModelNotFound
                    | InferenceError::Unavailable(_)
                    | InferenceError::BudgetExhausted,
                ),
            ) => {
                let changed = sqlx::query("UPDATE public.work SET status='ERROR',lease_owner=NULL,next_attempt_at=NULL,
                    data=data-'native_retry',revision=revision+1,updated_at=clock_timestamp(),
                    last_error='Native Work retry could not acquire execution authority.',
                    feedback='Native Work retry could not acquire execution authority.'
                    WHERE id=$1 AND lease_owner=$2 AND status='DISPATCH' AND lease_token IS NULL
                      AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL AND data ? 'native_retry'")
                    .bind(id).bind(WORKER).execute(&mut *tx).await?.rows_affected();
                if changed == 1 {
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
    let Some(work) = lock(tx, id, None).await? else {
        return Ok(());
    };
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
    let (previous, effort, objective, data) = work.execution()?;
    if ticket.previous_attempt != previous {
        return Err(LaunchError::Unsupported);
    }
    let requester = work.requester.ok_or(LaunchError::Unsupported)?;
    let active: Vec<i32> = sqlx::query_scalar(
        "SELECT id FROM public.users WHERE id IN ($1,$2) AND (id<>$1 OR is_active) ORDER BY id FOR SHARE",
    )
    .bind(requester)
    .bind(ticket.requested_by)
    .fetch_all(&mut **tx)
    .await?;
    if !active.contains(&requester) || !active.contains(&ticket.requested_by) {
        return Err(LaunchError::Unsupported);
    }
    let target = catalog::resolve_execution(
        tx,
        work.agent_id,
        requester,
        effort,
        work.reasoning_effort_override.as_deref(),
        encryption,
    )
    .await?;
    if target.driver != WorkDriver::Internal {
        return Err(LaunchError::Unsupported);
    }
    check_capacity(
        tx,
        id,
        work.agent_id,
        work.owner,
        target.parallel_work_items,
    )
    .await?;
    let (run, request) = text_turn(
        &target,
        id,
        work.agent_id,
        work.cost,
        objective,
        data["language"].as_str().unwrap_or("en"),
    );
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
            },
        )
        .await?;
        execution::submit_in(
            store,
            &mut admission,
            run.inference_id,
            &request,
            &run.claim,
            lease,
        )
        .await?;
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
