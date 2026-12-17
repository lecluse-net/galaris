use super::*;
use crate::app::messenger::external_ingress::input::{self, ContactAuthority, InputStatus};
use crate::bridge::telegram::live::admitted_binding;
use sha2::{Digest, Sha256};

pub(super) struct Inputs {
    pub(super) channel: Channel,
    pub room: Uuid,
    pub group: bool,
    pub requester: Option<i32>,
    pub language: String,
    pub proof: Value,
    pub account: [u8; 32],
    pub prompt: String,
}

pub(super) async fn capture(
    tx: &mut Tx<'_>,
    key: &Encryption,
    round: Uuid,
) -> Result<Inputs, InferenceError> {
    // Resolve the account before taking the room lock. Re-read all links
    // under that lock so an input appended in the meantime is never lost.
    let (connection,service,agent,platform):(i32,i32,i32,String)=sqlx::query_as(
        "SELECT c.id,c.service_id,c.agent_id,m.platform FROM public.conversation_rounds r
         JOIN public.messenger_rooms room ON room.id=r.room_id
         JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='input' AND l.sequence=1
         JOIN public.messenger_messages m ON m.id=l.message_id
         JOIN public.connections c ON c.id=room.connection_id
         WHERE r.id=$1 AND c.active"
    ).bind(round).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let channel = Channel::from_platform(&platform)?;
    let scope = Scope {
        connection_id: connection,
        service_id: service,
        agent_id: agent,
        protocol: channel.protocol,
    };
    external_ingress::lock_scope(tx, scope)
        .await
        .map_err(ingress)?;
    let (room,requester,language,contact,group):(Uuid,Option<i32>,String,String,bool)=sqlx::query_as(
        "SELECT room.id,r.requester_user_id,r.language,r.contact_permission_key,room.kind='group'
         FROM public.conversation_rounds r JOIN public.messenger_rooms room ON room.id=r.room_id
         WHERE room.connection_id=$2 AND (room.kind='direct' OR (room.kind='group' AND $5='one_bot')) AND room.deleted_at IS NULL
           AND EXISTS(SELECT FROM public.agents WHERE id=$4 AND agent_driver IN ('internal','claude_embedded') AND deleted_at IS NULL)
           AND r.id=$1 AND r.contact_permission_key IS NOT NULL AND NOT r.contact_authorization_pending
           AND r.voice_session_id IS NULL AND r.driver_code='internal' AND r.control_action IS NULL
           AND NOT r.response_only AND r.encrypted_checkpoint IS NULL AND r.delivery_state='PENDING'
           AND NOT r.effect_started AND (r.source_round_id IS NULL OR EXISTS (SELECT FROM public.conversation_rounds prior JOIN public.conversation_round_attempts p ON p.round_id=prior.id AND p.attempt_number=prior.attempt_count WHERE prior.id=r.source_round_id AND prior.room_id=r.room_id AND prior.status='SUPERSEDED' AND prior.resolved_by_round_id=r.id AND p.worker_id=$3 AND p.status='SUCCESS'))
         FOR NO KEY UPDATE OF room,r"
    ).bind(round).bind(connection).bind(channel.worker).bind(agent).bind(channel.protocol).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let ids:Vec<Uuid>=sqlx::query_scalar(
        "SELECT message_id FROM public.conversation_round_messages WHERE round_id=$1 AND role='input'
         AND consumed_at IS NULL ORDER BY sequence LIMIT 101 FOR SHARE"
    ).bind(round).fetch_all(&mut **tx).await.map_err(storage)?;
    if ids.is_empty() || ids.len() > 100 {
        return Err(DENIED);
    }
    let mut digest = Sha256::new();
    digest.update(round.as_bytes());
    let mut prompts = Vec::new();
    let mut account = None;
    let mut participants = None;
    for source in &ids {
        let row = input::lock_input(tx, scope, *source)
            .await
            .map_err(ingress)?;
        if (!row.is_direct() && channel.protocol != "one_bot")
            || row.status() != InputStatus::Admitted
            || !row.belongs_to(round)
            || (channel.protocol == "telegram" && row.has_attachments())
            || matches!(channel.protocol, "matrix" | "whatsapp" | "one_bot")
                && external_ingress::push::has_media(tx, scope, *source)
                    .await
                    .map_err(storage)?
            || row.contact_key() != contact
            || row.room() != room
            || row.requester_user_id() != requester
            || row.text().trim().is_empty()
            || row.text().len() > 65536
            || !matches!(
                input::contact_authority(tx, scope, &row)
                    .await
                    .map_err(ingress)?,
                ContactAuthority::Allowed
            )
        {
            return Err(DENIED);
        }
        if let Some((sender, recipient)) = &participants {
            if sender != row.sender_id() || recipient != row.recipient_id() {
                return Err(DENIED);
            }
        } else {
            participants = Some((row.sender_id().to_owned(), row.recipient_id().to_owned()));
            let room = row.room_id();
            let sender = row.sender_id();
            let bot = row.recipient_id();
            use crate::{
                app::messenger::external_delivery::DeliveryError,
                bridge::{matrix, one_bot, whatsapp},
            };
            let delivery_error = |error| match error {
                DeliveryError::Storage(_) => InferenceError::Storage,
                _ => DENIED,
            };
            let binding = match channel.protocol {
                "matrix" => matrix::admitted_binding(tx, scope, key, room, sender, bot).await?,
                "whatsapp" => whatsapp::admitted_binding(tx, scope, key, room, sender, bot)
                    .await
                    .map_err(delivery_error)?,
                "nextcloud_talk" => {
                    crate::bridge::nextcloud::talk::admitted_binding(tx, scope, key, *source)
                        .await
                        .map_err(delivery_error)?
                }
                "one_bot" => {
                    one_bot::admitted_binding(tx, scope, key, room, sender, bot, row.is_direct())
                        .await
                        .map_err(delivery_error)?
                }
                "telegram" => admitted_binding(tx, scope, key, room, sender, bot)
                    .await
                    .map_err(|error| match error {
                        crate::bridge::telegram::polling::Error::Journal => InferenceError::Storage,
                        _ => DENIED,
                    })?,
                _ => return Err(DENIED),
            };
            account = Some(binding);
            digest.update(binding);
        }
        digest.update(
            serde_json::to_vec(&json!([
                source,
                room,
                requester,
                row.sender(),
                row.sender_id(),
                row.recipient_id(),
                row.room_id(),
                row.text()
            ]))
            .map_err(|_| InferenceError::Storage)?,
        );
        prompts.push(row.text().to_owned());
    }
    let count = text_admission::recent_prompt_count(prompts.iter().map(String::as_str));
    let prompt = prompts[prompts.len() - count..].join("\n\n");
    if prompt.trim().is_empty() {
        return Err(DENIED);
    }
    Ok(Inputs {
        channel,
        account: account.ok_or(DENIED)?,
        room,
        group,
        requester,
        language,
        prompt,
        proof: json!({"connection":connection,"service":service,
        "agent":agent,"inputs":ids,"digest":hex::encode(digest.finalize())}),
    })
}

