use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::super::deep_checkout::{self, CheckoutBinding};
use super::{Tx, Uuid, command_argument, context};
use crate::app::inference::contracts::{InferenceError, PromptMessage, PromptRole};

pub(in crate::app::conversation) const DIGEST_FIELD: &str = "canonical_history_digest";
pub(in crate::app::conversation) const SOURCE_FIELD: &str = "canonical_history_source";
const FORMAT: &str = "galaris.deep-canonical-history/v2";
const LEGACY_FORMAT: &str = "galaris.deep-canonical-history/v1";

pub(in crate::app::conversation) fn successor_target(agent: i32, source: Uuid) -> Value {
    with_source(super::native_target(agent, "claude_embedded"), source)
}

pub(in crate::app::conversation) fn with_source(mut target: Value, source: Uuid) -> Value {
    target["metadata"][SOURCE_FIELD] = serde_json::json!(source);
    target
}

pub(in crate::app::conversation) fn source(
    target: &Value,
    agent: i32,
) -> Result<Option<Uuid>, InferenceError> {
    let Some(value) = target["metadata"].get(SOURCE_FIELD) else {
        return Ok(None);
    };
    let id = value
        .as_str()
        .and_then(|value| value.parse::<Uuid>().ok())
        .ok_or(InferenceError::Forbidden)?;
    let expected = match target["metadata"].get(deep_checkout::FIELD) {
        Some(value) => {
            let binding: CheckoutBinding =
                serde_json::from_value(value.clone()).map_err(|_| InferenceError::Forbidden)?;
            with_source(binding.target(agent), id)
        }
        None => successor_target(agent, id),
    };
    if *target != expected {
        return Err(InferenceError::Forbidden);
    }
    Ok(Some(id))
}

pub(in crate::app::conversation) fn valid_digest(value: &Value) -> bool {
    value.as_str().is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

#[derive(Serialize)]
pub(in crate::app::conversation) struct Scope {
    pub room: Uuid,
    pub agent: i32,
    pub requester: i32,
    pub archive: Option<Uuid>,
    pub successor: Uuid,
    pub input: Uuid,
    // Keep existing workspace-free receipts byte-for-byte compatible.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<Uuid>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Pair {
    session_id: Uuid,
    submission_id: Uuid,
    input_id: Uuid,
    reply_id: Uuid,
    human_id: Uuid,
    agent_id: Uuid,
    service_id: i32,
    connection_id: i32,
    position: i64,
    #[serde(skip)]
    redirected: bool,
    input: String,
    reply: String,
}

pub(in crate::app::conversation) struct Snapshot {
    pub digest: String,
    pub messages: Vec<PromptMessage>,
}

/// Read only the identity and shape of the finished Python source.
pub(super) async fn source_target(
    db: &mut Tx<'_>,
    source: Uuid,
    room: Uuid,
    agent: i32,
    requester: i32,
    archived: bool,
    workspace: Option<Uuid>,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT s.target FROM public.deep_sessions s
         WHERE s.id = $1 AND s.room_id = $2 AND s.agent_id = $3 AND s.requester_user_id = $4
           AND (s.closed_at IS NOT NULL) = $5 AND s.driver_code = 'claude_embedded'
           AND s.native_session IS NULL
           AND s.workspace_bound=($6::uuid IS NOT NULL) AND s.workspace_id IS NOT DISTINCT FROM $6
           AND NOT s.fork_pending AND s.fork_native_source IS NULL
           AND s.inference_credential IS NULL AND s.control_credential IS NULL
           AND ($5 OR $6::uuid IS NOT NULL OR (s.native_history IS NOT NULL AND EXISTS (
               SELECT 1 FROM public.deep_submissions d WHERE d.session_id = s.id AND d.state = 'completed'
           )))
           AND NOT EXISTS (
               SELECT 1 FROM public.deep_submissions d WHERE d.session_id = s.id AND
                 (d.state NOT IN ('completed','failed','interrupted','cancelled','steered')
                    OR d.lease_token IS NOT NULL OR d.lease_until IS NOT NULL)
           )
         FOR SHARE OF s",
    )
    .bind(source)
    .bind(room)
    .bind(agent)
    .bind(requester)
    .bind(archived)
    .bind(workspace)
    .fetch_optional(&mut **db)
    .await
}

