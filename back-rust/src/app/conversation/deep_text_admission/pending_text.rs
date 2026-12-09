//! Durable Deep text submissions that wait for an earlier submission to settle.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgPool};

use super::super::deep_checkout::{self, CheckoutBinding};
use super::super::image_input::{same_image_role, supports_target as supports_image};
use super::{
    DeepClaim, DeepDriver, Encryption, INITIAL_LEASE_SECONDS, Model, Target, TextRejection, Tx,
    Uuid, canonical_history, check_image, check_model, configured_driver, execution,
    freeze_history, native_target, open_session, set_enabled, text_admission,
};
use crate::{
    app::{
        agent::contracts::{
            InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output,
        },
        llm::store::InferenceStore,
        messenger::{
            native_input::{ConversationImage, channel_enabled, target_enabled, text_target},
            native_reply::lock_text_room,
            native_resources::resolve_chat_image,
        },
    },
    core::authorize,
};

const QUEUE_BATCH_SIZE: i64 = 32;

mod redirect;
pub(in crate::app::conversation) use redirect::{
    REDIRECT_RESULT_FIELD, REDIRECT_SOURCE_FIELD, acknowledge_redirect, redirect_requested,
    steerable_submission, verify_redirect_source,
};

pub(super) struct PreparedText<'a> {
    pub driver: DeepDriver,
    pub model: &'a Model,
    pub prompt: String,
    pub system_prompt: String,
    pub redirect: Option<RedirectRole>,
    pub image: Option<ConversationImage>,
    pub checkout: Option<CheckoutBinding>,
}

pub(super) struct RedirectRole(pub Option<i32>);

#[derive(Serialize, Deserialize)]
struct PendingText {
    agent_id: i32,
    requester: i32,
    message_id: Uuid,
    driver: DeepDriver,
    model_code: String,
    reasoning_effort: Option<String>,
    request_limit: u32,
    tool_limit: Option<u32>,
    request: InferenceRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    redirect: Option<redirect::Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image: Option<ConversationImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkout: Option<CheckoutBinding>,
}

pub(super) async fn stage(
    db: &mut Tx<'_>,
    target: &Target,
    message_id: Uuid,
    text: PreparedText<'_>,
) -> Result<Uuid, TextRejection> {
    let PreparedText {
        driver,
        model,
        prompt,
        mut system_prompt,
        redirect,
        image,
        checkout,
    } = text;
    let (session_id, session_target, workspace_bound, workspace_id) =
        sqlx::query_as::<_, (Uuid, Value, bool, Option<Uuid>)>(
            "SELECT id,target,workspace_bound,workspace_id FROM public.deep_sessions
         WHERE room_id=$1 AND agent_id=$2 AND requester_user_id=$3 AND driver_code=$4
           AND target#>'{metadata,rust_native_text}'='true'::jsonb
           AND closed_at IS NULL
           AND native_session IS NULL AND NOT fork_pending AND fork_native_source IS NULL
           AND inference_credential IS NULL AND control_credential IS NULL
         FOR NO KEY UPDATE",
        )
        .bind(target.room_id)
        .bind(target.agent_id)
        .bind(target.requester)
        .bind(driver.code())
        .fetch_optional(&mut **db)
        .await?
        .ok_or(TextRejection::Busy)?;
    let active_checkout = CheckoutBinding::read(
        &session_target,
        target.agent_id,
        workspace_bound,
        workspace_id,
    )
    .map_err(TextRejection::Inference)?;
    if active_checkout != checkout
        || checkout.is_none() && !supported_target(&session_target, target.agent_id, driver)
        || redirect.is_some()
            && (driver != DeepDriver::ClaudeEmbedded
                || session_target != native_target(target.agent_id, driver.code()))
        || image.as_ref().is_some_and(|image| {
            driver != DeepDriver::ClaudeEmbedded
                || !supports_image(&session_target, target.agent_id, checkout.as_ref())
                || !same_image_role(checkout.as_ref(), image)
        })
    {
        return Err(TextRejection::Busy);
    }
    let redirect = if let Some(RedirectRole(role_id)) = redirect {
        let input_fits: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.messenger_messages WHERE id=$1
                AND messenger_room_id=$2 AND requester_user_id=$3 AND created_by=$3
                AND platform='internal' AND direction='inbound' AND status='admitted'
                AND deleted_at IS NULL AND reply_to IS NULL AND octet_length(text)<=100000)",
        )
        .bind(message_id)
        .bind(target.room_id)
        .bind(target.requester)
        .fetch_one(&mut **db)
        .await?;
        if !input_fits {
            return Err(TextRejection::Unsupported);
        }
        let mut source = redirect::source(db, target.room_id, target.requester)
            .await
            .map_err(TextRejection::Inference)?
            .filter(|source| source.session_id == session_id)
            .ok_or(TextRejection::Busy)?;
        source.role_id = role_id;
        Some(source)
    } else {
        None
    };
    let redirects_submission_id = redirect.as_ref().map(|source| source.submission_id);
    let request_limit = text_admission::request_limit(db).await?;
    let tool_limit =
        if driver == DeepDriver::ClaudeEmbedded && image.is_none() && checkout.is_none() {
            Some(tool_call_limit(db).await?)
        } else {
            if driver != DeepDriver::ClaudeEmbedded {
                system_prompt.push_str(super::super::TEXT_ONLY_INSTRUCTIONS);
            }
            None
        };
    let id = Uuid::new_v4();
    let mut parameters = ModelParameters {
        temperature: (driver == DeepDriver::Internal).then_some(0.0),
        ..ModelParameters::default()
    };
    if let Some(effort) = &model.reasoning_effort {
        parameters
            .additional
            .insert("reasoning_effort".into(), json!(effort));
    }
    let pending = PendingText {
        agent_id: target.agent_id,
        requester: target.requester,
        message_id,
        driver,
        model_code: model.code.clone(),
        reasoning_effort: model.reasoning_effort.clone(),
        request_limit,
        tool_limit,
        redirect,
        image,
        checkout,
        request: InferenceRequest {
            run_id: id,
            llm_id: model.id,
            origin: InferenceOrigin::Deep {
                session_id,
                submission_id: id,
            },
            prompt,
            system_prompt,
            history: Vec::new(),
            parameters,
            output: Output::Text,
            purpose: "conversation.deep".into(),
            deadline_seconds: None,
        },
    };
    sqlx::query(
        "INSERT INTO public.deep_submissions (id,session_id,message_id,state,last_sequence,inference_admission,redirects_submission_id)
         VALUES($1,$2,$3,'queued',0,$4,$5)",
    ).bind(id).bind(session_id).bind(message_id).bind(json!({"rust_text_queue": pending})).bind(redirects_submission_id)
     .execute(&mut **db).await?;
    set_enabled(db, target.room_id, true).await?;
    Ok(id)
}

