//! A display request is a room event, never a document grant or a read receipt.
use super::*;
use serde_json::json;

pub(super) fn schema() -> Value {
    json!({"type":"object","properties":{"document":{"type":"string","maxLength":4096}},
       "required":["document"],"additionalProperties":false})
}

fn identifier(input: &str) -> Option<Uuid> {
    let value = input.trim();
    if value.len() > 4096 {
        return None;
    }
    if !value.starts_with('/') && !value.starts_with("https://") && !value.starts_with("http://") {
        return Uuid::parse_str(value.strip_prefix("document://").unwrap_or(value)).ok();
    }
    let origin = url::Url::parse(
        &std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into()),
    )
    .ok()?;
    let url = origin.join(value).ok()?;
    if url.origin() != origin.origin()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.path(), "/documents" | "/memory/documents")
    {
        return None;
    }
    let mut ids = url.query_pairs().filter(|(k, _)| k == "document_id");
    let id = Uuid::parse_str(&ids.next()?.1).ok()?;
    ids.next().is_none().then_some(id)
}

async fn checked(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<(Uuid, Uuid, i32, i32, String), InferenceError> {
    let Context::Conversation { claim, requester } = context else {
        return Err(InferenceError::Forbidden);
    };
    let (_, Permit::DocumentShow(room, scope)) = admit(tx, context, binding, call).await? else {
        return Err(InferenceError::Forbidden);
    };
    let document = call
        .arguments
        .get("document")
        .filter(|_| call.arguments.len() == 1)
        .and_then(Value::as_str)
        .and_then(identifier)
        .ok_or(InferenceError::InvalidRequest(INVALID_TOOL_ARGUMENTS))?;
    if !crate::app::document::may_display(tx, *requester, None, claim.agent_id, document, &scope)
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok((room, document, claim.agent_id, *requester, scope))
}

fn receipt(room: Uuid, document: Uuid) -> Value {
    json!({"status":"requested","uri":format!("document://{document}"),"room_id":room})
}

pub(crate) async fn invoke(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<Outcome, InferenceError> {
    let (room, document, agent, requester, scope) = match checked(tx, context, binding, call).await
    {
        Ok(value) => value,
        Err(InferenceError::InvalidRequest(_)) => {
            return Ok(Outcome::Rejected(json!(INVALID_TOOL_ARGUMENTS)));
        }
        Err(e) => return Err(e),
    };
    // Context::lock has serialized native admissions for this room.
    let fresh=sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM public.conversation_round_messages i
         JOIN public.messenger_messages m ON m.id=i.message_id AND m.messenger_room_id=$1
         WHERE i.round_id=$2 AND i.role='input' AND m.direction='inbound' AND m.deleted_at IS NULL
           AND m.requester_user_id=$3 AND m.platform='internal' AND m.status='admitted'
           AND NOT EXISTS(SELECT FROM public.messenger_messages n WHERE n.messenger_room_id=$1
             AND n.direction='inbound' AND n.deleted_at IS NULL AND n.journal_position>m.journal_position)
         FOR SHARE OF i,m)"
    ).bind(room).bind(binding.run).bind(requester).fetch_one(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    if !fresh {
        return Err(InferenceError::Forbidden);
    }
    crate::core::websocket::notify(
        tx,
        "chat.document_show",
        Some(&format!("ChatRoom:{room}")),
        json!({"room_id":room,"document_id":document,"agent":agent,"requester":requester,
            "connection":binding.connection,"scope":scope}),
    )
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(Outcome::Completed(receipt(room, document)))
}

pub(super) async fn verify(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<(), InferenceError> {
    match checked(tx, context, binding, call).await {
        Ok((room, document, ..)) if *result == receipt(room, document) => Ok(()),
        Err(InferenceError::InvalidRequest(_))
            if result.as_str() == Some(INVALID_TOOL_ARGUMENTS) =>
        {
            Ok(())
        }
        Err(e) => Err(e),
        _ => Err(InferenceError::Forbidden),
    }
}
