//! Resolve and re-fence the durable Conversation attempt under SQLx.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use galaris_llm::conversation_admission::{
    ConversationAuthorizer, ConversationCall, ConversationProof, ConversationSource,
};
use galaris_messenger::contact_access::{ContactCatalog, InboundVerdict};
use serde_json::{Value, json};

use crate::checkpoint_codec::CheckpointReader;

pub struct ConversationAuthorization;

const ROUND: &str = "
    SELECT r.room_id::text AS room, r.requester_user_id, r.driver_code,
           r.voice_session_id IS NOT NULL AS audio, r.lease_token::text AS lease,
           r.lease_expires_at::text AS expires,
           CASE WHEN $3 AND r.driver_code = 'claude_embedded'
                THEN reverse(split_part(reverse(r.encrypted_checkpoint), E'\n', 1)) END AS checkpoint,
           a.inference_admission - 'tool_call_limit' - 'tool_calls_used' AS binding,
           (a.status = 'CLAIMED' AND a.finished_at IS NULL AND r.status IN ('CLAIMED','RUNNING')
              AND r.lease_token = a.lease_token) AS active
    FROM public.conversation_rounds r JOIN public.conversation_round_attempts a ON a.round_id = r.id
    WHERE r.id = $1::text::uuid AND a.id = $2::text::uuid";

const DEEP: &str = "
    SELECT s.room_id::text AS room, s.requester_user_id, s.driver_code, s.target, s.workspace_bound,
           s.workspace_id::text AS workspace, d.lease_token::text AS lease, d.lease_until::text AS expires,
           CASE WHEN $4 THEN reverse(split_part(reverse(d.encrypted_checkpoint), E'\n', 1)) END AS checkpoint,
           d.inference_admission - 'tool_call_limit' - 'tool_calls_used' AS binding
    FROM public.deep_sessions s JOIN public.deep_submissions d ON d.session_id = s.id
    WHERE s.id = $1::text::uuid AND d.id = $2::text::uuid AND s.agent_id = $3
      AND s.closed_at IS NULL AND NOT d.stop_requested AND d.state = 'running'";

fn binding_matches(call: ConversationCall<'_>, stored: Option<Value>, claim: Option<&str>) -> bool {
    let Some(stored) = stored else { return false };
    let mut expected = json!({
        "model_id": call.model_id, "model_code": call.model_code, "reasoning_effort": call.reasoning_effort,
    });
    if stored.get("request_limit").is_some() {
        expected["request_limit"] = json!(call.request_limit);
    }
    if let Some(claim) = claim {
        expected["claim"] = json!(claim);
    }
    stored == expected
}

async fn live(tx: &mut Transaction<'_, Postgres>, expires: Option<&str>) -> Result<bool, Error> {
    query_scalar("SELECT coalesce($1::text::timestamptz > clock_timestamp(), false)")
        .bind(expires)
        .fetch_one(&mut **tx)
        .await
}

impl ConversationAuthorizer for ConversationAuthorization {
    type CheckpointReader = CheckpointReader;

    fn checkpoint_reader(key: &str) -> Option<CheckpointReader> {
        CheckpointReader::new(key)
    }

    fn waits_for_authorization(
        reader: &CheckpointReader,
        record: &str,
    ) -> Result<bool, &'static str> {
        reader.waits_for_authorization(record)
    }

    async fn native_access(
        tx: &mut Transaction<'_, Postgres>,
        call: ConversationCall<'_>,
        proof: &ConversationProof,
        catalog: &Value,
        checkpoints: Option<&CheckpointReader>,
    ) -> Result<Option<bool>, Error> {
        let ConversationSource::Round { id, .. } = call.source else {
            return Ok(None);
        };
        let Some(room) = proof.access["room_id"].as_str() else {
            return Ok(Some(false));
        };
        let catalog: ContactCatalog = serde_json::from_value(catalog.clone())
            .map_err(|_| Error::Protocol("invalid native Messenger contact catalogue".into()))?;
        Ok(
            match crate::contact_gate::authorize(
                tx,
                &catalog,
                id,
                room,
                Some(call.agent_id),
                checkpoints,
            )
            .await?
            {
                InboundVerdict::Allowed => Some(true),
                InboundVerdict::Denied => Some(false),
                InboundVerdict::Delegate => None,
            },
        )
    }

    async fn inspect(
        tx: &mut Transaction<'_, Postgres>,
        call: ConversationCall<'_>,
        lock: bool,
    ) -> Result<Result<ConversationProof, &'static str>, Error> {
        match call.source {
            ConversationSource::Round {
                id,
                audio,
                driver_code,
            } => {
                let sql = format!("{ROUND}{}", if lock { " FOR SHARE OF r, a" } else { "" });
                let row = query(&sql)
                    .bind(id)
                    .bind(call.attempt_id)
                    .bind(call.model_loop)
                    .fetch_optional(&mut **tx)
                    .await?;
                let Some(row) = row else {
                    return Ok(Err("round_missing"));
                };
                if call.run != id || row.try_get::<bool, _>("audio")? != audio {
                    return Ok(Err("round_mode"));
                }
                if row.try_get::<&str, _>("driver_code")? != driver_code
                    || !binding_matches(call, row.try_get("binding")?, None)
                {
                    return Ok(Err("round_model"));
                }
                let lease: Option<String> = row.try_get("lease")?;
                let Some(lease) = lease else {
                    return Ok(Err("round_inactive"));
                };
                if !row
                    .try_get::<Option<bool>, _>("active")?
                    .unwrap_or_default()
                    || !live(tx, row.try_get("expires")?).await?
                {
                    return Ok(Err("round_inactive"));
                }
                Ok(Ok(ConversationProof {
                    requester: row.try_get("requester_user_id")?,
                    lease,
                    access: json!({"kind": "round", "room_id": row.try_get::<&str, _>("room")?}),
                    checkpoint: row.try_get("checkpoint")?,
                }))
            }
            ConversationSource::Deep {
                session,
                submission,
            } => {
                let sql = if lock {
                    format!("{DEEP} FOR SHARE OF s, d")
                } else {
                    DEEP.to_owned()
                };
                let row = query(&sql)
                    .bind(session)
                    .bind(submission)
                    .bind(call.agent_id)
                    .bind(call.model_loop)
                    .fetch_optional(&mut **tx)
                    .await?;
                let Some(row) = row else {
                    return Ok(Err("deep_inactive"));
                };
                if !live(tx, row.try_get("expires")?).await? {
                    return Ok(Err("deep_inactive"));
                }
                let lease: Option<String> = row.try_get("lease")?;
                let Some(lease) = lease else {
                    return Ok(Err("deep_model"));
                };
                if call.run != submission
                    || lease != call.attempt_id
                    || !binding_matches(call, row.try_get("binding")?, Some(call.attempt_id))
                {
                    return Ok(Err("deep_model"));
                }
                let requester = row.try_get::<i32, _>("requester_user_id")?;
                Ok(Ok(ConversationProof {
                    requester: Some(requester),
                    lease,
                    access: json!({"kind": "deep", "room_id": row.try_get::<&str, _>("room")?,
                        "requester_user_id": requester, "driver_code": row.try_get::<&str, _>("driver_code")?,
                        "target": row.try_get::<Value, _>("target")?,
                        "workspace_id": row.try_get::<Option<&str>, _>("workspace")?,
                        "workspace_bound": row.try_get::<bool, _>("workspace_bound")?}),
                    checkpoint: row.try_get("checkpoint")?,
                }))
            }
        }
    }
}
