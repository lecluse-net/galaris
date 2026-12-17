//! A pending redirect is tied to one native Claude submission and lease.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::super::command_argument;
use super::{DeepClaim, DeepDriver, InferenceError, Tx, Uuid, storage};
use crate::{
    app::llm::store::{hydrate_input, hydrate_result},
    core::authorize,
};

pub(in crate::app::conversation) const REDIRECT_SOURCE_FIELD: &str = "native_redirect_source";
pub(in crate::app::conversation) const REDIRECT_RESULT_FIELD: &str = "native_deep_redirect";

#[derive(Deserialize, Serialize)]
pub(super) struct Source {
    pub session_id: Uuid,
    pub submission_id: Uuid,
    pub lease_token: Uuid,
    message_id: Uuid,
    text_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<i32>,
    #[serde(default)]
    pub acknowledged: bool,
}

const SOURCE_FROM: &str = "
    FROM public.deep_submissions active
    JOIN public.deep_sessions s ON s.id=active.session_id AND s.closed_at IS NULL
    JOIN public.messenger_rooms room ON room.id=s.room_id AND room.deleted_at IS NULL
         AND room.kind='direct' AND room.conversation_type='text'
    JOIN public.connections c ON c.id=room.connection_id AND c.active AND c.agent_id=s.agent_id
    JOIN public.services service ON service.id=c.service_id AND service.code='chat'
    JOIN public.agents agent ON agent.id=s.agent_id AND agent.deleted_at IS NULL AND agent.agent_driver IN ('internal','claude_embedded')
    JOIN public.messenger_messages input ON input.id=active.message_id AND input.messenger_room_id=room.id
         AND input.connection_id=c.id AND input.service_id=c.service_id AND input.platform='internal'
         AND input.requester_user_id=s.requester_user_id AND input.created_by=s.requester_user_id
         AND input.direction='inbound' AND input.status='admitted' AND input.deleted_at IS NULL
         AND input.reply_to IS NULL AND octet_length(input.text)<=100000
         AND NOT (input.metadata ? 'rust_native_image')
    JOIN public.messenger_users sender ON sender.id=input.sender_messenger_user_id AND sender.id=input.messenger_user_id
         AND sender.service_id=c.service_id AND sender.galaris_user_id=s.requester_user_id
         AND sender.external_id='user:' || s.requester_user_id::text AND sender.external_id=input.user_id
         AND sender.agent_id IS NULL AND NOT sender.is_ai AND sender.deleted_at IS NULL
    JOIN public.messenger_room_users member ON member.room_id=room.id AND member.user_id=sender.id
         AND member.role='owner'
    JOIN public.llm_inferences i ON i.id=active.lease_token AND i.requester_user_id=s.requester_user_id
         AND i.authority->>'source_kind'='conversation'
         AND i.authority->>'scheduled_worker'='native-claude-deep'
         AND i.request->>'purpose'='conversation.deep' AND i.request#>>'{origin,kind}'='deep'
         AND i.request#>>'{origin,session_id}'=s.id::text AND i.request#>>'{origin,submission_id}'=active.id::text
         AND i.authority#>>'{origin_claim,lease_token}'=active.lease_token::text";

const REDIRECTABLE: &str =
    "s.driver_code='claude_embedded' AND NOT s.workspace_bound AND s.workspace_id IS NULL
    AND s.native_session IS NULL AND NOT s.fork_pending AND s.fork_native_source IS NULL
    AND s.inference_credential IS NULL AND s.control_credential IS NULL
    AND s.target=jsonb_build_object('provider_code','claude_embedded',
        'target_ref',concat('agent:',s.agent_id,':driver:claude_embedded'),
        'transport','embedded','ready',true,'revision','',
        'metadata',jsonb_build_object('rust_native_text',true))
    AND active.state='running' AND NOT active.stop_requested AND active.response_message_id IS NULL
    AND active.encrypted_checkpoint IS NULL
    AND (i.request ? 'run_file' OR nullif(btrim(i.request->>'prompt'),'') IS NOT NULL)";

