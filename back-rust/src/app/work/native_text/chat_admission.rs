//! Work admission for an already prepared, room-scoped text command.

use sqlx::{Acquire, FromRow};

use super::{
    ChatLink, DispatchSelection, DispatchStart, DriverPolicy, Effort, ExplicitStart,
    InferenceError, InferenceStore, Language, LaunchError, WorkConstraints, WorkDriver, Tx, Uuid, WORKER,
    authorize, catalog, check_capacity, deterministic_dispatch, effort_code, execution, json,
    persist_claim, plain_objective, reserve_dispatch_in, work_dispatch, text_turn,
};
use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        messenger::native_input::{self, Target},
        work::native_create::editorial_html,
    },
    core::params::crypto::Encryption,
};

pub(crate) const OWNER: &str = WORKER;

#[derive(Clone, Copy)]
pub(crate) struct PreparedChatWork<'a> {
    pub input_id: Uuid,
    pub round_id: Uuid,
    pub link_id: Uuid,
    pub action_key: &'a str,
    pub role_id: Option<i32>,
    pub language: &'a str,
    pub source_text: &'a str,
    pub label: &'a str,
    pub context_html: &'a str,
    pub effort: Option<Effort>,
    pub reasoning_effort_override: Option<&'a str>,
    pub preparation_cost: f64,
}

/// The Conversation owner has reread its exact accepted preparation and the
/// actual acknowledgment. Work still owns claiming under its scheduler limit.
#[derive(Clone, Copy)]
pub(crate) struct AcceptedChatWork<'a> {
    pub work_id: Uuid,
    pub room_id: Uuid,
    pub agent_id: i32,
    pub requester: i32,
    pub draft: PreparedChatWork<'a>,
}

#[derive(Clone, Copy)]
pub(crate) struct QueueKey {
    pub work_id: Uuid,
    pub link_id: Uuid,
    pub round_id: Uuid,
}

#[derive(Clone, Copy)]
pub(crate) enum QueueFailure {
    SourceChanged,
    ModelUnavailable,
}

impl QueueFailure {
    fn reason(self) -> &'static str {
        match self {
            Self::SourceChanged => "The accepted Chat Work source is no longer available.",
            Self::ModelUnavailable => "The configured model for this Work is no longer available.",
        }
    }
}

pub(crate) enum QueuedClaim {
    Started,
    Deferred,
    Gone,
    Failed(QueueFailure),
}

#[derive(FromRow)]
struct PlannedChatSource {
    language: String,
    source: String,
    source_digest: String,
    label: String,
    stored_label: String,
    context: String,
    dispatch_prompt: String,
}