pub(in crate::app::conversation::execution) async fn authorize(
    tx: &mut Tx<'_>,
    key: Option<&Encryption>,
    claim: &OriginClaim,
    authority: &InferenceAuthority,
    request: &InferenceRequest,
    completed: Option<DateTime<Utc>>,
) -> Result<ConversationAuthority, InferenceError> {
    let OriginClaim::Round(round) = claim else {
        return Err(DENIED);
    };
    let inputs = capture(tx, key.ok_or(DENIED)?, round.round_id).await?;
    let (admission, lease): (Value, DateTime<Utc>) = sqlx::query_as(
        "SELECT a.inference_admission,r.lease_expires_at FROM public.conversation_round_attempts a
         JOIN public.conversation_rounds r ON r.id=a.round_id AND r.lease_token=a.lease_token
         WHERE a.id=$1 AND r.id=$2 AND r.lease_token=$3 AND a.worker_id=$4 AND r.lease_owner=$4
           AND r.status='CLAIMED' AND r.attempt_count=1 AND a.attempt_number=1
           AND a.status='CLAIMED' AND a.finished_at IS NULL AND r.lease_expires_at IS NOT NULL
         FOR SHARE OF a",
    )
    .bind(round.attempt_id)
    .bind(round.round_id)
    .bind(round.lease_token)
    .bind(inputs.channel.worker)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)?;
    crate::app::conversation::inference::check_lease(tx, lease, completed).await?;
    let model = context(tx, round.agent_id, &inputs.language, inputs.group).await?;
    let (expected, expected_admission) = prepare(model, round, &inputs)?;
    let correlation = inputs.channel.reference(round);
    if authority.requester_user_id != inputs.requester
        || authority.source_id.as_deref() != Some(correlation.as_str())
        || authority.has_conversation_inputs()
        || authority.conversation_image.is_some()
        || authority.profile_fallback.is_some()
        || admission != expected_admission
        || serde_json::to_value(request).map_err(|_| DENIED)?
            != serde_json::to_value(&expected).map_err(|_| DENIED)?
    {
        return Err(DENIED);
    }
    Ok(ConversationAuthority {
        context_service: None,
        requester_user_id: inputs.requester,
        room_id: inputs.room,
        lease_until: lease,
        request_limit: Some(1),
        correlation_ref: correlation,
        canonical_prompt_digest: None,
        checkout: None,
    })
}