const STAGE_SCOPE: &str = "room.id=$1 AND s.requester_user_id=$2
    AND active.lease_until>clock_timestamp() AND i.status IN ('queued','running')";

async fn frozen_digest(run: Uuid, request: Value, text: &str) -> Result<Option<String>, InferenceError> {
    let request = hydrate_input(run, request).await.map_err(|_| InferenceError::Storage)?;
    Ok(request["prompt"].as_str().filter(|value| !value.trim().is_empty())
        .map(|prompt| text_digest(text, prompt)))
}

async fn confirmed_target(
    run: Uuid,
    attempt: Uuid,
    result: Value,
    expected: Uuid,
) -> Result<bool, InferenceError> {
    let result = hydrate_result(run, attempt, result)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(result["metadata"][REDIRECT_RESULT_FIELD] == expected.to_string())
}

pub(super) async fn source(
    db: &mut Tx<'_>,
    room_id: Uuid,
    requester: i32,
) -> Result<Option<Source>, InferenceError> {
    let active = sqlx::query_as::<_, (Uuid, Uuid, Uuid, Uuid, String, Value)>(&format!(
        "SELECT s.id AS session_id,active.id AS submission_id,active.lease_token,active.message_id,
                input.text,i.request
         {SOURCE_FROM}
         WHERE {STAGE_SCOPE} AND {REDIRECTABLE} FOR SHARE OF input,sender,member",
    ))
    .bind(room_id)
    .bind(requester)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    let Some((session_id, submission_id, lease_token, message_id, text, request)) = active else {
        return Ok(None);
    };
    Ok(frozen_digest(lease_token, request, &text).await?.map(|text_digest| Source {
        session_id,
        submission_id,
        lease_token,
        message_id,
        text_digest,
        role_id: None,
        acknowledged: false,
    }))
}

pub(in crate::app::conversation) async fn steerable_submission(
    db: &mut Tx<'_>,
    room_id: Uuid,
    requester: i32,
) -> Result<Option<Uuid>, InferenceError> {
    sqlx::query_scalar(&format!(
        "SELECT active.id {SOURCE_FROM} WHERE {STAGE_SCOPE} AND {REDIRECTABLE}"
    ))
    .bind(room_id)
    .bind(requester)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)
}

