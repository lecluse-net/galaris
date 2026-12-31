//! External text rounds. Keep the existing LLM owner and call budget,
//! without exposing the internal Chat directory, tools or history.
use super::*;
use crate::{
    app::{
        conversation::{external_text_admission::admit_observed_text, text_admission},
        inference::contracts::ModelParameters,
        messenger::external_ingress::{self, IngressError, Scope},
    },
    core::http::AppState,
};
use tokio_util::sync::CancellationToken;

mod binding;
mod delivery;
mod queue;
pub(super) use binding::authorize;

#[cfg(test)]
pub(in crate::app::conversation) use queue::{candidates, observe};

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
#[derive(Clone, Copy)]
struct Channel {
    protocol: &'static str,
    worker: &'static str,
    owner: &'static str,
}
const CHANNELS: [Channel; 5] = [
    Channel {
        protocol: "telegram",
        worker: "rust-telegram-text",
        owner: "rust-telegram-delivery",
    },
    Channel {
        protocol: "matrix",
        worker: "rust-matrix-text",
        owner: "rust-matrix-delivery",
    },
    Channel {
        protocol: "whatsapp",
        worker: "rust-whatsapp-text",
        owner: "rust-whatsapp-delivery",
    },
    Channel {
        protocol: "nextcloud_talk",
        worker: "rust-talk-text",
        owner: "rust-talk-delivery",
    },
    Channel {
        protocol: "one_bot",
        worker: "rust-one-bot-text",
        owner: "rust-one-bot-delivery",
    },
];
pub(super) fn workers() -> [&'static str; CHANNELS.len()] {
    CHANNELS.map(|channel| channel.worker)
}
impl Channel {
    fn from_platform(value: &str) -> Result<Self, InferenceError> {
        CHANNELS
            .into_iter()
            .find(|c| c.protocol == value)
            .ok_or(DENIED)
    }
    fn from_authority(authority: &InferenceAuthority) -> Result<Self, InferenceError> {
        let (platform, _) = authority
            .source_id
            .as_deref()
            .and_then(|id| id.split_once(':'))
            .ok_or(DENIED)?;
        Self::from_platform(platform)
    }
    fn reference(self, claim: &RoundClaim) -> String {
        format!("{}:{}:{}", self.protocol, claim.round_id, claim.attempt_id)
    }
}
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
fn ingress(error: IngressError) -> InferenceError {
    match error {
        IngressError::Storage(_) => InferenceError::Storage,
        _ => DENIED,
    }
}

pub(crate) async fn serve_external_text(state: AppState, shutdown: CancellationToken) {
    let Some(key) = state.encryption.clone() else {
        return;
    };
    tokio::join!(
        queue::serve(state.pool.clone(), key, shutdown.clone()),
        crate::bridge::nextcloud::talk::serve(state.clone(), shutdown.clone()),
        delivery::serve(state, shutdown)
    );
}

pub(super) fn bound(authority: &InferenceAuthority) -> bool {
    Channel::from_authority(authority).is_ok()
}

async fn context(
    tx: &mut Tx<'_>,
    agent: i32,
    language: &str,
    group: bool,
) -> Result<(text_admission::Model, String), InferenceError> {
    text_admission::model_context_for_room(
        tx,
        agent,
        language,
        text_admission::TextTier::Conversation,
        group,
    )
    .await
    .map_err(|error| match error {
        text_admission::TextRejection::Storage(_) => InferenceError::Storage,
        text_admission::TextRejection::ModelUnavailable(text_admission::ModelIssue::Setting(setting)) => {
            InferenceError::MissingModel(setting)
        }
        _ => InferenceError::ModelNotFound,
    })
}

fn prepare(
    (model, mut system_prompt): (text_admission::Model, String),
    round: &RoundClaim,
    inputs: &binding::Inputs,
) -> Result<(InferenceRequest, Value), InferenceError> {
    if model.id != round.model_id
        || model.code != round.model_code
        || model.reasoning_effort != round.reasoning_effort
        || round.request_limit.is_none_or(|n| n == 0)
        || inputs.proof["agent"] != round.agent_id
    {
        return Err(DENIED);
    }
    system_prompt.push_str(text_admission::READ_ONLY_CONTEXT);
    let mut parameters = ModelParameters {
        temperature: Some(0.0),
        ..Default::default()
    };
    if let Some(effort) = &model.reasoning_effort {
        parameters
            .additional
            .insert("reasoning_effort".into(), json!(effort));
    }
    let request = InferenceRequest {
        run_id: round.round_id,
        llm_id: model.id,
        origin: round.origin(),
        prompt: inputs.prompt.clone(),
        system_prompt,
        history: Vec::new(),
        parameters,
        output: Output::Text,
        purpose: "conversation.text".into(),
        deadline_seconds: None,
    };
    let admission = json!({"model_id":model.id,"model_code":model.code,"reasoning_effort":model.reasoning_effort,
        "request_limit":round.request_limit,(inputs.channel.protocol):inputs.proof});
    Ok((request, admission))
}