/// Freeze or re-read the exact same visible prefix of the canonical Chat journal.
pub(in crate::app::conversation) async fn snapshot(
    db: &mut Tx<'_>,
    scope: &Scope,
    limit: Option<i64>,
    previous: Option<&str>,
) -> Result<Snapshot, InferenceError> {
    if let Some(archive) = scope.archive {
        let archived = source_target(
            db,
            archive,
            scope.room,
            scope.agent,
            scope.requester,
            true,
            scope.workspace,
        )
        .await
        .map_err(|_| InferenceError::Storage)?;
        let native = super::native_target(scope.agent, "claude_embedded");
        if archive == scope.successor
            || !archived.is_some_and(|target| super::legacy_embedded_target(&target, &native))
        {
            return Err(InferenceError::Forbidden);
        }
    }

    let mut pairs = sqlx::query_as::<_, Pair>(
        "SELECT s.id AS session_id, d.id AS submission_id, input.id AS input_id, reply.id AS reply_id,
                human.id AS human_id, agent.id AS agent_id, c.id AS connection_id, c.service_id,
                input.journal_position AS position, d.redirects_submission_id IS NOT NULL AS redirected,
                input.text AS input, reply.text AS reply
         FROM public.messenger_rooms r
         JOIN public.connections c ON c.id = r.connection_id AND c.active AND c.agent_id = $2
         JOIN public.services service ON service.id = c.service_id AND service.code = 'chat'
         JOIN public.deep_sessions s ON s.room_id = r.id AND s.agent_id = c.agent_id AND s.requester_user_id = $3
               AND s.workspace_bound=($7::uuid IS NOT NULL) AND s.workspace_id IS NOT DISTINCT FROM $7
         JOIN public.deep_submissions d ON d.session_id = s.id AND d.state = 'completed'
               AND d.lease_token IS NULL AND d.lease_until IS NULL
         JOIN public.messenger_messages current_input ON current_input.id = $6
               AND current_input.messenger_room_id = r.id AND current_input.connection_id = c.id
               AND current_input.service_id = c.service_id AND current_input.requester_user_id = $3
         JOIN public.messenger_messages input ON input.id = d.message_id AND input.messenger_room_id = r.id
               AND input.connection_id = c.id AND input.service_id = c.service_id
               AND input.requester_user_id = $3 AND input.platform = 'internal' AND input.direction = 'inbound'
               AND input.status = 'admitted' AND input.deleted_at IS NULL
               AND ($4::uuid IS NULL OR input.journal_position < current_input.journal_position)
         JOIN public.messenger_users human ON human.service_id = c.service_id AND human.external_id = input.user_id
               AND human.galaris_user_id = $3 AND NOT human.is_ai AND human.agent_id IS NULL AND human.deleted_at IS NULL
               AND (input.messenger_user_id IS NULL OR input.messenger_user_id = human.id)
               AND (input.sender_messenger_user_id IS NULL OR input.sender_messenger_user_id = human.id)
         JOIN public.messenger_room_users human_member ON human_member.room_id = r.id AND human_member.user_id = human.id
         JOIN public.messenger_messages reply ON reply.id = d.response_message_id AND reply.messenger_room_id = r.id
               AND reply.connection_id = c.id AND reply.service_id = c.service_id
               AND reply.platform = 'internal' AND reply.direction = 'outbound'
               AND reply.status IN ('accepted','sent') AND reply.deleted_at IS NULL
               AND reply.reply_to = input.remote_message_id AND reply.journal_position > input.journal_position
               AND reply.user_id = human.external_id AND reply.messenger_user_id = human.id
               AND reply.metadata->>'deep_session' = s.id::text AND reply.metadata->>'deep_submission' = d.id::text
         JOIN public.messenger_users agent ON agent.id = reply.sender_messenger_user_id AND agent.service_id = c.service_id
               AND agent.agent_id = c.agent_id AND agent.is_ai AND agent.deleted_at IS NULL
         JOIN public.messenger_room_users agent_member ON agent_member.room_id = r.id AND agent_member.user_id = agent.id
         WHERE r.id = $1 AND r.deleted_at IS NULL AND r.kind = 'direct' AND r.conversation_type = 'text'
           AND s.id IN ($4, $5)
         ORDER BY CASE WHEN $4::uuid IS NULL THEN reply.journal_position ELSE input.journal_position END DESC
         LIMIT $8 FOR SHARE OF d, input, reply, human, agent, human_member, agent_member",
    )
    .bind(scope.room)
    .bind(scope.agent)
    .bind(scope.requester)
    .bind(scope.archive)
    .bind(scope.successor)
    .bind(scope.input)
    .bind(scope.workspace)
    .bind(limit)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    pairs.reverse();
    let mut legacy = previous.filter(|_| limit.is_none()).map(|_| {
        pairs
            .iter()
            .rev()
            .take(50)
            .map(|p| {
                (
                    p.input.chars().take(100_000).collect::<String>(),
                    p.reply.chars().take(3000).collect::<String>(),
                )
            })
            .collect::<Vec<_>>()
    });
    let directive = |pair: &Pair| {
        if scope.archive.is_none() && pair.redirected {
            "@steer"
        } else {
            "@deep"
        }
    };
    for pair in &mut pairs {
        if let Some(input) = command_argument(&pair.input, directive(pair)) {
            pair.input = input.to_owned();
        }
    }
    let mut digest = hex::encode(hash(&(FORMAT, scope, &pairs))?);
    if previous.is_some_and(|proof| proof != digest)
        && let Some(legacy) = legacy.take()
    {
        pairs.drain(..pairs.len() - legacy.len());
        for (pair, (input, reply)) in pairs.iter_mut().zip(legacy.into_iter().rev()) {
            pair.input = command_argument(&input, directive(pair))
                .unwrap_or(&input)
                .chars()
                .take(3000)
                .collect();
            pair.reply = reply;
        }
        digest = hex::encode(hash(&(LEGACY_FORMAT, scope, &pairs))?);
        if previous != Some(digest.as_str()) {
            return Err(InferenceError::Forbidden);
        }
    }
    // Reproduce the original plain transcript for existing v1/v2 admissions.
    // New admissions bind both the journal and the exact displayed attribution.
    let plain = previous == Some(digest.as_str());
    let mut entries = Vec::with_capacity(pairs.len().saturating_mul(2));
    for pair in pairs {
        entries.push((pair.input_id, PromptMessage {
            role: PromptRole::User,
            content: pair.input,
        }));
        entries.push((pair.reply_id, PromptMessage {
            role: PromptRole::Assistant,
            content: pair.reply,
        }));
    }
    let messages = if plain {
        entries.into_iter().map(|(_, message)| message).collect()
    } else {
        let messages = context::attributed(
            db, scope.room, entries, None, context::Audience::Internal,
            crate::app::inference::facade::strip_history_headers,
        ).await.map_err(|_| InferenceError::Storage)?;
        digest = hex::encode(hash(&("galaris.deep-canonical-history/v3", &digest, &messages))?);
        messages
    };
    Ok(Snapshot { digest, messages })
}

pub(in crate::app::conversation) fn prompt_digest(
    messages: &[PromptMessage],
) -> Result<[u8; 32], InferenceError> {
    hash(&(FORMAT, messages))
}

fn hash(value: &impl Serialize) -> Result<[u8; 32], InferenceError> {
    let bytes = serde_json::to_vec(value).map_err(|_| InferenceError::Storage)?;
    Ok(Sha256::digest(bytes).into())
}
