use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::app::harness::claude::{TextSession, ToolExchange};

use super::super::{deep_text_admission::canonical_history, deep_tools::validate_history_pair};

use super::{DeepClaim, Encryption, InferenceError, Postgres, Transaction, Uuid};

const FORMAT: &str = "galaris.claude-text-session/v1";
const MAX_SEALED_HISTORY: usize = 12 * 1024 * 1024;
const MAX_TURNS: usize = 50;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct History {
    format: String,
    session_id: Uuid,
    agent_id: i32,
    requester_id: i32,
    model_id: i32,
    model_code: String,
    witness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lease_token: Option<Uuid>,
    input: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tool_turns: Vec<Uuid>,
    pub tape: TextSession,
}

impl History {
    pub(crate) fn read(
        encryption: &Encryption,
        sealed: &str,
        session_id: Uuid,
        agent_id: i32,
        requester_id: i32,
    ) -> Result<Self, InferenceError> {
        if sealed.len() > MAX_SEALED_HISTORY {
            return Err(InferenceError::Forbidden);
        }
        let plaintext = encryption
            .decrypt(sealed)
            .map_err(|_| InferenceError::Forbidden)?;
        let saved: Self =
            serde_json::from_str(&plaintext).map_err(|_| InferenceError::Forbidden)?;
        if saved.format != FORMAT
            || saved.session_id != session_id
            || saved.agent_id != agent_id
            || saved.requester_id != requester_id
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(saved)
    }

    pub(crate) async fn valid(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
        model_id: i32,
        model_code: &str,
    ) -> Result<bool, InferenceError> {
        if self.input.is_some()
            || self.lease_token.is_some()
            || self.model_id != model_id
            || self.model_code != model_code
        {
            return Ok(false);
        }
        if witness(transaction, self.session_id).await?.as_deref() != Some(&self.witness) {
            return Ok(false);
        }
        self.validate_tools(transaction, encryption, None).await
    }

