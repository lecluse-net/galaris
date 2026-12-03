//! One advisory Decision phase for a closed, ordinary human text round.

use std::collections::BTreeSet;

use galaris_agent::{conversation_dispatch as policy, dispatch};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, Row, Settings, query, query_scalar};
use galaris_llm::standalone_decision::fallback;
use galaris_llm::{
    conversation_admission::{
        ConversationAuthorizer, ConversationCall, ConversationProof, ConversationSource,
    },
    standalone_decision as wire,
};
use galaris_params::ParameterEncryption;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Claim, Context, OWNER, Tx, normal};
use crate::{ConversationAuthorization, checkpoint_codec::CheckpointReader};

const PHASE: &str = "conversation-human-decision/v1";
const HISTORY_LIMIT: usize = 10;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub role_id: Option<i32>,
    pub decision: wire::Binding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<fallback::Binding>,
}

impl Binding {
    pub(super) fn new(
        role_id: Option<i32>,
        decision: &wire::Binding,
        fallback: Option<&fallback::Binding>,
    ) -> Option<Self> {
        (decision.allow_text_fallback == fallback.is_some()
            && decision.profile_id > 0
            && decision.model_id > 0
            && !decision.model_code.is_empty()
            && fallback.is_none_or(|model| {
                model.profile_id == decision.profile_id
                    && model.model_id > 0
                    && model.model_id != decision.model_id
                    && !model.model_code.is_empty()
            })
            && role_id.is_none_or(|id| id > 0))
        .then(|| Self {
            role_id,
            decision: decision.clone(),
            fallback: fallback.cloned(),
        })
    }

    pub(super) fn valid(&self) -> bool {
        Self::new(self.role_id, &self.decision, self.fallback.as_ref()).is_some()
    }
}

/// Reuse the canonical chronology and exclude every input of this round by
/// identity, even when older output separates two inputs in that chronology.
pub(super) fn short_history(
    history: &[galaris_database::PgRow],
    inputs: &[galaris_database::PgRow],
) -> Result<String, Error> {
    let input_ids = inputs
        .iter()
        .map(|row| row.try_get::<&str, _>("id"))
        .collect::<Result<BTreeSet<_>, _>>()?;
    // The owner reads newest first. Collect the last ten *past* messages and
    // restore their visible order after excluding every current input.
    let mut previous = Vec::new();
    for row in history {
        if input_ids.contains(row.try_get::<&str, _>("id")?) {
            continue;
        }
        let text = row
            .try_get::<Option<&str>, _>("text")?
            .unwrap_or_default()
            .trim();
        if text.is_empty() {
            continue;
        }
        let role = if row.try_get::<&str, _>("direction")? == "inbound" {
            "User"
        } else {
            "Assistant"
        };
        previous.push(format!("{role}: {text}"));
        if previous.len() == HISTORY_LIMIT {
            break;
        }
    }
    previous.reverse();
    Ok(previous.join("\n"))
}

pub(super) struct Plan {
    policy: policy::Plan,
    phase: [u8; 32],
    primary: Option<Accounting>,
}

struct Accounting {
    cost: f64,
    usage: Value,
}

impl Plan {
    fn unavailable(self) -> Advice {
        let accounting = self.primary.unwrap_or(Accounting {
            cost: 0.0,
            usage: Value::Null,
        });
        Advice::new(self.policy.unavailable(accounting.cost), accounting.usage)
    }
}

pub(super) struct Advice {
    analysis: policy::Analysis,
    usage: Value,
}

impl Advice {
    fn new(analysis: policy::Analysis, usage: Value) -> Self {
        Self { analysis, usage }
    }

    /// Append the validated advice, never the provider question/answer/score
    /// envelope, to the existing execution policy without giving it tools.
    pub(super) fn apply(&self, context: &mut Context) -> bool {
        let Some(system) = context.history.get_mut(0) else {
            return false;
        };
        if system["role"] != "system" || system["content"] != context.instructions.as_str() {
            return false;
        }
        context.instructions.push_str("\n\n");
        context
            .instructions
            .push_str(&self.analysis.executor_context());
        system["content"] = json!(context.instructions);
        true
    }