pub(super) async fn tool_call_limit(db: &mut Tx<'_>) -> Result<u32, sqlx::Error> {
    let configured = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='WORK_AGENT_MAX_TOOL_CALLS' FOR SHARE",
    )
    .fetch_optional(&mut **db)
    .await?
    .flatten();
    Ok(configured
        .as_deref()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| (1..=5_000).contains(value))
        .unwrap_or(5_000))
}

#[derive(FromRow)]
struct PendingRoom {
    room_id: Uuid,
    session_id: Uuid,
}

const SESSION_UNOCCUPIED: &str = "NOT EXISTS (
    SELECT FROM public.deep_submissions active
    WHERE active.session_id=s.id AND active.state IN ('running','steering','waiting_approval')
) AND NOT EXISTS (
    SELECT FROM public.llm_inferences live
    WHERE live.status IN ('queued','running','pausing','stopping')
      AND live.authority->>'source_kind'='conversation'
      AND live.request#>>'{origin,kind}'='deep' AND live.request#>>'{origin,session_id}'=s.id::text
)";

/// Poll for durable heads as part of normal inference recovery, including
/// after a restart or cancellation of a parked approval.
pub(in crate::app::conversation) async fn promote_ready(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let rooms = sqlx::query_as::<_, PendingRoom>(&format!(
        "SELECT s.room_id,s.id AS session_id FROM public.deep_sessions s
         JOIN LATERAL (
             SELECT input.journal_position, coalesce(d.inference_admission ? 'rust_text_queue',false) AS owned
             FROM public.deep_submissions d
             JOIN public.messenger_messages input ON input.id=d.message_id
             WHERE d.session_id=s.id AND d.state='queued'
             ORDER BY (d.redirects_submission_id IS NOT NULL) DESC, input.journal_position LIMIT 1
         ) head ON true
         WHERE head.owned AND s.target#>'{{metadata,rust_native_text}}'='true'::jsonb AND s.closed_at IS NULL
           AND {SESSION_UNOCCUPIED}
         ORDER BY head.journal_position LIMIT $1",
    )).bind(QUEUE_BATCH_SIZE).fetch_all(pool).await.map_err(storage)?;
    let mut failure = None;
    for room in rooms {
        if let Err(error) = promote_room(pool, store, room, encryption).await {
            failure.get_or_insert(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

#[derive(FromRow)]
struct Head {
    id: Uuid,
    message_id: Uuid,
    agent_id: i32,
    requester: i32,
    driver_code: String,
    target: Value,
    workspace_bound: bool,
    workspace_id: Option<Uuid>,
    pending: Option<Value>,
    redirects_submission_id: Option<Uuid>,
}

async fn promote_room(
    pool: &PgPool,
    store: &InferenceStore,
    room: PendingRoom,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let mut db = pool.begin().await.map_err(storage)?;
    if !lock_text_room(&mut db, room.room_id).await? {
        return Ok(());
    }
    if text_admission::ordinary_round_pending(&mut db, room.room_id)
        .await
        .map_err(storage)?
    {
        return Ok(());
    }
    let Some(head) = sqlx::query_as::<_, Head>(&format!(
        "SELECT d.id,d.message_id,s.agent_id,s.requester_user_id AS requester,s.driver_code,s.target,s.workspace_bound,s.workspace_id,
                d.inference_admission->'rust_text_queue' AS pending,d.redirects_submission_id
         FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id=d.session_id AND s.room_id=$1
         JOIN public.messenger_messages input ON input.id=d.message_id
         WHERE s.id=$2 AND s.closed_at IS NULL AND s.target#>'{{metadata,rust_native_text}}'='true'::jsonb
           AND s.native_session IS NULL
           AND NOT s.fork_pending AND s.fork_native_source IS NULL
           AND s.inference_credential IS NULL AND s.control_credential IS NULL
           AND d.state='queued' AND d.lease_token IS NULL AND d.lease_until IS NULL
           AND NOT d.stop_requested AND d.response_message_id IS NULL AND d.encrypted_checkpoint IS NULL
           AND d.encrypted_native_history IS NULL
           AND {SESSION_UNOCCUPIED}
         ORDER BY (d.redirects_submission_id IS NOT NULL) DESC, input.journal_position
         LIMIT 1 FOR NO KEY UPDATE OF d,s",
    )).bind(room.room_id).bind(room.session_id).fetch_optional(&mut *db).await.map_err(storage)?
    else {
        return Ok(());
    };
    if head.pending.is_none() {
        return Ok(());
    }
    let mut claim = db.begin().await.map_err(storage)?;
    let result = launch_head(&mut claim, store, &room, &head, encryption).await;
    match result {
        Ok(()) => claim.commit().await.map_err(storage)?,
        Err(TextRejection::Storage(error)) => return Err(storage(error)),
        Err(TextRejection::Inference(InferenceError::Storage)) => {
            return Err(InferenceError::Storage);
        }
        Err(error) => {
            let code = if matches!(error, TextRejection::Inference(InferenceError::Forbidden)) {
                "access"
            } else {
                "runtime"
            };
            claim.rollback().await.map_err(storage)?;
            sqlx::query(
                "UPDATE public.deep_submissions SET state='failed',inference_admission=NULL
                 WHERE id=$1 AND state='queued' AND lease_token IS NULL",
            )
            .bind(head.id)
            .execute(&mut *db)
            .await
            .map_err(storage)?;
            execution::deep_event(
                &mut db,
                head.id,
                "failure",
                json!({"code":code,"http_status":null}),
            )
            .await?;
        }
    }
    db.commit().await.map_err(storage)
}

async fn launch_head(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    room: &PendingRoom,
    head: &Head,
    encryption: Option<&Encryption>,
) -> Result<(), TextRejection> {
    let mut pending: PendingText =
        serde_json::from_value(head.pending.clone().ok_or(TextRejection::Unsupported)?)
            .map_err(|_| TextRejection::Unsupported)?;
    let current_checkout = CheckoutBinding::read(
        &head.target,
        head.agent_id,
        head.workspace_bound,
        head.workspace_id,
    )
    .map_err(TextRejection::Inference)?;
    if pending.agent_id != head.agent_id
        || pending.requester != head.requester
        || pending.message_id != head.message_id
        || pending.driver.code() != head.driver_code
        || current_checkout != pending.checkout
        || pending.checkout.is_none()
            && !supported_target(&head.target, head.agent_id, pending.driver)
        || pending.checkout.is_some()
            && (pending.driver != DeepDriver::ClaudeEmbedded
                || pending.redirect.is_some()
                || pending.tool_limit.is_some())
        || pending.redirect.as_ref().map(|source| source.submission_id)
            != head.redirects_submission_id
    {
        return Err(TextRejection::Unsupported);
    }
    let target = text_target(db, room.room_id, head.requester)
        .await
        .map_err(TextRejection::Inference)?
        .ok_or(TextRejection::Unsupported)?;
    if target.agent_id != head.agent_id
        || !channel_enabled(db).await?
        || !target_enabled(db, &target).await?
        || !authorize::lock_any(
            db,
            head.requester,
            pending
                .checkout
                .as_ref()
                .and_then(|binding| binding.role)
                .or_else(|| pending.redirect.as_ref().and_then(|source| source.role_id)),
            &["CHAT_SEND"],
        )
        .await?
        || configured_driver(db, target.agent_id, encryption).await? != pending.driver
    {
        return Err(TextRejection::Unsupported);
    }
    if let Some(binding) = &pending.checkout {
        let current = CheckoutBinding::admit(
            db,
            binding.scope(room.room_id, head.agent_id, head.requester),
            encryption.ok_or(TextRejection::Unsupported)?,
        )
        .await
        .map_err(TextRejection::Inference)?;
        if current != *binding {
            return Err(TextRejection::Inference(InferenceError::Forbidden));
        }
    }
    let model = Model {
        id: pending.request.llm_id,
        code: pending.model_code,
        reasoning_effort: pending.reasoning_effort,
    };
    check_model(db, &model, pending.driver, head.requester).await?;
    let current_image = super::super::image_input::bound_image(db, &[head.message_id])
        .await
        .map_err(TextRejection::Inference)?;
    if current_image != pending.image {
        return Err(TextRejection::Unsupported);
    }
    if let Some(image) = &pending.image {
        if pending.redirect.is_some()
            || pending.tool_limit.is_some()
            || !supports_image(&head.target, head.agent_id, pending.checkout.as_ref())
            || !same_image_role(pending.checkout.as_ref(), image)
            || resolve_chat_image(
                db,
                room.room_id,
                head.agent_id,
                head.requester,
                image.binding.role_id,
                &image.uri,
            )
            .await
            .map_err(TextRejection::Inference)?
                != Some(image.binding.file_id)
        {
            return Err(TextRejection::Unsupported);
        }
        check_image(db, pending.driver, model.id, image).await?;
    }
    let session = open_session(
        db,
        &target,
        pending.driver,
        &model,
        encryption,
        pending.checkout.as_ref(),
    )
    .await?;
    if session.id != room.session_id {
        return Err(TextRejection::Unsupported);
    }
    let (history, digest) = freeze_history(db, &target, &session, head.message_id).await?;
    pending.request.history = history;
    let mut redirect_proof = None;
    if let Some(source) = pending.redirect {
        if pending.driver != DeepDriver::ClaudeEmbedded
            || head.target != native_target(head.agent_id, &head.driver_code)
        {
            return Err(TextRejection::Unsupported);
        }
        if source.acknowledged {
            let original = redirect::confirmed_prompt(db, room.session_id, head.id, &source)
                .await
                .map_err(TextRejection::Inference)?
                .ok_or(TextRejection::Unsupported)?;
            pending.request.prompt = format!(
                "The previous request was interrupted before a reply.\n\nPrevious request:\n{original}\n\nNew request:\n{}",
                pending.request.prompt,
            );
            redirect_proof = Some(source);
        }
    }
    let claim = DeepClaim {
        session_id: room.session_id,
        submission_id: head.id,
        lease_token: Uuid::new_v4(),
        agent_id: head.agent_id,
        model_id: model.id,
        model_code: model.code,
        reasoning_effort: model.reasoning_effort,
        request_limit: Some(pending.request_limit),
        driver: pending.driver,
    };
    let mut admission = json!({
        "model_id":claim.model_id, "model_code":claim.model_code, "reasoning_effort":claim.reasoning_effort,
        "request_limit":pending.request_limit, "claim":claim.lease_token,
    });
    if let Some(binding) = &pending.checkout {
        admission[deep_checkout::FIELD] = json!(binding);
    }
    if let Some(tool_limit) = pending.tool_limit {
        admission["tool_call_limit"] = json!(tool_limit);
        admission["tool_calls_used"] = json!(0);
    }
    if let Some(digest) = digest {
        admission[canonical_history::DIGEST_FIELD] = json!(digest);
    }
    if let Some(source) = redirect_proof {
        admission[REDIRECT_SOURCE_FIELD] = json!(source);
    }
    sqlx::query(
        "UPDATE public.deep_submissions SET state='running',
             lease_until=clock_timestamp()+make_interval(secs=>$2),lease_token=$3,inference_admission=$4
         WHERE id=$1 AND state='queued' AND lease_token IS NULL",
    ).bind(head.id).bind(INITIAL_LEASE_SECONDS).bind(claim.lease_token).bind(admission)
     .execute(&mut **db).await?;
    match (claim.driver, encryption) {
        (DeepDriver::Internal, _) => {
            execution::enqueue_deep(db, store, claim, &pending.request).await
        }
        (DeepDriver::ClaudeEmbedded, Some(encryption)) => {
            execution::enqueue_claude_deep(db, store, claim, &pending.request, encryption).await
        }
        _ => return Err(TextRejection::Unsupported),
    }
    .map_err(TextRejection::Inference)?;
    Ok(())
}

fn supported_target(target: &Value, agent: i32, driver: DeepDriver) -> bool {
    *target == native_target(agent, driver.code())
        || driver == DeepDriver::ClaudeEmbedded
            && canonical_history::source(target, agent).is_ok_and(|source| source.is_some())
}

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