    async fn validate_tools(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
        active: Option<&DeepClaim>,
    ) -> Result<bool, InferenceError> {
        let Ok(tools) = self.tape.tools() else {
            return Ok(false);
        };
        if tools.len() != self.tool_turns.len() || tools.len() > MAX_TURNS {
            return Ok(false);
        }
        for (pair, &submission) in tools.iter().zip(&self.tool_turns) {
            let lease = active
                .filter(|claim| claim.submission_id == submission)
                .map(|claim| claim.lease_token);
            if !validate_history_pair(
                transaction,
                encryption,
                self.session_id,
                self.agent_id,
                submission,
                lease,
                pair,
            )
            .await?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn seal(&self, encryption: &Encryption) -> Result<String, InferenceError> {
        let json = serde_json::to_string(self).map_err(|_| InferenceError::Storage)?;
        Ok(encryption.encrypt(&json))
    }
}

pub(in crate::app::conversation) struct TextFork {
    pub source_session: Uuid,
    pub source_submission: Uuid,
    pub cutoff: i64,
    pub completed_copies: i64,
    pub branch_session: Uuid,
    pub branch_submission: Uuid,
    pub agent_id: i32,
    pub requester_id: i32,
}

/// A saved SDK transcript is optional. Only the exact selected completed turn
/// can seed the fork, and only when its whole witnessed prefix was copied.
pub(in crate::app::conversation) async fn seed_text_fork(
    transaction: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    fork: TextFork,
) -> Result<(), InferenceError> {
    let sealed: Option<String> = sqlx::query_scalar(
        "SELECT d.encrypted_native_history FROM public.deep_submissions d
         WHERE d.id=$1 AND d.session_id=$2 AND d.state='completed'
           AND octet_length(d.encrypted_native_history) <= $3",
    )
    .bind(fork.source_submission)
    .bind(fork.source_session)
    .bind(MAX_SEALED_HISTORY as i64)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some(sealed) = sealed else {
        return Ok(());
    };
    let Ok(mut saved) = History::read(
        encryption, &sealed, fork.source_session, fork.agent_id, fork.requester_id,
    ) else {
        return Ok(());
    };
    if saved.input.is_some() || saved.lease_token.is_some() || !saved.tool_turns.is_empty() {
        return Ok(());
    }
    let Some((source_witness, source_count)) =
        witness_at(transaction, fork.source_session, Some(fork.cutoff)).await?
    else {
        return Ok(());
    };
    if saved.witness != source_witness || source_count != fork.completed_copies {
        return Ok(());
    }
    let Ok(Some(tape)) = saved.tape.fork_text_only() else {
        return Ok(());
    };
    let Some((branch_witness, branch_count)) = witness_at(transaction, fork.branch_session, None).await?
    else {
        return Ok(());
    };
    if branch_count != source_count {
        return Ok(());
    }
    saved.session_id = fork.branch_session;
    saved.witness = branch_witness;
    saved.tape = tape;
    let sealed = saved.seal(encryption)?;
    sqlx::query("UPDATE public.deep_sessions SET native_history=$2 WHERE id=$1")
        .bind(fork.branch_session)
        .bind(&sealed)
        .execute(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
    sqlx::query("UPDATE public.deep_submissions SET encrypted_native_history=$2 WHERE id=$1 AND session_id=$3")
        .bind(fork.branch_submission)
        .bind(&sealed)
        .bind(fork.branch_session)
        .execute(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(())
}

pub(super) struct CaptureContext {
    pub previous: Option<TextSession>,
    promotion: Option<PromotionContext>,
}

struct PromotionContext {
    requester_id: i32,
    witness: String,
    input: String,
    previous_tools: Vec<ToolExchange>,
    tool_turns: Vec<Uuid>,
}

/// Read only the exchanges available to this SDK continuation. The caller
/// holds the live Deep admission locks and has validated the saved history.
pub(in super::super) async fn prior_list_reads(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: &Encryption,
) -> Result<Vec<ToolExchange>, InferenceError> {
    Ok(prepare(transaction, claim, encryption)
        .await?
        .and_then(|capture| capture.promotion)
        .map(|context| context.previous_tools)
        .unwrap_or_default())
}

pub(super) async fn prepare(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: &Encryption,
) -> Result<Option<CaptureContext>, InferenceError> {
    let (requester_id, target, history, redirected): (i32, serde_json::Value, Option<String>, bool) = sqlx::query_as(
        "SELECT s.requester_user_id, s.target, s.native_history, d.redirects_submission_id IS NOT NULL
         FROM public.deep_sessions s JOIN public.deep_submissions d ON d.session_id = s.id
         WHERE s.id = $1 AND d.id = $2 AND s.target#>'{metadata,rust_native_text}' = 'true'::jsonb",
    )
    .bind(claim.session_id)
    .bind(claim.submission_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    if canonical_history::source(&target, claim.agent_id)?.is_some() || redirected {
        // The gateway admits the canonical transcript and the original redirect
        // input independently. Reusing an opaque tape would bypass those checks.
        return Ok(Some(CaptureContext {
            previous: None,
            promotion: None,
        }));
    }
    let Some(witness) = witness(transaction, claim.session_id).await? else {
        return Ok(None);
    };
    let Some(input) = input_digest(transaction, claim).await? else {
        return Ok(None);
    };
    let previous = history
        .map(|sealed| {
            History::read(
                encryption,
                &sealed,
                claim.session_id,
                claim.agent_id,
                requester_id,
            )
        })
        .transpose()?;
    let (previous, previous_tools, tool_turns) = match previous {
        Some(history) => {
            let tools = history.tape.tools()?;
            (Some(history.tape), tools, history.tool_turns)
        }
        None => (None, Vec::new(), Vec::new()),
    };
    Ok(Some(CaptureContext {
        previous,
        promotion: Some(PromotionContext {
            requester_id,
            witness,
            input,
            previous_tools,
            tool_turns,
        }),
    }))
}

pub(super) async fn stage(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: &Encryption,
    context: CaptureContext,
    tape: TextSession,
) -> Result<(), InferenceError> {
    let Some(context) = context.promotion else {
        return Ok(());
    };
    let tools = tape.tools()?;
    if !tools.starts_with(&context.previous_tools) {
        return Ok(());
    }
    let mut tool_turns = context.tool_turns;
    tool_turns.resize(tools.len(), claim.submission_id);
    let saved = History {
        format: FORMAT.into(),
        session_id: claim.session_id,
        agent_id: claim.agent_id,
        requester_id: context.requester_id,
        model_id: claim.model_id,
        model_code: claim.model_code.clone(),
        witness: context.witness,
        lease_token: Some(claim.lease_token),
        input: Some(context.input),
        tool_turns,
        tape,
    };
    if !saved
        .validate_tools(transaction, encryption, Some(claim))
        .await?
    {
        return Ok(());
    }
    let sealed = saved.seal(encryption)?;
    sqlx::query(
        "UPDATE public.deep_submissions SET encrypted_native_history = $3
         WHERE id = $1 AND lease_token = $2 AND lease_until > clock_timestamp()
           AND state = 'running' AND NOT stop_requested",
    )
    .bind(claim.submission_id)
    .bind(claim.lease_token)
    .bind(sealed)
    .execute(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(())
}

/// Hold the existing history only while its canonical input and output still
/// belong to this session. A staged tape is never visible to another turn.
pub(super) async fn pending(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: &Encryption,
    requester_id: i32,
) -> Result<Option<History>, InferenceError> {
    let sealed: Option<String> = sqlx::query_scalar(
        "SELECT d.encrypted_native_history FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE d.id = $1 AND d.redirects_submission_id IS NULL
           AND NOT ((s.target->'metadata') ? 'canonical_history_source')",
    )
    .bind(claim.submission_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .flatten();
    let Some(sealed) = sealed else {
        return Ok(None);
    };
    let Ok(saved) = History::read(
        encryption,
        &sealed,
        claim.session_id,
        claim.agent_id,
        requester_id,
    ) else {
        return Ok(None);
    };
    if saved.lease_token != Some(claim.lease_token)
        || saved.model_id != claim.model_id
        || saved.model_code != claim.model_code
        || saved.input.is_none()
        || saved.input != input_digest(transaction, claim).await?
        || witness(transaction, claim.session_id).await?.as_deref() != Some(&saved.witness)
        || !saved
            .validate_tools(transaction, encryption, Some(claim))
            .await?
    {
        return Ok(None);
    }
    Ok(Some(saved))
}

pub(super) async fn finish(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: &Encryption,
    result: Option<History>,
    completed: bool,
) -> Result<(), InferenceError> {
    let sealed = match (result, completed) {
        (Some(mut saved), true) => {
            if let Some(current) = witness(transaction, claim.session_id).await? {
                saved.input = None;
                saved.lease_token = None;
                saved.witness = current;
                Some(saved.seal(encryption)?)
            } else {
                None
            }
        }
        _ => None,
    };
    if completed {
        sqlx::query("UPDATE public.deep_sessions SET native_history = $2 WHERE id = $1")
            .bind(claim.session_id)
            .bind(&sealed)
            .execute(&mut **transaction)
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    sqlx::query("UPDATE public.deep_submissions SET encrypted_native_history = $2 WHERE id = $1")
        .bind(claim.submission_id)
        .bind(sealed)
        .execute(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(())
}

async fn input_digest(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
) -> Result<Option<String>, InferenceError> {
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT m.id, m.text FROM public.deep_submissions d
         JOIN public.messenger_messages m ON m.id = d.message_id
         WHERE d.id = $1 AND d.session_id = $2 AND m.status = 'admitted' AND m.reply_to IS NULL
           AND m.deleted_at IS NULL AND octet_length(m.text) <= 100000
         FOR SHARE OF m",
    )
    .bind(claim.submission_id)
    .bind(claim.session_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    row.map(|row| digest(&row)).transpose()
}

async fn witness(
    transaction: &mut Transaction<'_, Postgres>,
    session_id: Uuid,
) -> Result<Option<String>, InferenceError> {
    Ok(witness_at(transaction, session_id, None).await?.map(|(hash, _)| hash))
}

async fn witness_at(
    transaction: &mut Transaction<'_, Postgres>,
    session_id: Uuid,
    cutoff: Option<i64>,
) -> Result<Option<(String, i64)>, InferenceError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.deep_submissions d
         LEFT JOIN public.messenger_messages reply ON reply.id=d.response_message_id
         WHERE d.session_id=$1 AND d.state='completed'
           AND ($2::bigint IS NULL OR reply.journal_position <= $2)",
    ).bind(session_id).bind(cutoff).fetch_one(&mut **transaction).await.map_err(|_| InferenceError::Storage)?;
    if count > MAX_TURNS as i64 {
        return Ok(None);
    }
    let pairs: Vec<(Uuid, String, Uuid, String)> = sqlx::query_as(
        "SELECT input.id, input.text, reply.id, reply.text
         FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id = d.session_id
         JOIN public.messenger_messages input ON input.id = d.message_id AND input.messenger_room_id = s.room_id
              AND input.requester_user_id = s.requester_user_id
              AND input.platform = 'internal' AND input.direction = 'inbound' AND input.status = 'admitted'
              AND input.deleted_at IS NULL AND input.reply_to IS NULL AND octet_length(input.text) <= 100000
         JOIN public.messenger_messages reply ON reply.id = d.response_message_id AND reply.messenger_room_id = s.room_id
              AND reply.connection_id = input.connection_id AND reply.platform = 'internal'
              AND reply.direction = 'outbound' AND reply.status = 'accepted' AND reply.deleted_at IS NULL
              AND reply.reply_to = input.remote_message_id AND octet_length(reply.text) <= 100000
         WHERE d.session_id = $1 AND d.state = 'completed'
           AND ($2::bigint IS NULL OR reply.journal_position <= $2)
         ORDER BY input.journal_position LIMIT $3 FOR SHARE OF input, reply",
    ).bind(session_id).bind(cutoff).bind(MAX_TURNS as i64).fetch_all(&mut **transaction)
     .await.map_err(|_| InferenceError::Storage)?;
    if pairs.len() as i64 != count {
        return Ok(None);
    }
    Ok(Some((digest(&pairs)?, count)))
}

fn digest(value: &impl Serialize) -> Result<String, InferenceError> {
    let bytes = serde_json::to_vec(value).map_err(|_| InferenceError::Storage)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}