    pub(super) fn trace(&self, language: &str) -> Value {
        dispatch::human_conversation_trace(language, json!(self.analysis), 0.0)
    }

    pub(super) fn cost(&self) -> f64 {
        self.analysis.cost
    }

    pub(super) fn merge_usage(&self, total: &mut Value) {
        merge_usage(total, &self.usage, self.cost());
    }
}

fn merge_usage(total: &mut Value, stage: &Value, cost: f64) {
    let Some(usage) = stage.as_object() else {
        return;
    };
    if total.is_null() {
        *total = stage.clone();
        return;
    }
    for field in [
        "requests",
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
        "reasoning_tokens",
    ] {
        if let Some(used) = usage.get(field).and_then(Value::as_u64) {
            total[field] = json!(total[field].as_u64().unwrap_or(0).saturating_add(used));
        }
    }
    total["cost"] = json!(total["cost"].as_f64().unwrap_or(0.0) + cost);
    for quality in ["token_quality", "cost_quality"] {
        if let Some(reported) = usage.get(quality).and_then(Value::as_str)
            && total[quality] != reported
        {
            total[quality] = if usage.get(quality).is_some_and(|value| value == "unknown")
                || total[quality] == "unknown"
            {
                json!("unknown")
            } else {
                json!("estimated")
            };
        }
    }
}

pub(super) enum Inspection {
    Advice(Advice),
    Missing(Plan),
    Running,
    Unusable,
}

/// The legacy continuity catalogue is agent-wide, not just this room's
/// linked work. Until its owner projections are native, qualify absence
/// against a conservative superset of their unfinished Tasks and Processes.
pub(super) async fn active_work_is_empty(tx: &mut Tx<'_>, agent: i32) -> Result<bool, Error> {
    query_scalar(
        "SELECT NOT EXISTS(
            SELECT FROM public.tasks WHERE agent_id=$1 AND deleted_at IS NULL
             AND status IN ('CREATE','DISPATCH','PLAN','EXEC') AND NOT cancel_requested
        ) AND NOT EXISTS(
            SELECT FROM public.process_runs WHERE deleted_at IS NULL
             AND status IN ('queued','running','waiting','unknown')
             AND (launcher_agent_id=$1 OR (engine_code='galaris'
                AND launch_snapshot->'participant_agents' @> jsonb_build_array($1::int)))
        )",
    )
    .bind(agent)
    .fetch_one(&mut **tx)
    .await
}