async fn queued_replacement(
    db: &mut Tx<'_>,
    claim: &DeepClaim,
    replacement: Option<Uuid>,
    completed_at: Option<DateTime<Utc>>,
) -> Result<Option<Uuid>, InferenceError> {
    if claim.driver != DeepDriver::ClaudeEmbedded {
        return Ok(None);
    }
    let lock = if replacement.is_some() {
        "FOR SHARE OF input,newer,sender,member FOR UPDATE OF queued"
    } else {
        ""
    };
    let linked = sqlx::query_as::<_, (Uuid, i32, Value, String, Value, Option<Uuid>, Option<Value>)>(&format!(
        "SELECT queued.id,s.requester_user_id,queued.inference_admission#>'{{rust_text_queue,redirect}}',
                input.text,i.request,terminal.id,terminal.result {SOURCE_FROM}
         LEFT JOIN public.llm_inference_attempts terminal ON terminal.inference_id=i.id
              AND terminal.number=i.generation AND terminal.completed_at=$6::timestamptz
              AND terminal.status='interrupted' AND i.status='interrupted'
         JOIN public.deep_submissions queued ON queued.session_id=s.id AND queued.redirects_submission_id=active.id
              AND queued.state='queued' AND NOT queued.stop_requested
              AND queued.lease_token IS NULL AND queued.lease_until IS NULL AND queued.response_message_id IS NULL
         JOIN public.messenger_messages newer ON newer.id=queued.message_id AND newer.messenger_room_id=room.id
              AND newer.connection_id=c.id AND newer.service_id=c.service_id AND newer.platform='internal'
              AND newer.requester_user_id=s.requester_user_id AND newer.created_by=s.requester_user_id
              AND newer.direction='inbound' AND newer.status='admitted' AND newer.deleted_at IS NULL
              AND newer.sender_messenger_user_id=sender.id AND newer.messenger_user_id=sender.id
              AND newer.user_id=sender.external_id
              AND newer.reply_to IS NULL AND octet_length(newer.text)<=100000
              AND newer.journal_position>input.journal_position
         WHERE s.id=$1 AND active.id=$2 AND active.lease_token=$3 AND s.agent_id=$4
           AND {REDIRECTABLE} AND active.lease_until>coalesce($6,clock_timestamp())
           AND ($5::uuid IS NULL OR queued.id=$5)
           AND ($6::timestamptz IS NULL AND i.status='running' OR terminal.id IS NOT NULL)
           AND queued.inference_admission#>>'{{rust_text_queue,message_id}}'=queued.message_id::text
           AND queued.inference_admission#>>'{{rust_text_queue,requester}}'=s.requester_user_id::text
           AND queued.inference_admission#>>'{{rust_text_queue,agent_id}}'=s.agent_id::text
           AND queued.inference_admission#>>'{{rust_text_queue,redirect,session_id}}'=s.id::text
           AND queued.inference_admission#>>'{{rust_text_queue,redirect,submission_id}}'=active.id::text
           AND queued.inference_admission#>>'{{rust_text_queue,redirect,lease_token}}'=active.lease_token::text
           AND queued.inference_admission#>>'{{rust_text_queue,redirect,message_id}}'=active.message_id::text
         ORDER BY newer.journal_position LIMIT 1 {lock}",
    )).bind(claim.session_id).bind(claim.submission_id).bind(claim.lease_token).bind(claim.agent_id)
     .bind(replacement).bind(completed_at).fetch_optional(&mut **db).await.map_err(storage)?;
    let Some((id, requester, proof, text, request, attempt, result)) = linked else {
        return Ok(None);
    };
    let Ok(source) = serde_json::from_value::<Source>(proof) else {
        return Ok(None);
    };
    if !authorize::lock_any(db, requester, source.role_id, &["CHAT_SEND"])
            .await
            .map_err(storage)?
        || frozen_digest(claim.lease_token, request, &text).await?.as_ref() != Some(&source.text_digest)
    {
        return Ok(None);
    }
    if completed_at.is_some() {
        let Some((attempt, result)) = attempt.zip(result) else {
            return Ok(None);
        };
        if !confirmed_target(claim.lease_token, attempt, result, id).await? {
            return Ok(None);
        }
    }
    Ok(Some(id))
}

pub(in crate::app::conversation) async fn redirect_requested(
    db: &mut Tx<'_>,
    claim: &DeepClaim,
) -> Result<Option<Uuid>, InferenceError> {
    queued_replacement(db, claim, None, None).await
}

/// Called in the same room transaction that retires the old business lease.
pub(in crate::app::conversation) async fn acknowledge_redirect(
    db: &mut Tx<'_>,
    claim: &DeepClaim,
    replacement: Uuid,
    completed_at: DateTime<Utc>,
) -> Result<bool, InferenceError> {
    if queued_replacement(db, claim, Some(replacement), Some(completed_at)).await?
        != Some(replacement)
    {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE public.deep_submissions SET inference_admission=jsonb_set(
            inference_admission,'{rust_text_queue,redirect,acknowledged}','true'::jsonb)
         WHERE id=$1 AND state='queued'",
    )
    .bind(replacement)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    Ok(true)
}

