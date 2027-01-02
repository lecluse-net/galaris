//! The same MCP name can address a peer Work or the caller's own Chat.
//! Revalidate the chosen branch on every call, never substitute a recipient.
use super::*;

pub(crate) fn is_peer(call: &EffectCall) -> bool {
    call.tool_name == caps::PEER_MESSAGE.name
        && call
            .arguments
            .get("user")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("agent:"))
}

pub(super) async fn require_send(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    requester: i32,
) -> Result<Option<i32>, InferenceError> {
    let role = crate::app::mcp::execution_port::work::inference::tool_effects::requester_role(tx, claim).await?;
    if !crate::core::authorize::lock_any(tx, requester, role, &["CHAT_SEND"])
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(role)
}

pub(super) struct Grant {
    pub requester: i32,
    pub digest: [u8; 32],
    pub peer: bool,
    pub room: Uuid,
    pub sender: Uuid,
}

pub(super) async fn personal_room(
    tx: &mut Tx<'_>,
    service: i32,
    connection: i32,
    requester: i32,
) -> Result<(Uuid, Uuid), InferenceError> {
    crate::app::messenger::personal_room(tx, service, connection, requester)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)
}

pub(super) async fn direct(
    tx: &mut Tx<'_>,
    context: &Context,
    access: &Access,
    tool: &caps::Tool,
) -> Result<(i32, i32, Grant), InferenceError> {
    let (claim, _) = context.work()?;
    let agent = claim.agent_id;
    let requester = access.work_owner()?;
    let (service, connection) = caps::room_account(tx, agent, Some(tool)).await?;
    crate::app::mcp::execution_port::work::inference::tool_effects::room_reader(tx, claim, requester, connection)
        .await?;
    require_send(tx, claim, requester).await?;
    let grant = direct_recipient(tx, claim, requester, service, connection).await?;
    Ok((service, connection, grant))
}

/// File delivery already holds the room, role and send permission locks.
pub(super) async fn direct_recipient(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    requester: i32,
    service: i32,
    connection: i32,
) -> Result<Grant, InferenceError> {
    let (room, sender) = personal_room(tx, service, connection, requester).await?;
    // Team scope is independent from direct delivery. Bind it even if an earlier
    // mutation has since made a child Work ineligible in this execution.
    let scope = match caps::dialogue_account(tx, claim.agent_id, true).await {
        Ok((s, c, scope)) if (s, c) == (service, connection) => Some(scope),
        Err(InferenceError::Forbidden) => None,
        Err(e) => return Err(e),
        _ => return Err(InferenceError::Forbidden),
    };
    let digest = Sha256::digest(format!(
        "recipient:{requester}:{room}:{sender}:{scope:?}:{}",
        claim.attempt_id
    ))
    .into();
    Ok(Grant { digest, requester, peer: false, room, sender })
}

pub(super) async fn bind(
    tx: &mut Tx<'_>,
    context: &Context,
    access: &Access,
) -> Result<(i32, i32, &'static str, Value, Permit), InferenceError> {
    let peer = match delegation::source(tx, context, access, true).await {
        Ok(grant) => Some(grant),
        Err(InferenceError::Forbidden) => None,
        Err(e) => return Err(e),
    };
    let (service, connection, mut grant) = match direct(tx, context, access, &caps::PEER_MESSAGE).await {
        Ok(v) => v,
        Err(InferenceError::Forbidden) => {
            let (s, c, d) = peer.ok_or(InferenceError::Forbidden)?;
            return Ok((
                s,
                c,
                caps::PEER_MESSAGE.description,
                delegation::message_schema(),
                Permit::Delegate(d),
            ));
        }
        Err(e) => return Err(e),
    };
    grant.peer = peer.is_some_and(|(s, c, _)| (s, c) == (service, connection));
    let mut schema = delegation::message_schema();
    schema["required"] = serde_json::json!(["user", "message"]);
    schema["properties"]["wait_for_reply"] = serde_json::json!({"type":"boolean","default":false});
    let targets = "requester|user:[0-9]{1,10}|[0-9a-f-]{36}";
    let (description, pattern) = if grant.peer {
        (
            "For private delivery to the human requester use user=requester (or their exact user:<ID> or Chat UUID), omit wait_for_reply. For an agent:<ID> from agent_list set wait_for_reply=true to delegate a text contribution instead.",
            format!("^({targets}|agent:[0-9]{{1,10}})$"),
        )
    } else {
        (
            "Send to the human requester's private internal Chat with user=requester (or their exact user:<ID> or Chat UUID). Omit wait_for_reply. No other recipient or channel is available.",
            format!("^({targets})$"),
        )
    };
    schema["properties"]["user"]["pattern"] = Value::String(pattern);
    Ok((
        service,
        connection,
        description,
        schema,
        Permit::Recipient(grant),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    user: String,
    message: String,
    channel: Option<String>,
    service_code: Option<String>,
    #[serde(default)]
    wait_for_reply: bool,
}

impl Grant {
    pub(super) fn arguments(&self, args: Value) -> Result<Value, InferenceError> {
        let invalid = InferenceError::InvalidRequest(
            "Use user=requester for private Chat delivery and omit wait_for_reply.",
        );
        let req: Request = serde_json::from_value(args)
            .map_err(|_| InferenceError::InvalidRequest("Invalid Chat recipient."))?;
        if req.wait_for_reply
            || req.channel.as_deref().is_some_and(|s| s != "internal")
            || req.service_code.as_deref().is_some_and(|s| s != "chat")
            || (req.user != "requester"
                && req.user != format!("user:{}", self.requester)
                && req.user != self.sender.to_string())
        {
            return Err(invalid);
        }
        Ok(serde_json::json!({"room_id":self.room,"message":req.message}))
    }
}