pub(super) async fn inspect(
    tx: &mut Tx<'_>,
    round: &str,
    context: &Context,
    binding: &Binding,
) -> Result<Inspection, Error> {
    // prove_text_profile already proved the mounted catalogue empty. The
    // Process owner doesn't disclose its assignment catalogue without the
    // discovery + launch functions. This axis is incomplete, not empty.
    let phase = policy::prepare(
        &context.prompt,
        &context.dispatch_history,
        policy::Catalogues {
            work_complete: true,
            work: &[],
            pending_interactions: &[],
            explicit: None,
            processes: None,
        },
    );
    let mut phase = match phase {
        policy::Preparation::Infer(policy) => {
            let phase = Sha256::digest(
                json!([
                    PHASE,
                    round,
                    context.anchor_id,
                    context.target.room,
                    context.target.agent,
                    context.target.requester,
                ])
                .to_string(),
            )
            .into();
            Plan {
                policy,
                phase,
                primary: None,
            }
        }
        policy::Preparation::Ready(analysis) => {
            let existing = query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM public.llm_calls WHERE id IN ($1::text::uuid,$2::text::uuid))",
            )
            .bind(wire::slot_id(round))
            .bind(fallback::slot_id(round))
            .fetch_one(&mut **tx)
            .await?;
            return Ok(if existing {
                Inspection::Unusable
            } else {
                Inspection::Advice(Advice::new(analysis, Value::Null))
            });
        }
    };
    let receipt = wire::receipt(
        tx,
        round,
        context.target.agent,
        context.target.requester,
        &binding.decision,
        &phase.phase,
        phase.policy.request(),
    )
    .await?;
    let may_use_fallback = binding.fallback.is_some()
        && matches!(
            &receipt,
            wire::Receipt::Failed {
                failure: wire::Failure::ProviderRejected | wire::Failure::InvalidResponse,
                ..
            }
        );
    if !may_use_fallback
        && query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.llm_calls WHERE id=$1::text::uuid)",
        )
        .bind(fallback::slot_id(round))
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(Inspection::Unusable);
    }
    Ok(match receipt {
        wire::Receipt::Absent => Inspection::Missing(phase),
        wire::Receipt::Running => Inspection::Running,
        wire::Receipt::Unusable => Inspection::Unusable,
        wire::Receipt::Complete {
            decision,
            cost,
            usage,
        } => Inspection::Advice(Advice::new(phase.policy.resolve(&decision, cost), usage)),
        wire::Receipt::Failed {
            cost, mut usage, ..
        } if may_use_fallback => {
            let Some(expected) = &binding.fallback else {
                return Ok(Inspection::Unusable);
            };
            let receipt = fallback::receipt(
                tx,
                round,
                context.target.agent,
                context.target.requester,
                expected,
                &binding.decision,
                &phase.phase,
                phase.policy.request(),
            )
            .await?;
            match receipt {
                fallback::Receipt::Absent => {
                    phase.primary = Some(Accounting { cost, usage });
                    Inspection::Missing(phase)
                }
                fallback::Receipt::Running => Inspection::Running,
                fallback::Receipt::Unusable => Inspection::Unusable,
                fallback::Receipt::Complete {
                    decision,
                    cost: additional,
                    usage: more,
                } => {
                    merge_usage(&mut usage, &more, additional);
                    Inspection::Advice(Advice::new(
                        phase.policy.resolve_fallback(
                            &decision.decision,
                            cost + additional,
                            &decision.fallback_reason,
                        ),
                        usage,
                    ))
                }
                fallback::Receipt::Failed {
                    cost: additional,
                    usage: more,
                    ..
                } => {
                    merge_usage(&mut usage, &more, additional);
                    Inspection::Advice(Advice::new(
                        phase.policy.unavailable(cost + additional),
                        usage,
                    ))
                }
            }
        }
        wire::Receipt::Failed { cost, usage, .. } => {
            Inspection::Advice(Advice::new(phase.policy.unavailable(cost), usage))
        }
    })
}

/// A durable text receipt proves the exact advice the executor received. A
/// decision declined before physical admission may have no receipt of its
/// own, but cannot overwrite a different notice already given to that model.
pub(super) async fn for_delivery(
    tx: &mut Tx<'_>,
    round: &str,
    context: &Context,
    binding: &Binding,
    instructions: &str,
) -> Result<Option<Advice>, Error> {
    let Some(advice) = replay_advice(tx, round, context, binding).await? else { return Ok(None); };
    let suffix = format!("\n\n{}", advice.analysis.executor_context());
    Ok(instructions.ends_with(&suffix).then_some(advice))
}

/// A durable consumer must compare the reconstructed result with its sealed
/// prompt or digest before use. This entry point never starts a Decision call.
pub(super) async fn replay_advice(
    tx: &mut Tx<'_>, round: &str, context: &Context, binding: &Binding,
) -> Result<Option<Advice>, Error> {
    Ok(match inspect(tx, round, context, binding).await? {
        Inspection::Advice(advice) => Some(advice),
        Inspection::Missing(plan) => Some(plan.unavailable()),
        Inspection::Unusable | Inspection::Running => None,
    })
}

/// Only these stable slots are allowed in addition to the preexisting text
/// protocol. Reuse still requires the scoped and request-bound receipt read.
pub(super) async fn has_calls_except_dispatch(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT FROM public.llm_calls
         WHERE (conversation_round_id=$1::text::uuid OR id=$1::text::uuid)
           AND id NOT IN ($2::text::uuid,$3::text::uuid))",
    )
    .bind(round)
    .bind(wire::slot_id(round))
    .bind(fallback::slot_id(round))
    .fetch_one(&mut **tx)
    .await
}