pub(in crate::app::conversation) async fn dispatch(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    key: &Encryption,
    round: Uuid,
) -> Result<Option<Uuid>, InferenceError> {
    let inputs = binding::capture(tx, key, round).await?;
    let agent = serde_json::from_value(inputs.proof["agent"].clone()).map_err(|_| DENIED)?;
    let (model, system) = context(tx, agent, &inputs.language, inputs.group).await?;
    let claim = RoundClaim {
        round_id: round,
        attempt_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id: agent,
        model_id: model.id,
        model_code: model.code.clone(),
        reasoning_effort: model.reasoning_effort.clone(),
        request_limit: Some(
            crate::app::inference::embedded_limit::limits(tx, false)
                .await
                .map_err(storage)?
                .0,
        ),
    };
    let (request, admission) = prepare((model, system), &claim, &inputs)?;
    let lease: Option<DateTime<Utc>> = sqlx::query_scalar(
        "UPDATE public.conversation_rounds r SET status='CLAIMED',lease_owner=$2,lease_token=$3,
           lease_expires_at=clock_timestamp()+make_interval(secs=>$4),attempt_count=1
         WHERE r.id=$1 AND r.status='FROZEN' AND r.attempt_count=0 AND r.lease_token IS NULL
           AND r.lease_owner IS NULL AND r.finished_at IS NULL
           AND NOT EXISTS(SELECT FROM public.conversation_round_attempts WHERE round_id=r.id)
           AND NOT EXISTS(SELECT FROM public.conversation_rounds other WHERE other.room_id=r.room_id
                AND (other.status IN ('CLAIMED','RUNNING') OR (other.status='SUCCEEDED'
                     AND other.delivery_state IN ('PENDING','SENDING')
                     AND EXISTS(SELECT FROM public.conversation_round_attempts attempt
                        WHERE attempt.round_id=other.id AND attempt.worker_id=$2))))
         RETURNING lease_expires_at",
    )
    .bind(round)
    .bind(inputs.channel.worker)
    .bind(claim.lease_token)
    .bind(LEASE_SECONDS)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?;
    let Some(lease_until) = lease else {
        return Ok(None);
    };
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts(id,round_id,attempt_number,worker_id,lease_token,status,inference_admission)
         VALUES($1,$2,1,$3,$4,'CLAIMED',$5)"
    ).bind(claim.attempt_id).bind(round).bind(inputs.channel.worker).bind(claim.lease_token).bind(admission)
     .execute(&mut **tx).await.map_err(storage)?;
    let current = ConversationAuthority {
        context_service: None,
        room_id: inputs.room,
        requester_user_id: inputs.requester,
        lease_until,
        request_limit: claim.request_limit,
        correlation_ref: inputs.channel.reference(&claim),
        canonical_prompt_digest: None,
        checkout: None,
    };
    persist_enqueue(
        tx,
        store,
        OriginClaim::Round(claim.clone()),
        &request,
        current,
        None,
        None,
    )
    .await?;
    crate::app::conversation::activity::notify(tx, inputs.room, round)
        .await
        .map_err(storage)?;
    Ok(Some(claim.attempt_id))
}

pub(in crate::app::conversation) async fn project(
    tx: &mut Tx<'_>,
    key: Option<&Encryption>,
    round: &RoundClaim,
    authority: &InferenceAuthority,
    request: &InferenceRequest,
    state: InferenceState,
    result: &AIResult,
    completed: DateTime<Utc>,
    digest: Option<&str>,
) -> Result<Projection, InferenceError> {
    let permitted = authorize(
        tx,
        key,
        &OriginClaim::Round(round.clone()),
        authority,
        request,
        Some(completed),
    )
    .await;
    if matches!(permitted, Err(InferenceError::Storage)) {
        return Err(InferenceError::Storage);
    }
    let worker = Channel::from_authority(authority)?.worker;
    let owned=sqlx::query_scalar::<_,Uuid>(
        "SELECT r.id FROM public.conversation_rounds r JOIN public.conversation_round_attempts a ON a.round_id=r.id
         WHERE r.id=$1 AND a.id=$2 AND a.worker_id=$3 AND r.lease_owner=$3
          AND r.lease_token=$4 AND a.lease_token=$4 AND r.status='CLAIMED' AND a.status='CLAIMED'
          AND r.delivery_state='PENDING' AND NOT r.effect_started FOR NO KEY UPDATE OF r,a"
    ).bind(round.round_id).bind(round.attempt_id).bind(worker).bind(round.lease_token)
     .fetch_optional(&mut **tx).await.map_err(storage)?;
    if owned.is_none() {
        return Ok(Projection::NoLongerOwned);
    }
    if permitted.is_ok()
        && state == InferenceState::Completed
        && result.success
        && !result.result.trim().is_empty()
        && result.tools_used.is_empty()
        && !result.result.contains('\0')
    {
        let accepted = projection::external_reply(round, result, digest);
        finish_round(
            tx,
            round,
            "SUCCEEDED",
            "SUCCESS",
            "PENDING",
            &accepted,
            None,
            true,
        )
        .await?;
    } else {
        finish_round(
            tx,
            round,
            "FAILED",
            "ERROR",
            "SKIPPED",
            &json!({"success":false}),
            Some(CANNOT_COMPLETE),
            true,
        )
        .await?;
    }
    Ok(Projection::Recorded)
}
