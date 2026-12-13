//! A Work may synthesize a voice message only for its own Chat requester.
use super::*;
use crate::app::{
    llm::chat_speech,
    messenger::native_history::delivery::{Send, files::Pending},
    work::inference::tool_effects,
};
use serde_json::json;
const DENY: InferenceError = InferenceError::Forbidden;
pub(crate) struct Grant {
    pub(super) signature: [u8; 32],
    recipient: recipient::Grant,
    connection: i32,
}

pub(crate) fn direct(binding: &Binding) -> bool {
    binding.name == caps::AUDIO_MESSAGE.name && !binding.ask
}

pub(crate) async fn scope(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: i32,
) -> Result<Value, InferenceError> {
    if crate::core::storage::configured_file_root().is_none() {
        return Err(DENY);
    }
    let voice = chat_speech::selection(tx, agent, requester).await?;
    let (service, connection) = caps::room_account(tx, agent, None).await?;
    let (room, sender) = recipient::personal_room(tx, service, connection, requester).await?;
    Ok(
        json!({"room":room,"sender":sender,"connection":connection,"voice":Sha256::digest(voice.to_string()).to_vec()}),
    )
}

pub(crate) async fn approved(
    tx: &mut Tx<'_>,
    ctx: &Context,
    call: &EffectCall,
) -> Result<Grant, InferenceError> {
    let (claim, _) = ctx.work()?;
    let requester = authorize_work(tx, claim)
        .await?
        .requester_user_id
        .ok_or(DENY)?;
    service_reads::require_owner(tx, claim.agent_id, Some(requester)).await?;
    let permit = crate::app::services::service_change::grant(
        tx,
        claim.agent_id,
        caps::ServiceChange::AudioMessage,
    )
    .await?;
    let connection = permit.scope.connection_id;
    tool_effects::room_reader(tx, claim, requester, connection).await?;
    recipient::require_send(tx, claim, requester).await?;
    let (room, sender) =
        recipient::personal_room(tx, permit.scope.service_id, connection, requester).await?;
    let grant = Grant {
        signature: permit.hash,
        recipient: recipient::Grant {
            requester,
            room,
            sender,
            digest: permit.hash,
            peer: false,
        },
        connection,
    };
    grant.arguments(call)?;
    Ok(grant)
}

pub(crate) fn schema() -> Value {
    let unit = json!({"type":["number","null"],"minimum":0,"maximum":1});
    json!({"type":"object","additionalProperties":false,"required":["user","message"],"properties":{
        "user":{"type":"string"},"message":{"type":"string","minLength":1,"maxLength":10000},
        "channel":{"enum":["","internal"]},"service_code":{"enum":[null,"chat"]},"account_email":{"type":"null"},
        "language":{"type":"string"},"voice":{"type":"string"},"model":{"type":"string"},
        "speed":{"type":"number","minimum":0.25,"maximum":4},"pitch":{"type":"number","minimum":-20,"maximum":20},
        "stability":unit,"similarity_boost":unit,"style":unit,"use_speaker_boost":{"type":["boolean","null"]}
    }})
}

pub(super) async fn bind(
    tx: &mut Tx<'_>,
    ctx: &Context,
) -> Result<(i32, i32, Grant), InferenceError> {
    let (claim, _) = ctx.work()?;
    if crate::core::storage::configured_file_root().is_none() {
        return Err(DENY);
    }
    let (service, connection, recipient) = recipient::direct(tx, ctx, &caps::AUDIO_MESSAGE).await?;
    let selection = chat_speech::selection(tx, claim.agent_id, recipient.requester).await?;
    let signature = Sha256::digest(json!([recipient.digest, selection]).to_string()).into();
    Ok((
        service,
        connection,
        Grant {
            signature,
            recipient,
            connection,
        },
    ))
}

impl Grant {
    fn arguments(
        &self,
        call: &EffectCall,
    ) -> Result<(String, chat_speech::Options), InferenceError> {
        let mut args = call.arguments.clone();
        let user = args.remove("user").ok_or(DENY)?;
        if user != format!("user:{}", self.recipient.requester)
            && user != self.recipient.sender.to_string()
            || args
                .remove("channel")
                .is_some_and(|v| v != "" && v != "internal")
            || args
                .remove("service_code")
                .is_some_and(|v| !v.is_null() && v != "chat")
            || args.remove("account_email").is_some_and(|v| !v.is_null())
        {
            return Err(DENY);
        }
        let text = args.remove("message").ok_or(DENY)?;
        Ok((
            text.as_str().ok_or(DENY)?.to_owned(),
            serde_json::from_value(Value::Object(args)).map_err(|_| DENY)?,
        ))
    }

    pub(crate) async fn deliver(
        &self,
        tx: &mut Tx<'_>,
        ctx: &Context,
        call: &EffectCall,
        audio: &[u8],
        receipt: Option<&Value>,
    ) -> Result<(Value, Option<Pending>), InferenceError> {
        self.arguments(call)?;
        let (claim, _) = ctx.work()?;
        let send = Send {
            agent: claim.agent_id,
            requester: self.recipient.requester,
            connection: self.connection,
            operation: call.operation_id,
            work: claim.work_id,
            attempt: claim.attempt_id,
        };
        let french = ctx.french(tx).await?;
        send.voice_message(tx, self.recipient.room, french, audio, receipt)
            .await
    }

    pub(crate) async fn synthesize(
        &self,
        state: crate::core::http::AppState,
        tx: Tx<'static>,
        ctx: &Context,
        call: &EffectCall,
    ) -> Result<Vec<u8>, InferenceError> {
        let (claim, _) = ctx.work()?;
        let (text, options) = self.arguments(call)?;
        chat_speech::render(
            state,
            tx,
            self.recipient.requester,
            claim.agent_id,
            crate::app::llm::store::specialist::avatar::WorkSource {
                work_id: claim.work_id,
                attempt_id: claim.attempt_id,
                run_id: claim.run_id,
            },
            text,
            options,
        )
        .await
    }
}

pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    ctx: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<Grant, InferenceError> {
    let (_, Permit::AudioMessage(grant)) = admit(tx, ctx, binding, call).await? else {
        return Err(DENY);
    };
    grant.arguments(call)?;
    let (claim, lease) = ctx.work()?;
    tool_effects::reserve(tx, claim, *lease, call, binding).await?;
    Ok(grant)
}