pub(super) enum Reservation {
    Submit(Submission),
    Busy(Advice),
    Unavailable(Advice),
    ScopeChanged,
}

pub(super) enum Submission {
    Primary(wire::Submission),
    Fallback(fallback::Submission),
}

pub(super) enum Completed {
    Primary(wire::Completed),
    Fallback(fallback::Completed),
}

impl Submission {
    pub(super) async fn send(self) -> Completed {
        match self {
            Self::Primary(submission) => Completed::Primary(submission.send().await),
            Self::Fallback(submission) => Completed::Fallback(submission.send().await),
        }
    }
}

pub(super) async fn record(
    tx: &mut Tx<'_>,
    settings: &Settings,
    round: &str,
    completed: Completed,
) -> Result<(), String> {
    match completed {
        Completed::Primary(completed) => wire::record(tx, settings, round, completed).await,
        Completed::Fallback(completed) => fallback::record(tx, settings, round, completed).await,
    }
}

pub(super) async fn reconcile_abandoned(
    tx: &mut Tx<'_>,
    settings: &Settings,
    round: &str,
    agent: i32,
    requester: i32,
    binding: &Binding,
) -> Result<(), String> {
    wire::reconcile_abandoned(tx, settings, round, agent, requester, &binding.decision).await?;
    if let Some(expected) = &binding.fallback {
        fallback::reconcile_abandoned(tx, settings, round, agent, requester, expected).await?;
    }
    Ok(())
}

pub(super) async fn reserve(
    tx: &mut Tx<'_>,
    claim: &Claim,
    binding: &Binding,
    plan: Plan,
    encryption: &ParameterEncryption,
) -> Result<Reservation, Error> {
    let attempt = query_scalar::<_, String>(
        "SELECT a.id::text FROM public.conversation_round_attempts a
         JOIN public.conversation_rounds r ON r.id=a.round_id AND r.attempt_count=a.attempt_number
         WHERE r.id=$1::text::uuid AND r.lease_owner=$2 AND r.lease_token=$3::text::uuid
           AND a.lease_token=r.lease_token AND r.lease_expires_at>clock_timestamp()
           AND a.inference_admission IS NULL AND r.status='CLAIMED' AND r.control_action IS NULL
         FOR SHARE OF r,a",
    )
    .bind(&claim.id)
    .bind(OWNER)
    .bind(&claim.lease)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(attempt) = attempt else {
        return Ok(Reservation::ScopeChanged);
    };
    let slot = wire::Slot {
        round: &claim.id,
        attempt: &attempt,
        agent: claim.agent,
        requester: claim.requester,
        phase: &plan.phase,
    };
    let submission = if plan.primary.is_some() {
        let Some(expected) = &binding.fallback else {
            return Ok(Reservation::ScopeChanged);
        };
        let Some(model) = fallback::model(tx, expected.profile_id, true)
            .await?
            .filter(|model| model.binding() == expected)
        else {
            return Ok(Reservation::ScopeChanged);
        };
        let Ok(key) = encryption.decrypt_credential(&model.encrypted_key) else {
            return Ok(Reservation::Unavailable(plan.unavailable()));
        };
        fallback::reserve::<Authority<true>>(
            tx,
            slot,
            model,
            &key,
            &binding.decision,
            plan.policy.request(),
        )
        .await?
        .map(Submission::Fallback)
    } else {
        let Some(model) = wire::model(tx, binding.decision.profile_id, true)
            .await?
            .filter(|model| model.binding() == &binding.decision)
        else {
            return Ok(Reservation::ScopeChanged);
        };
        let Ok(key) = encryption.decrypt_credential(&model.encrypted_key) else {
            return Ok(Reservation::Unavailable(plan.unavailable()));
        };
        wire::reserve::<Authority<false>>(tx, slot, model, &key, plan.policy.request())
            .await?
            .map(Submission::Primary)
    };
    Ok(match submission {
        Ok(submission) => Reservation::Submit(submission),
        Err(reason) if reason == "saturated" => Reservation::Busy(plan.unavailable()),
        Err(_) => Reservation::Unavailable(plan.unavailable()),
    })
}

