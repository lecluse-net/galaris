//! A Work may deliver a private JSON copy to its own human requester.
use super::*;
use crate::app::{
    messenger::native_history::{
        delivery::{Send, files::Pending},
        summary,
    },
    work::inference::tool_effects,
};
use serde_json::json;
const DENIED: InferenceError = InferenceError::Forbidden;
pub(super) struct Grant {
    pub signature: [u8; 32],
    requester: i32,
    connection: i32,
    recipient: Option<recipient::Grant>,
}
pub(super) async fn bind(
    tx: &mut Tx<'_>,
    ctx: &Context,
    access: &Access,
    direct: bool,
) -> Result<(i32, i32, &'static str, Value, Permit), InferenceError> {
    let (claim, _) = ctx.work()?;
    let requester = access.work_owner()?;
    if crate::core::storage::configured_file_root().is_none() {
        return Err(DENIED);
    }
    let agent = claim.agent_id;
    let tool = if direct {
        &caps::DIRECT_FILE
    } else {
        &caps::ROOM_FILE
    };
    let (service, connection) = caps::room_account(tx, agent, Some(tool)).await?;
    tool_effects::room_reader(tx, claim, requester, connection).await?;
    let role = recipient::require_send(tx, claim, requester).await?;
    if !summary::available(tx, agent, requester).await? {
        return Err(DENIED);
    }
    let (recipient, schema) = if direct {
        let grant = recipient::direct_recipient(tx, claim, requester, service, connection).await?;
        (
            Some(grant),
            json!({"additionalProperties":false,"type":"object","properties":{
            "user_id":{"type":"string"},"resource_uri":{"type":"string"},"message":{"type":"string","default":""},"channel":{"type":"string","default":""},
            "service_code":{"type":["string","null"]},"account_email":{"type":["string","null"]}},"required":["user_id","resource_uri"]}),
        )
    } else {
        (
            None,
            json!({"additionalProperties":false,"type":"object","properties":{"room_id":{"type":"string"},"filename":{"type":"string"},"message":{"type":"string","default":""}},"required":["room_id","filename"]}),
        )
    };
    let files = caps::file_delivery_access(tx, agent).await?;
    let required = [
        &["FILE_ACCESS", "FILE_EDIT"][..],
        &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"][..],
    ];
    let granted = crate::core::authorize::lock_granted_codes_in(tx, requester, role, &required.concat())
        .await
        .map_err(|_| InferenceError::Storage)?;
    if !required.iter().all(|group| group.iter().any(|code| granted.contains(*code))) {
        return Err(DENIED);
    }
    let signature = Sha256::digest(
        json!([requester, role, files, recipient.as_ref().map(|g| g.digest)]).to_string(),
    )
    .into();
    Ok((
        service,
        connection,
        tool.description,
        schema,
        Permit::SendFile(Grant {
            signature,
            requester,
            connection,
            recipient,
        }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Direct {
    user_id: String,
    resource_uri: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    channel: String,
    service_code: Option<String>,
    account_email: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Room {
    room_id: String,
    filename: String,
    #[serde(default)]
    message: String,
}

impl Grant {
    pub(super) async fn apply(
        &self,
        tx: &mut Tx<'_>,
        context: &Context,
        call: &EffectCall,
        verify: bool,
    ) -> Result<(Value, Option<Pending>), InferenceError> {
        let args = Value::Object(call.arguments.clone());
        let (room, uri, note) = if let Some(grant) = &self.recipient {
            let req: Direct = serde_json::from_value(args).map_err(|_| DENIED)?;
            if req.account_email.is_some()
                || !matches!(req.channel.as_str(), "" | "internal")
                || req.service_code.as_deref().is_some_and(|s| s != "chat")
                || !(req.user_id == format!("user:{}", self.requester)
                    || req.user_id == grant.sender.to_string())
            {
                return Err(DENIED);
            }
            (grant.room.to_string(), req.resource_uri, req.message)
        } else {
            let req: Room = serde_json::from_value(args).map_err(|_| DENIED)?;
            (req.room_id, req.filename, req.message)
        };
        let (claim, _) = context.work()?;
        let send = Send {
            agent: claim.agent_id,
            requester: self.requester,
            connection: self.connection,
            operation: call.operation_id,
            work: claim.work_id,
            attempt: claim.attempt_id,
        };
        let french = context.french(tx).await?;
        Box::pin(send.copy_json(tx, room, &uri, note, verify, french)).await
    }
}

pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<(Outcome, Pending), InferenceError> {
    let (_, Permit::SendFile(grant)) = admit(tx, context, binding, call).await? else {
        return Err(DENIED);
    };
    let (claim, lease) = context.work()?;
    tool_effects::reserve(tx, claim, *lease, call, binding).await?;
    let (result, pending) = Box::pin(grant.apply(tx, context, call, false)).await?;
    tool_effects::finish(tx, claim, call, binding, &result).await?;
    Ok((Outcome::Completed(result), pending.ok_or(DENIED)?))
}