/// A Chat plan must use the exact prepared text already passed to the
/// authorized CREATE dispatcher. Reconstruct the stored Work quote and context
/// from Messenger and its accepted preparation before giving it to a planner.
pub(in crate::app::work) async fn verified_plan_objective_in(
    db: &mut Tx<'_>,
    work_id: Uuid,
    planning_attempt: Uuid,
    objective: &str,
    work_data: &serde_json::Value,
) -> Result<String, LaunchError> {
    let source = sqlx::query_as::<_, PlannedChatSource>(
        "SELECT r.language,m.text AS source,
                i.authority#>>'{origin_claim,source_digest}' AS source_digest,
                t.label AS stored_label,receipt.result#>>'{structured_output,label}' AS label,
                receipt.result#>>'{structured_output,objective}' AS context,
                dispatch.data#>>'{native_text,dispatch,executor,prompt}' AS dispatch_prompt
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id AND a.id=$2
         JOIN public.work_attempts dispatch ON dispatch.work_id=t.id AND dispatch.attempt_number=1
         JOIN public.conversation_work_links l ON l.work_id=t.id AND a.data->'native_chat_work_link'=to_jsonb(l.id)
         JOIN public.conversation_rounds r ON r.id=l.round_id
         JOIN public.conversation_round_messages input ON input.round_id=r.id AND input.role='input' AND input.sequence=1
         JOIN public.messenger_messages m ON m.id=input.message_id AND t.messenger_message_id=m.id
         JOIN public.conversation_round_attempts prepared
              ON prepared.round_id=r.id AND prepared.attempt_number=r.attempt_count AND prepared.status='SUCCESS'
         JOIN public.llm_inferences i ON i.id=prepared.id AND i.status='completed'
         JOIN public.llm_inference_attempts receipt
              ON receipt.inference_id=i.id AND receipt.number=i.generation AND receipt.status='completed'
         WHERE t.id=$1 AND a.phase='PLAN' AND a.attempt_number=2 AND t.forced_route IS NULL
           AND t.forced_effort IS NULL AND t.objective_media_type='text/html'
           AND dispatch.data->'native_chat_work_link'=a.data->'native_chat_work_link'
           AND dispatch.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id'
           AND i.authority#>'{origin_claim,effort}'='null'::jsonb
           AND COALESCE(receipt.result#>'{structured_output,write_targets}','[]'::jsonb)='[]'::jsonb
           AND jsonb_typeof(receipt.result#>'{structured_output,label}')='string'
           AND jsonb_typeof(receipt.result#>'{structured_output,objective}')='string'",
    )
    .bind(work_id)
    .bind(planning_attempt)
    .fetch_optional(&mut **db)
    .await?
    .ok_or(LaunchError::Forbidden)?;
    let digest = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
        source.source.as_bytes(),
    ));
    let (rendered, original, prompt) =
        compose(&source.language, &source.source, source.context.trim())?;
    if source.source_digest != digest
        || rendered != objective
        || work_data["_original_demand"] != original
        || work_data["language"] != source.language
        || work_data["objective_is_standalone"] != true
        || prompt != source.dispatch_prompt
        || source
            .label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            != source.stored_label
    {
        return Err(LaunchError::Forbidden);
    }
    Ok(prompt)
}

/// A bare command needs the same live dispatcher configuration as a Work
/// launched from the Work module. Check before charging for preparation.
pub(crate) async fn validate_auto_models_in(
    db: &mut Tx<'_>,
    agent_id: i32,
    requester: i32,
    encryption: Option<&Encryption>,
) -> Result<(), LaunchError> {
    let standard =
        catalog::resolve_execution(db, agent_id, requester, Effort::Standard, None, encryption)
            .await?;
    if standard.driver != WorkDriver::Internal {
        return Err(LaunchError::Unsupported);
    }
    catalog::resolve_dispatch(db, agent_id, requester, encryption).await?;
    Ok(())
}

/// Keep Work creation and the live execution reservation in the caller's
/// transaction, alongside the exact conversation link and Messenger receipt.
/// Only Conversation may supply the already verified preparation result.
pub(crate) async fn admit_prepared_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    draft: PreparedChatWork<'_>,
    encryption: Option<&Encryption>,
) -> Result<Uuid, LaunchError> {
    let target_now = native_input::lock_target(db, target.room_id, target.requester)
        .await?
        .ok_or(LaunchError::Forbidden)?;
    if target_now.agent_id != target.agent_id
        || target_now.topic_id.is_some()
        || !authorize::lock_any(db, target.requester, draft.role_id, &["CHAT_SEND"]).await?
        || !lock_human_dialogue_for_role(db, target.agent_id, target.requester, draft.role_id)
            .await?
        || !native_input::channel_enabled(db).await?
        || !native_input::target_enabled(db, &target_now).await?
    {
        return Err(LaunchError::Forbidden);
    }
    let (connection, owner): (i32, i32) = sqlx::query_as(
        "SELECT c.id,a.user_id FROM public.messenger_messages m
         JOIN public.messenger_rooms r ON r.id=m.messenger_room_id AND r.connection_id=m.connection_id
         JOIN public.connections c ON c.id=m.connection_id AND c.active AND c.agent_id=$4
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE m.id=$1 AND r.id=$2 AND m.requester_user_id=$3 AND m.text=$5
           AND m.platform='internal' AND m.direction='inbound' AND m.status='admitted'
           AND m.deleted_at IS NULL AND m.reply_to IS NULL AND m.topic_id IS NULL
           AND COALESCE(m.metadata->'resource_uris','[]')='[]'::jsonb
         FOR SHARE OF m,c,a",
    )
    .bind(draft.input_id)
    .bind(target.room_id)
    .bind(target.requester)
    .bind(target.agent_id)
    .bind(draft.source_text)
    .fetch_optional(&mut **db)
    .await?
    .ok_or(LaunchError::Forbidden)?;
    let label = draft.label.trim();
    if label.is_empty()
        || label.chars().count() > 400
        || label.contains('\0')
        || !draft.preparation_cost.is_finite()
        || draft.preparation_cost < 0.0
    {
        return Err(LaunchError::InvalidInput);
    }
    let (objective, original, prompt) =
        compose(draft.language, draft.source_text, draft.context_html)?;
    let initial_effort = draft.effort.unwrap_or(Effort::Standard);
    let forced_route = draft.effort.map(|_| "EXEC");
    let forced_effort = draft.effort.map(effort_code);
    let work_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work
           (id,label,objective,objective_media_type,status,paused,ai,cost,effort,
            forced_route,forced_effort,reasoning_effort_override,agent_id,requester_user_id,
            created_by,updated_by,lease_owner,data,messenger_connection_id,messenger_message_id,
            message_platform,message_group_id)
         VALUES($1,$2,$3,'text/html','CREATE',false,false,$4,$5,$6,$7,$8,$9,$10,$10,$10,
                $11,$12,$13,$14,'internal',$15)",
    )
    .bind(work_id)
    .bind(label)
    .bind(objective)
    .bind(draft.preparation_cost)
    .bind(effort_code(initial_effort))
    .bind(forced_route)
    .bind(forced_effort)
    .bind(draft.reasoning_effort_override)
    .bind(target.agent_id)
    .bind(target.requester)
    .bind(WORKER)
    .bind(work_data(work_id, &draft, &original))
    .bind(connection)
    .bind(draft.input_id)
    .bind(target.room_id.to_string())
    .execute(&mut **db)
    .await?;
    sqlx::query(
        "INSERT INTO public.conversation_work_links
           (id,round_id,work_id,action_key,notification_work_attempt_count)
         VALUES($1,$2,$3,$4,0)",
    )
    .bind(draft.link_id)
    .bind(draft.round_id)
    .bind(work_id)
    .bind(draft.action_key)
    .execute(&mut **db)
    .await?;
    start_in(
        db,
        store,
        AcceptedChatWork {
            work_id,
            room_id: target.room_id,
            agent_id: target.agent_id,
            requester: target.requester,
            draft,
        },
        owner,
        prompt,
        encryption,
    )
    .await?;
    Ok(work_id)
}

