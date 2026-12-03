//! Conversation-owned composition of the Contact journal and Memory recall.
//! The caller retains admission and lease ownership. This port cannot enqueue
//! a round, send a provider request, publish a result, or run Dream capture.

use galaris_database::{Acquire, Error, Row, query, query_scalar};
use galaris_llm::standalone_conversation::{Receipt, tool::tool_set as ledger};
use galaris_memory::standalone_conversation_context::{
    self as memory, ContactWitness, RecallWitness,
};
use galaris_messenger::{
    standalone_conversation_history::{self as journal, Prior},
    standalone_room_write::Target,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{OWNER, Tx, normal, text_receipt, tool_set};

const VERSION: &str = "standalone-chat-memory/v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Witness {
    version: String,
    round: String,
    anchor: String,
    contact: ContactWitness,
    previous: Option<Previous>,
    recall: Recall,
    journal_digest: [u8; 32],
    user_digest: [u8; 32],
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Previous {
    round: String,
    human: String,
    assistant: String,
    refusal: Option<Refusal>,
    physical_slots: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Refusal {
    choice: String,
    answer: String,
    prompt: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Recall {
    Disabled,
    Empty,
    Abstained(RecallWitness),
    Selected(RecallWitness),
}

pub(super) enum Outcome {
    Ready(Box<Materialized>),
    Unsupported,
    Busy,
}

/// Ephemeral authorized contents. Carry the witness at rest, never this
/// object or the rendered user bytes. The base system policy is public.
pub(super) struct Materialized {
    pub witness: Witness,
    pub system_instructions: &'static str,
    pub user_prompt: String,
    selected: Option<memory::RetrievedContact>,
    agent: i32,
    requester: i32,
}

impl Materialized {
    /// Only call immediately following a successful first physical-slot
    /// reservation, with the freshly recomputed and matched witness, before
    /// committing that same authorization transaction. Do not call on reopen.
    /// A false result makes that reservation unusable and must roll it back.
    pub(super) async fn record_first_call(
        &self,
        tx: &mut Tx<'_>,
        authorized_call_id: &str,
    ) -> Result<bool, Error> {
        let Some(selected) = &self.selected else {
            return Ok(true);
        };
        if authorized_call_id != self.witness.round
            && authorized_call_id != ledger::slot_ids(&self.witness.round)[0]
        {
            return Ok(false);
        }
        let scoped = query_scalar::<_, bool>(
            "SELECT true FROM public.llm_calls c
             JOIN public.conversation_rounds r ON r.id=c.conversation_round_id
             JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.lease_token=r.lease_token
               AND a.attempt_number=r.attempt_count AND a.finished_at IS NULL AND a.status='CLAIMED'
             WHERE c.id=$1::text::uuid AND c.conversation_round_id=$2::text::uuid AND c.agent_run_id=r.id
               AND c.agent_id=$3 AND c.requester_user_id=$4 AND r.requester_user_id=$4
               AND c.status='running' AND c.purpose='conversation.text' AND c.deleted_at IS NULL
               AND right(c.correlation_ref, 37)=':'||a.id::text
               AND r.status='RUNNING' AND r.lease_owner=$5 AND r.lease_expires_at>clock_timestamp()
             FOR SHARE OF c,r,a",
        )
        .bind(authorized_call_id).bind(&self.witness.round).bind(self.agent).bind(self.requester).bind(OWNER)
        .fetch_optional(&mut **tx).await?;
        if scoped != Some(true) {
            return Ok(false);
        }
        selected.record_context_usage(tx, authorized_call_id).await
    }
}

/// `current_message` is the canonical fully formatted turn, supplied by the
/// authorized Conversation composer. This function reads the actual recall
/// objective from the linked journal, not from that formatted string.
/// The caller still verifies other context providers and room transcript.
pub(super) async fn prepare(
    tx: &mut Tx<'_>,
    target: &Target,
    round: &str,
    anchor: &str,
    current_message: &str,
) -> Result<Outcome, Error> {
    if !target.active
        || current_message.is_empty()
        || current_message.len() > super::MAX_TRANSCRIPT_BYTES
    {
        return Ok(Outcome::Unsupported);
    }
    // A competing round/link writer is retryable, but must not poison the
    // caller transaction or leave locks from a rejected preparation.
    let mut work = tx.begin().await?;
    match prepare_locked(&mut work, target, round, anchor, current_message).await {
        Ok(ready @ Outcome::Ready(_)) => {
            work.commit().await?;
            Ok(ready)
        }
        Ok(other) => {
            work.rollback().await?;
            Ok(other)
        }
        Err(error)
            if error
                .as_database_error()
                .and_then(|db| db.code())
                .as_deref()
                == Some("55P03") =>
        {
            work.rollback().await?;
            Ok(Outcome::Busy)
        }
        Err(error) => {
            work.rollback().await?;
            Err(error)
        }
    }
}

async fn prepare_locked(
    tx: &mut Tx<'_>,
    target: &Target,
    round: &str,
    anchor: &str,
    current_message: &str,
) -> Result<Outcome, Error> {
    let contact = query_scalar::<_, String>(CURRENT_CONTACT)
        .bind(round)
        .bind(&target.room)
        .bind(target.requester)
        .bind(anchor)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(contact) = contact else {
        return Ok(Outcome::Unsupported);
    };
    let Some(window) = journal::prove(tx, target, anchor, &contact).await? else {
        return Ok(Outcome::Unsupported);
    };
    let mut digest = Sha256::new();
    digest.update(b"galaris:conversation-memory:journal/v1");
    digest_text(&mut digest, &window.anchor.text);
    let previous = match &window.prior {
        Prior::Opening => None,
        Prior::OneReply {
            human,
            assistant,
            source_round,
            topic_refusal,
        } => {
            if source_round == round {
                return Ok(Outcome::Unsupported);
            }
            let slots =
                match published(tx, target, source_round, &contact, human, assistant).await? {
                    Publication::Proven(slots) => slots,
                    Publication::Unsupported => return Ok(Outcome::Unsupported),
                    Publication::Busy => return Ok(Outcome::Busy),
                };
            digest_text(&mut digest, &human.text);
            digest_text(&mut digest, &assistant.text);
            let refusal = if let Some(refusal) = topic_refusal {
                digest_text(&mut digest, &refusal.answer.text);
                Some(Refusal {
                    choice: refusal.choice.clone(),
                    prompt: refusal.prompt.clone(),
                    answer: refusal.answer.id.clone(),
                })
            } else {
                None
            };
            Some(Previous {
                round: source_round.clone(),
                human: human.id.clone(),
                assistant: assistant.id.clone(),
                refusal,
                physical_slots: slots,
            })
        }
    };
    let scope = memory::DirectChat {
        agent: target.agent,
        requester: target.requester,
        contact: Some(&contact),
    };
    let memory::Outcome::Prepared(policy) = memory::prepare(tx, scope).await? else {
        return Ok(Outcome::Unsupported);
    };
    let instructions = policy.system_instructions();
    let Some(contact_witness) = policy.contact.filter(|value| value.id == window.contact) else {
        return Ok(Outcome::Unsupported);
    };
    let (recall, selected) = match policy.recall {
        memory::Recall::Disabled => (Recall::Disabled, None),
        memory::Recall::ProvenEmpty => (Recall::Empty, None),
        memory::Recall::PrivateRecallRequired => {
            let selected = match &window.prior {
                Prior::Opening => {
                    memory::first_contact_recall(tx, scope, &window.anchor.text).await?
                }
                Prior::OneReply {
                    human,
                    assistant,
                    topic_refusal,
                    ..
                } => {
                    let previous = memory::PreviousReply {
                        human: &human.text,
                        assistant: &assistant.text,
                    };
                    if let Some(refusal) = topic_refusal {
                        memory::after_topic_refusal_contact_recall(
                            tx,
                            scope,
                            &window.anchor.text,
                            previous,
                            &refusal.answer.text,
                        )
                        .await?
                    } else {
                        memory::after_reply_contact_recall(tx, scope, &window.anchor.text, previous)
                            .await?
                    }
                }
            };
            match selected {
                memory::ContactRecall::Abstained(witness) => (Recall::Abstained(witness), None),
                memory::ContactRecall::Selected(item) => {
                    (Recall::Selected(item.witness.clone()), Some(item))
                }
                memory::ContactRecall::Unsupported | memory::ContactRecall::ScopeLost => {
                    return Ok(Outcome::Unsupported);
                }
            }
        }
        memory::Recall::UnknownPolicy | memory::Recall::FederatedRecallUnproven => {
            return Ok(Outcome::Unsupported);
        }
    };
    let user_prompt = memory::render_memory_user_prompt(
        current_message,
        selected
            .as_ref()
            .map(|item| item.historical_context.as_str()),
    );
    let witness = Witness {
        version: VERSION.to_owned(),
        round: round.to_owned(),
        anchor: window.anchor.id,
        contact: contact_witness,
        previous,
        recall,
        journal_digest: digest.finalize().into(),
        user_digest: Sha256::digest(user_prompt.as_bytes()).into(),
    };
    Ok(Outcome::Ready(Box::new(Materialized {
        witness,
        system_instructions: instructions,
        user_prompt,
        selected,
        agent: target.agent,
        requester: target.requester,
    })))
}

fn digest_text(digest: &mut Sha256, text: &str) {
    digest.update((text.len() as u64).to_be_bytes());
    digest.update(text.as_bytes());
}

enum Publication {
    Proven(Vec<String>),
    Unsupported,
    Busy,
}

async fn published(
    tx: &mut Tx<'_>,
    target: &Target,
    round: &str,
    contact: &str,
    human: &journal::JournalMessage,
    assistant: &journal::JournalMessage,
) -> Result<Publication, Error> {
    let row = query(PUBLISHED_ROUND)
        .bind(round)
        .bind(&target.room)
        .bind(target.requester)
        .bind(contact)
        .bind(&human.id)
        .bind(&assistant.id)
        .bind(&assistant.text)
        .bind(target.agent)
        .bind(OWNER)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else {
        return Ok(Publication::Unsupported);
    };
    let Some(Some(binding)) = normal::persisted(tx, round, None).await? else {
        return Ok(Publication::Unsupported);
    };
    let attempt: i32 = row.try_get("attempt_number")?;
    let admission: Value = row.try_get("inference_admission")?;
    let tools: Value = row.try_get("tools")?;
    let Ok(tools) = serde_json::from_value::<Vec<String>>(tools) else {
        return Ok(Publication::Unsupported);
    };
    if binding.media.is_some()
        || binding.task.is_some()
        || binding.read.is_some()
        || admission["model_id"] != binding.model_id
        || admission["model_code"] != binding.model_code.as_str()
    {
        return Ok(Publication::Unsupported);
    }
    if binding.skills.is_some()
        && binding.closed_chat() == Some(super::wire::ClosedChat::OpenRouter)
        && binding.standby.is_none()
        && admission["request_limit"] == json!(ledger::REQUEST_LIMIT)
        && admission["tool_call_limit"] == json!(ledger::TOOL_CALL_LIMIT)
        && admission["tool_calls_used"] == json!(tools.len())
    {
        if tool_set::has_foreign_calls(tx, round, binding.decision.is_some()).await? {
            return Ok(Publication::Unsupported);
        }
        let Some(slots) = ledger::published_slots(
            tx,
            round,
            target.agent,
            target.requester,
            binding.model_id,
            attempt,
            &tools,
            &assistant.text,
        )
        .await?
        else {
            return Ok(Publication::Unsupported);
        };
        return Ok(Publication::Proven(slots));
    }
    if !tools.is_empty() || binding.local_read.is_some() || binding.skills.is_some() {
        return Ok(Publication::Unsupported);
    }
    match text_receipt(
        tx,
        round,
        target.agent,
        target.requester,
        Some(&binding),
        None,
    )
    .await?
    {
        Receipt::Complete {
            text, image: None, ..
        } if text == assistant.text => {
            // Text-provider standby can use a different physical UUID.
            // Its stable logical id and exact closed receipt already prove it.
            Ok(Publication::Proven(vec![round.to_owned()]))
        }
        Receipt::Running => Ok(Publication::Busy),
        _ => Ok(Publication::Unsupported),
    }
}

const CURRENT_CONTACT: &str = "
SELECT r.contact_memory_item_id::text
FROM public.conversation_rounds r JOIN public.conversation_round_messages l ON l.round_id=r.id
WHERE r.id=$1::text::uuid AND r.room_id=$2::text::uuid AND r.requester_user_id=$3
  AND r.driver_code='internal' AND NOT r.response_only AND r.voice_session_id IS NULL
  AND r.contact_memory_item_id IS NOT NULL AND NOT r.contact_authorization_pending
  AND r.status IN ('FROZEN','CLAIMED','RUNNING') AND r.delivery_state='PENDING'
  AND l.message_id=$4::text::uuid AND l.role='input' AND l.sequence=1 AND l.consumed_at IS NULL
  AND NOT EXISTS (SELECT FROM public.conversation_round_messages other
                  WHERE other.round_id=r.id AND other.message_id<>l.message_id)
FOR SHARE OF r,l NOWAIT";

const PUBLISHED_ROUND: &str = "
SELECT a.attempt_number, a.inference_admission, r.execution_result->'tools_used' AS tools
FROM public.conversation_rounds r
JOIN public.conversation_round_messages i ON i.round_id=r.id AND i.message_id=$5::text::uuid
JOIN public.conversation_round_messages o ON o.round_id=r.id AND o.message_id=$6::text::uuid
JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
WHERE r.id=$1::text::uuid AND r.room_id=$2::text::uuid AND r.requester_user_id=$3
  AND r.contact_memory_item_id=$4::text::uuid AND NOT r.contact_authorization_pending
  AND r.driver_code='internal' AND NOT r.response_only AND r.voice_session_id IS NULL
  AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED'
  AND r.finished_at IS NOT NULL AND r.lease_token IS NULL AND r.lease_owner IS NULL
  AND r.lease_expires_at IS NULL AND r.encrypted_checkpoint IS NULL
  AND a.worker_id=$9 AND a.status='SUCCESS' AND a.finished_at IS NOT NULL AND a.inference_admission IS NOT NULL
  AND i.role='input' AND i.sequence=1 AND i.response_sequence IS NULL AND i.consumed_at=r.finished_at
  AND o.role='output' AND o.sequence=1 AND o.response_sequence=1 AND o.consumed_at IS NULL
  AND NOT EXISTS (SELECT FROM public.conversation_round_messages other
                  WHERE other.round_id=r.id AND other.message_id NOT IN (i.message_id,o.message_id))
  AND r.execution_result->>'schema_version'='galaris.execution-result/v1'
  AND r.execution_result->'success'='true'::jsonb AND r.execution_result->>'result'=$7
  AND r.execution_result->'messages'=jsonb_build_array(jsonb_build_object('type','text','content',$7::text))
  AND r.execution_result#>>'{metadata,run_id}'=r.id::text
  AND r.execution_result#>>'{metadata,conversation_round_id}'=r.id::text
  AND r.execution_result#>>'{metadata,driver_code}'=r.driver_code
  AND r.execution_result#>'{metadata,agent_id}'=to_jsonb($8::integer)
FOR SHARE OF r,a,i,o NOWAIT";
