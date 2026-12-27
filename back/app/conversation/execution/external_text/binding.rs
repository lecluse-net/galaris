use super::*;
use crate::app::messenger::external_ingress::input::{self, ContactAuthority, InputStatus};
use crate::bridge::telegram::live::observed_binding;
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

async fn account_binding(
    tx: &mut Tx<'_>,
    scope: Scope,
    key: &Encryption,
    row: &input::ExternalInput,
) -> Result<[u8; 32], InferenceError> {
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
    Ok(match scope.protocol {
        "matrix" => {
            matrix::admitted_room_binding(tx, scope, key, room, sender, bot, row.is_direct())
                .await?
        }
        "whatsapp" => whatsapp::admitted_binding(tx, scope, key, room, sender, bot)
            .await
            .map_err(delivery_error)?,
        "nextcloud_talk" => {
            crate::bridge::nextcloud::talk::admitted_binding(tx, scope, key, row.id())
                .await
                .map_err(delivery_error)?
        }
        "one_bot" => {
            one_bot::admitted_binding(tx, scope, key, room, sender, bot, row.is_direct())
                .await
                .map_err(delivery_error)?
        }
        "telegram" => observed_binding(tx, scope, key, row)
            .await
            .map_err(|error| match error {
                crate::bridge::telegram::polling::Error::Journal => InferenceError::Storage,
                _ => DENIED,
            })?,
        _ => return Err(DENIED),
    })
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
         WHERE room.connection_id=$2 AND (room.kind='direct' OR (room.kind='group' AND $5 IN ('one_bot','matrix','telegram','nextcloud_talk'))) AND room.deleted_at IS NULL
           AND EXISTS(SELECT FROM public.agents WHERE id=$4 AND agent_driver IN ('internal','claude_embedded') AND deleted_at IS NULL)
           AND r.id=$1 AND r.contact_permission_key IS NOT NULL AND NOT r.contact_authorization_pending
           AND r.voice_session_id IS NULL AND r.driver_code='internal' AND r.control_action IS NULL
           AND NOT r.response_only AND r.encrypted_checkpoint IS NULL AND r.delivery_state='PENDING'
           AND NOT r.effect_started AND (r.source_round_id IS NULL OR EXISTS (SELECT FROM public.conversation_rounds prior JOIN public.conversation_round_attempts p ON p.round_id=prior.id AND p.attempt_number=prior.attempt_count WHERE prior.id=r.source_round_id AND prior.room_id=r.room_id AND prior.status='SUPERSEDED' AND prior.resolved_by_round_id=r.id AND p.worker_id=$3 AND p.status='SUCCESS'))
         FOR NO KEY UPDATE OF room,r"
    ).bind(round).bind(connection).bind(channel.worker).bind(agent).bind(channel.protocol).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let ids:Vec<Uuid>=sqlx::query_scalar(
        "SELECT message_id FROM public.conversation_round_messages WHERE round_id=$1 AND role='input'
         AND consumed_at IS NULL ORDER BY sequence FOR SHARE"
    ).bind(round).fetch_all(&mut **tx).await.map_err(storage)?;
    if ids.is_empty() {
        return Err(DENIED);
    }
    // The account is pinned above. Messenger locks the whole ordered batch,
    // rejecting any missing rows or a mixture of requester identities.
    let rows = input::lock_round_inputs(tx, scope, &ids).await.map_err(ingress)?;
    let first = rows.first().ok_or(DENIED)?;
    if rows.iter().any(|row| {
        row.is_direct() == group
            || row.status() != InputStatus::Admitted
            || !row.belongs_to(round)
            || row.contact_key() != contact
            || row.room() != room
            || row.requester_user_id() != requester
            || row.sender() != first.sender()
            || row.sender_id() != first.sender_id()
            || row.recipient_id() != first.recipient_id()
            || (row.text().trim().is_empty() && !row.has_attachments())
    }) {
        return Err(DENIED);
    }
    if channel.protocol == "telegram" && group {
        for row in rows.iter().skip(1) {
            observed_binding(tx, scope, key, row)
                .await
                .map_err(|error| match error {
                    crate::bridge::telegram::polling::Error::Journal => InferenceError::Storage,
                    _ => DENIED,
                })?;
        }
    }
    // Every row now has the same locked sender, requester and contact.
    if !matches!(
        input::live_contact_authority(tx, scope, first).await.map_err(ingress)?,
        ContactAuthority::Allowed
    ) {
        return Err(DENIED);
    }
    let account = account_binding(tx, scope, key, first).await?;
    let mut digest = Sha256::new();
    digest.update(round.as_bytes());
    digest.update(account);
    let mut prompts = Vec::with_capacity(rows.len());
    for row in &rows {
        digest.update(
            serde_json::to_vec(&json!([
                row.id(),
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
        // The text worker has no access to the attachment bytes. Preserve
        // the caption, including when a configured file limit excluded the file.
        prompts.push(row.text());
        if row.has_attachments() {
            digest.update(b"\0attachment");
            prompts.push("[Attachment content unavailable in this text conversation.]");
        }
    }
    let prompt = prompts.join("\n\n");
    if prompt.trim().is_empty() {
        return Err(DENIED);
    }
    Ok(Inputs {
        channel,
        account,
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
        request_limit: round.request_limit,
        correlation_ref: correlation,
        canonical_prompt_digest: None,
        checkout: None,
    })
}