/// Claim an already acknowledged Work if a capacity slot has opened. A busy
/// scheduler, a concurrent claim, or revocation before claim leaves no attempt.
pub(crate) async fn claim_queued_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    accepted: AcceptedChatWork<'_>,
    encryption: Option<&Encryption>,
) -> Result<QueuedClaim, LaunchError> {
    let draft = accepted.draft;
    let key = QueueKey {
        work_id: accepted.work_id,
        link_id: draft.link_id,
        round_id: draft.round_id,
    };
    let (objective, original, prompt) =
        compose(draft.language, draft.source_text, draft.context_html)?;
    let owner = sqlx::query_scalar::<_, i32>(
        "SELECT agent.user_id FROM public.work t
         JOIN public.agents agent ON agent.id=t.agent_id AND agent.deleted_at IS NULL
         JOIN public.conversation_work_links link ON link.work_id=t.id AND link.id=$2 AND link.round_id=$3
         JOIN public.messenger_messages input ON input.id=t.messenger_message_id
           AND input.messenger_room_id=$4 AND input.connection_id=t.messenger_connection_id
         WHERE t.id=$1 AND t.lease_owner=$16 AND t.revision>0 AND t.status='CREATE' AND t.attempt_count=0
           AND t.lease_token IS NULL AND t.lease_expires_at IS NULL AND t.next_attempt_at IS NULL
           AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND t.parent_id IS NULL AND t.source_work_id IS NULL AND t.requester_agent_id IS NULL
           AND t.goal_id IS NULL AND t.topic_id IS NULL AND t.contact_memory_item_id IS NULL
           AND NOT t.ai AND NOT t.auto_approve AND t.plan IS NULL AND t.execution_result IS NULL
           AND t.dispatch_result IS NULL AND t.messages IS NULL
           AND NOT EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=t.id)
           AND link.action_key=$5 AND link.notification_state='IDLE' AND link.notification_message_id IS NULL
           AND t.requester_user_id=$6 AND t.agent_id=$7 AND t.messenger_message_id=$8
           AND t.message_platform='internal' AND t.message_group_id=$4::uuid::text
           AND t.label=$9 AND t.objective=$10 AND t.objective_media_type='text/html' AND t.cost=$11
           AND t.forced_route IS NOT DISTINCT FROM $12 AND t.forced_effort IS NOT DISTINCT FROM $13
           AND t.reasoning_effort_override IS NOT DISTINCT FROM $14 AND t.data=$15
           AND t.effort=COALESCE(t.forced_effort,'standard')
         FOR UPDATE OF t FOR SHARE OF agent,link,input",
    )
    .bind(accepted.work_id)
    .bind(draft.link_id)
    .bind(draft.round_id)
    .bind(accepted.room_id)
    .bind(draft.action_key)
    .bind(accepted.requester)
    .bind(accepted.agent_id)
    .bind(draft.input_id)
    .bind(draft.label.trim())
    .bind(objective)
    .bind(draft.preparation_cost)
    .bind(draft.effort.map(|_| "EXEC"))
    .bind(draft.effort.map(effort_code))
    .bind(draft.reasoning_effort_override)
    .bind(work_data(accepted.work_id, &draft, &original))
    .bind(WORKER)
    .fetch_optional(&mut **db)
    .await?;
    let Some(owner) = owner else {
        return reject_queued_in(db, key, QueueFailure::SourceChanged).await;
    };
    let mut savepoint = db.begin().await?;
    match start_in(&mut savepoint, store, accepted, owner, prompt, encryption).await {
        Ok(started) => {
            savepoint.commit().await?;
            Ok(if started {
                QueuedClaim::Started
            } else {
                QueuedClaim::Deferred
            })
        }
        Err(error) => {
            savepoint.rollback().await?;
            let cause = match error {
                LaunchError::Storage(_) | LaunchError::Inference(InferenceError::Storage) => {
                    return Err(error);
                }
                LaunchError::Forbidden
                | LaunchError::NotFound
                | LaunchError::Conflict
                | LaunchError::Inference(InferenceError::Forbidden) => QueueFailure::SourceChanged,
                _ => QueueFailure::ModelUnavailable,
            };
            reject_queued_in(db, key, cause).await
        }
    }
}