pub(super) async fn confirmed_prompt(
    db: &mut Tx<'_>,
    session_id: Uuid,
    replacement: Uuid,
    source: &Source,
) -> Result<Option<String>, InferenceError> {
    if source.session_id != session_id || !source.acknowledged {
        return Ok(None);
    }
    let original = sqlx::query_as::<_, (String, Value, Uuid, Value)>(
        "SELECT input.text,i.request,terminal.id,terminal.result FROM public.deep_submissions previous
         JOIN public.deep_sessions s ON s.id=previous.session_id AND s.closed_at IS NULL
         JOIN public.messenger_rooms room ON room.id=s.room_id AND room.deleted_at IS NULL
              AND room.kind='direct' AND room.conversation_type='text'
         JOIN public.connections c ON c.id=room.connection_id AND c.active AND c.agent_id=s.agent_id
         JOIN public.services service ON service.id=c.service_id AND service.code='chat'
         JOIN public.deep_submissions replacement ON replacement.id=$5
              AND replacement.session_id=s.id AND replacement.redirects_submission_id=previous.id
         JOIN public.messenger_messages input ON input.id=previous.message_id AND input.messenger_room_id=s.room_id
              AND input.connection_id=c.id AND input.service_id=c.service_id
              AND input.requester_user_id=s.requester_user_id AND input.created_by=s.requester_user_id
              AND input.platform='internal' AND input.direction='inbound' AND input.status='admitted'
              AND input.deleted_at IS NULL AND input.reply_to IS NULL AND octet_length(input.text)<=100000
         JOIN public.messenger_users sender ON sender.id=input.sender_messenger_user_id AND sender.id=input.messenger_user_id
              AND sender.service_id=c.service_id AND sender.galaris_user_id=s.requester_user_id
              AND sender.external_id='user:' || s.requester_user_id::text AND sender.external_id=input.user_id
              AND sender.agent_id IS NULL AND NOT sender.is_ai AND sender.deleted_at IS NULL
         JOIN public.messenger_room_users member ON member.room_id=room.id AND member.user_id=sender.id
              AND member.role='owner'
         JOIN public.llm_inferences i ON i.id=$4 AND i.requester_user_id=s.requester_user_id
              AND i.status='interrupted'
              AND i.authority->>'source_kind'='conversation'
              AND i.authority->>'scheduled_worker'='native-claude-deep'
              AND i.request->>'purpose'='conversation.deep' AND i.request#>>'{origin,kind}'='deep'
              AND i.request#>>'{origin,session_id}'=s.id::text
              AND i.request#>>'{origin,submission_id}'=previous.id::text
              AND i.authority#>>'{origin_claim,lease_token}'=i.id::text
         JOIN public.llm_inference_attempts terminal ON terminal.inference_id=i.id
              AND terminal.number=i.generation AND terminal.status='interrupted'
              AND terminal.result IS NOT NULL
         WHERE s.id=$1 AND previous.id=$2 AND previous.message_id=$3
           AND previous.state='interrupted' AND NOT previous.stop_requested
           AND previous.lease_token IS NULL AND previous.response_message_id IS NULL
         FOR SHARE OF previous,input,sender,member",
    ).bind(session_id).bind(source.submission_id).bind(source.message_id).bind(source.lease_token)
     .bind(replacement).fetch_optional(&mut **db).await.map_err(storage)?;
    let Some((text, request, attempt, result)) = original else {
        return Ok(None);
    };
    if !confirmed_target(source.lease_token, attempt, result, replacement).await?
        || frozen_digest(source.lease_token, request, &text).await?.as_ref() != Some(&source.text_digest)
    {
        return Ok(None);
    }
    let visible = command_argument(&text, "@deep")
        .or_else(|| command_argument(&text, "@steer"))
        .unwrap_or(&text);
    Ok((!visible.trim().is_empty()).then(|| visible.to_owned()))
}

pub(in crate::app::conversation) async fn verify_redirect_source(
    db: &mut Tx<'_>,
    claim: &DeepClaim,
    requester: i32,
    proof: &Value,
) -> Result<(), InferenceError> {
    if claim.driver != DeepDriver::ClaudeEmbedded {
        return Err(InferenceError::Forbidden);
    }
    let source: Source =
        serde_json::from_value(proof.clone()).map_err(|_| InferenceError::Forbidden)?;
    if !authorize::lock_any(db, requester, source.role_id, &["CHAT_SEND"])
        .await
        .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    confirmed_prompt(db, claim.session_id, claim.submission_id, &source)
        .await?
        .map(|_| ())
        .ok_or(InferenceError::Forbidden)
}

fn text_digest(text: &str, prompt: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"galaris.deep-redirect-source/v1");
    digest.update((text.len() as u64).to_be_bytes());
    digest.update(text);
    digest.update(prompt);
    hex::encode(digest.finalize())
}