struct Authority<const FALLBACK: bool>;

impl<const FALLBACK: bool> ConversationAuthorizer for Authority<FALLBACK> {
    type CheckpointReader = CheckpointReader;

    fn checkpoint_reader(key: &str) -> Option<Self::CheckpointReader> {
        ConversationAuthorization::checkpoint_reader(key)
    }

    fn waits_for_authorization(
        reader: &Self::CheckpointReader,
        record: &str,
    ) -> Result<bool, &'static str> {
        ConversationAuthorization::waits_for_authorization(reader, record)
    }

    async fn native_access(
        tx: &mut Tx<'_>,
        call: ConversationCall<'_>,
        proof: &ConversationProof,
        catalog: &Value,
        checkpoints: Option<&Self::CheckpointReader>,
    ) -> Result<Option<bool>, Error> {
        let Some(requester) = proof.requester else {
            return Ok(Some(false));
        };
        let role = proof.access["role_id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok());
        for permission in ["CHAT_ACCESS", "CHAT_SEND"] {
            if !lock_effective_privilege(tx, requester, role, permission).await? {
                return Ok(Some(false));
            }
        }
        ConversationAuthorization::native_access(tx, call, proof, catalog, checkpoints).await
    }

    async fn inspect(
        tx: &mut Tx<'_>,
        call: ConversationCall<'_>,
        lock: bool,
    ) -> Result<Result<ConversationProof, &'static str>, Error> {
        let ConversationSource::Round {
            id,
            audio: false,
            driver_code: "internal",
        } = call.source
        else {
            return Ok(Err("round_mode"));
        };
        if call.run != id
            || call.model_loop
            || call.request_limit != Some(1)
            || call.reasoning_effort.is_some()
        {
            return Ok(Err("round_mode"));
        }
        let sql = format!(
            "SELECT r.room_id::text AS room,r.requester_user_id,r.lease_token::text AS lease
              FROM public.conversation_rounds r
              JOIN public.conversation_round_attempts a
                ON a.round_id=r.id AND a.attempt_number=r.attempt_count AND a.lease_token=r.lease_token
              JOIN public.messenger_rooms m ON m.id=r.room_id AND m.deleted_at IS NULL
              JOIN public.connections c ON c.id=m.connection_id AND c.active
             WHERE r.id=$1::text::uuid AND a.id=$2::text::uuid AND c.agent_id=$3 AND r.lease_owner=$4
               AND r.status='CLAIMED' AND r.lease_expires_at>clock_timestamp() AND r.driver_code='internal'
               AND r.requester_user_id IS NOT NULL AND r.control_action IS NULL
               AND r.voice_session_id IS NULL AND NOT r.response_only AND NOT r.effect_started
               AND r.delivery_state='PENDING' AND r.encrypted_checkpoint IS NULL
               AND a.inference_admission IS NULL {}",
            if lock { "FOR SHARE OF r,a,m,c" } else { "" },
        );
        let row = query(&sql)
            .bind(id)
            .bind(call.attempt_id)
            .bind(call.agent_id)
            .bind(OWNER)
            .fetch_optional(&mut **tx)
            .await?;
        let Some(row) = row else {
            return Ok(Err("round_missing"));
        };
        let saved = normal::persisted(tx, id, None)
            .await?
            .flatten()
            .and_then(|binding| binding.decision);
        let Some(binding) = saved.filter(Binding::valid) else {
            return Ok(Err("round_model"));
        };
        let bound = if FALLBACK {
            binding.fallback.as_ref().is_some_and(|expected| {
                expected.model_id == call.model_id && expected.model_code == call.model_code
            })
        } else {
            binding.decision.model_id == call.model_id
                && binding.decision.model_code == call.model_code
        };
        if !bound {
            return Ok(Err("round_model"));
        }
        Ok(Ok(ConversationProof {
            requester: row.try_get("requester_user_id")?,
            lease: row.try_get("lease")?,
            access: json!({"kind":"round", "room_id":row.try_get::<&str,_>("room")?, "role_id":binding.role_id}),
            checkpoint: None,
        }))
    }
}