async fn reject_queued_in(
    db: &mut Tx<'_>,
    key: QueueKey,
    reason: QueueFailure,
) -> Result<QueuedClaim, LaunchError> {
    Ok(if close_queued_in(db, key, reason).await? {
        QueuedClaim::Failed(reason)
    } else {
        QueuedClaim::Gone
    })
}

/// The authorized Conversation owner has proven the original link even if
/// its source is no longer usable. Close only its unclaimed native Work.
/// Link settlement and optional delivery use the same caller transaction.
pub(crate) async fn close_queued_in(
    db: &mut Tx<'_>,
    key: QueueKey,
    reason: QueueFailure,
) -> Result<bool, LaunchError> {
    let closed = sqlx::query(
        "UPDATE public.work t SET status='ERROR',last_error=$5,feedback=$5,
                revision=revision+1,updated_at=clock_timestamp()
         FROM public.conversation_work_links link
         WHERE t.id=$1 AND link.work_id=t.id AND link.id=$2 AND link.round_id=$3
           AND t.data->'conversation_round_id'=to_jsonb(link.round_id)
           AND t.data->>'conversation_action_key'=link.action_key
           AND t.lease_owner=$4 AND t.status='CREATE' AND t.attempt_count=0
           AND t.lease_token IS NULL AND t.lease_expires_at IS NULL AND t.next_attempt_at IS NULL
           AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
           AND t.parent_id IS NULL AND t.source_work_id IS NULL
           AND t.plan IS NULL AND t.execution_result IS NULL AND t.dispatch_result IS NULL
           AND link.notification_state='IDLE' AND link.notification_message_id IS NULL
           AND link.notification_lease_token IS NULL AND link.notification_lease_expires_at IS NULL
           AND NOT EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=t.id)",
    )
    .bind(key.work_id)
    .bind(key.link_id)
    .bind(key.round_id)
    .bind(WORKER)
    .bind(reason.reason())
    .execute(&mut **db)
    .await?;
    Ok(closed.rows_affected() == 1)
}

async fn start_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    accepted: AcceptedChatWork<'_>,
    owner: i32,
    prompt: String,
    encryption: Option<&Encryption>,
) -> Result<bool, LaunchError> {
    let draft = accepted.draft;
    let executor = catalog::resolve_execution(
        db,
        accepted.agent_id,
        accepted.requester,
        draft.effort.unwrap_or(Effort::Standard),
        draft.reasoning_effort_override,
        encryption,
    )
    .await?;
    if executor.driver != WorkDriver::Internal {
        return Err(LaunchError::Unsupported);
    }
    match check_capacity(db, accepted.work_id, accepted.agent_id, owner, executor.parallel_work_items).await {
        Ok(()) => {}
        Err(LaunchError::Conflict | LaunchError::Inference(InferenceError::BudgetExhausted)) => return Ok(false),
        Err(error) => return Err(error),
    }
    let policy = DriverPolicy::for_driver(Some(executor.driver.code()))
        .map_err(|_| LaunchError::Unsupported)?;
    let selection = work_dispatch(
        policy,
        WorkConstraints {
            forced_route: draft.effort.map(|_| "EXEC"),
            forced_effort: draft.effort.map(effort_code),
            current_message: &prompt,
            language: draft.language,
            ..WorkConstraints::default()
        },
    )
    .map_err(|_| LaunchError::Unsupported)?;
    let (run, request) = text_turn(
        &executor,
        accepted.work_id,
        accepted.agent_id,
        draft.preparation_cost,
        prompt,
        draft.language,
    );
    let chat_link = Some(ChatLink {
        id: draft.link_id,
        role_id: draft.role_id,
    });
    match (draft.effort, selection) {
        (Some(effort), DispatchSelection::Deterministic { decision, .. }) => {
            let lease = Uuid::new_v4();
            persist_claim(
                db,
                &run,
                lease,
                accepted.requester,
                ExplicitStart { effort, chat_link },
                &deterministic_dispatch(&decision, executor.driver, policy),
            )
            .await?;
            execution::submit_in(store, db, run.inference_id, &request, &run.claim, lease).await?;
        }
        (None, DispatchSelection::Infer(choices)) => {
            reserve_dispatch_in(
                store,
                db,
                run,
                request,
                DispatchStart {
                    choices,
                    language: if draft.language == "fr" {
                        Language::Fr
                    } else {
                        Language::En
                    },
                    requester: accepted.requester,
                    actor_id: accepted.requester,
                    reasoning_override: draft.reasoning_effort_override.map(str::to_owned),
                    chat_link,
                    encryption,
                },
            )
            .await?;
        }
        _ => return Err(LaunchError::Unsupported),
    }
    Ok(true)
}

fn work_data(work_id: Uuid, draft: &PreparedChatWork<'_>, original: &str) -> serde_json::Value {
    json!({
        "_original_demand":original,
        "objective_is_standalone":true,
        "language":draft.language,
        "origin":"conversation",
        "conversation_action_key":draft.action_key,
        "_resolved_write_targets":[],
        "message_id":draft.input_id,
        "conversation_round_id":draft.round_id,
        "execution_scope":{
            "schema_version":"galaris.execution-scope/v1","revision":1,
            "source_work_id":work_id,"delivery_owner_work_id":work_id,"grants":[],
            "requirements":[{"key":"demand","instruction":original,
                "source_reference":format!("galaris://text/{}", draft.round_id)}],
        },
    })
}

pub(crate) fn validate_context_html(value: &str) -> bool {
    editorial_html(value).is_some()
}

pub(crate) fn valid_source_text(value: &str) -> bool {
    original_html(value).is_some()
}

fn original_html(value: &str) -> Option<String> {
    let escaped = value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let html = format!("<p>{}</p>", escaped.replace('\n', "</p><p>"));
    editorial_html(&html)
}

fn compose(
    language: &str,
    source_text: &str,
    context_html: &str,
) -> Result<(String, String, String), LaunchError> {
    let (source_heading, context_heading) = match language {
        "en" => ("Original request", "Execution context"),
        "fr" => ("Demande originale", "Contexte d’exécution"),
        _ => return Err(LaunchError::Unsupported),
    };
    let original = original_html(source_text).ok_or(LaunchError::Unsupported)?;
    let context = editorial_html(context_html).ok_or(LaunchError::Unsupported)?;
    let context_text = plain_objective(&context, "text/html").ok_or(LaunchError::Unsupported)?;
    let html = format!(
        "<h2>{source_heading}</h2><blockquote>{original}</blockquote><h2>{context_heading}</h2>{context}"
    );
    if html.chars().count() > 100_000 {
        return Err(LaunchError::Unsupported);
    }
    let prompt = format!("{source_heading}\n{source_text}\n\n{context_heading}\n{context_text}");
    Ok((html, original, prompt))
}
