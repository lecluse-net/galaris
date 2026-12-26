//! An internal structured judgment over the exact human input and proposed
//! Process variables. The child has no tools and cannot itself start a run.
use super::*;
use crate::app::{
    agent::execution::{matches_owned_input, submit_owned_in},
    conversation::inference::RoundClaim,
    harness::{
        contracts::ModelParameters,
        structured_output::{StructuredMode, StructuredOutputSpec},
    },
    llm::{
        model_admission::decision::{DecisionProfileBinding, resolve_process_reply_in},
        store::{InferenceAuthority, InferenceState, REQUEST_VERSION},
    },
    process::mcp::preparation::Inputs,
};
use std::collections::BTreeSet;
pub(in crate::app::llm::worker) const SOURCE: &str = "conversation_process_inputs";
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

enum Assessment {
    Inputs(Box<Inputs>),
    HumanReply(Value),
}

pub(super) async fn needs_assessment(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<bool, InferenceError> {
    Ok(call.tool_name == "process_prepare"
        || call.tool_name == "process_respond"
            && native::response::assessment(tx, context, binding, call)
                .await?
                .is_some())
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    parent: Uuid,
    claim: RoundClaim,
    user: i32,
    call: EffectCall,
    binding: Binding,
}

impl Proof {
    // Tool arguments can contain the entire proposed dossier. Keep them
    // with the private model input, not in the SQL authorization record.
    fn marker(&self, proof: &Value) -> Value {
        let digest = hex::encode(Sha256::digest(proof.to_string().as_bytes()));
        json!({"parent":self.parent,"proof_sha256":digest})
    }

    fn context(&self) -> Context {
        Context::Conversation {
            terminal_at: None,
            claim: self.claim.clone(),
            requester: self.user,
        }
    }
    async fn load(
        &self,
        tx: &mut Tx<'_>,
        key: &Encryption,
    ) -> Result<(Assessment, Value), InferenceError> {
        let (inputs, contract, stage, prompt) = match self.call.tool_name.as_str() {
            "process_prepare" => {
                let inputs = Box::new(
                    Box::pin(native::prepare_inputs(
                        tx,
                        &self.context(),
                        &self.binding,
                        &self.call,
                    ))
                    .await?,
                );
                let prompt = inputs.prompt.clone();
                (
                    Assessment::Inputs(inputs),
                    "galaris.conversation.process-inputs/v1",
                    "process-inputs",
                    prompt,
                )
            }
            "process_respond" => {
                let data = Box::pin(native::response::assessment(
                    tx,
                    &self.context(),
                    &self.binding,
                    &self.call,
                ))
                .await?
                .ok_or(DENIED)?;
                let prompt = data.to_string();
                (
                    Assessment::HumanReply(data),
                    "galaris.process.binary-answer/v1",
                    "process-reply",
                    prompt,
                )
            }
            _ => return Err(DENIED),
        };
        let spec = StructuredOutputSpec::specification(
            contract,
            StructuredMode::Prompted,
            Default::default(),
        )?;
        let system_prompt = crate::app::agent::prompts::render(
            tx,
            self.claim.agent_id,
            stage,
            &[crate::app::agent::prompts::CHAT],
        )
        .await
        .map_err(|_| STORAGE)?;
        let decision = if matches!(inputs, Assessment::HumanReply(_)) {
            resolve_process_reply_in(tx, key, self.claim.agent_id, self.user).await?
        } else {
            None
        };
        let output = if decision.is_some() {
            let questions = serde_json::from_value(json!({"decision":{
                "instructions":system_prompt,
                "criteria":{
                    "true":"The human provided a complete and unambiguous answer supported by the evidence.",
                    "false":"The answer is incomplete, ambiguous or unsupported. Leave the activity open."
                }
            }})).map_err(|_| DENIED)?;
            Output::Decision { questions }
        } else {
            Output::Registered { spec: spec.clone() }
        };
        let request = InferenceRequest {
            run_id: self.claim.round_id,
            origin: InferenceOrigin::Standalone,
            llm_id: decision
                .as_ref()
                .map_or(self.claim.model_id, DecisionProfileBinding::primary_llm_id),
            prompt,
            system_prompt,
            history: Vec::new(),
            parameters: ModelParameters {
                temperature: Some(0.0),
                ..Default::default()
            },
            output,
            purpose: "conversation.process_inputs".into(),
            deadline_seconds: None,
        };
        InferenceFacade::validate(&request)?;
        let mut stored = json!(request);
        stored["schema_version"] = json!(REQUEST_VERSION);
        stored["agent_id"] = json!(self.claim.agent_id);
        if let Some(decision) = decision {
            stored[crate::app::llm::decision_execution::PROFILE_BINDING] = json!(decision);
        }
        stored["api_request"] = json!({"allow_profile_fallback":false,"output":spec});
        Ok((inputs, stored))
    }
    async fn check(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        authority: &InferenceAuthority,
        stored: &Value,
        key: &Encryption,
        count: bool,
    ) -> Result<(Assessment, CallScope), InferenceError> {
        let proof = json!(self);
        let compact = stored.get("run_file").is_some();
        let marker = if compact {
            self.marker(&proof)
        } else {
            proof.clone()
        };
        if self.call.operation_id != id
            || authority.source_kind.as_deref() != Some(SOURCE)
            || authority.source_id != Some(self.claim.round_id.to_string())
            || authority.requester_user_id != Some(self.user)
            || authority.origin_claim.as_ref() != Some(&marker)
        {
            return Err(DENIED);
        }
        let (request,owner)=sqlx::query_as::<_,(Value,Value)>("SELECT i.request,i.authority FROM public.llm_inferences i
   JOIN public.llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
   JOIN public.llm_calls c ON c.inference_attempt_id=a.id AND c.id=$2
   WHERE i.id=$1 AND i.status='running' AND a.status='running' AND a.lease_expires_at>clock_timestamp()
   AND (i.deadline_at IS NULL OR i.deadline_at>clock_timestamp())
   AND c.agent_run_id=$3 AND c.conversation_round_id=$3 AND c.agent_id=$4 AND c.purpose='conversation.text'
   AND c.status='completed' AND c.finish_reason='tool_calls' AND c.deleted_at IS NULL FOR SHARE OF i,a,c")
   .bind(self.parent).bind(self.call.turn_id).bind(self.claim.round_id).bind(self.claim.agent_id)
   .fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENIED)?;
        let request = crate::app::llm::store::hydrate_input(self.parent, request)
            .await
            .map_err(|_| STORAGE)?;
        let scope = conversation::execution::authorize_bound_call(
            tx,
            self.parent,
            &serde_json::from_value(request).map_err(|_| DENIED)?,
            &serde_json::from_value(owner).map_err(|_| DENIED)?,
            Some(key),
            count,
        )
        .await?;
        if !matches!(scope.directory,Some(Context::Conversation{claim,requester,..}) if claim==self.claim&&requester==self.user)
        {
            return Err(DENIED);
        }
        let (inputs, mut expected) = self.load(tx, key).await?;
        if compact {
            expected["process_input_proof"] = proof;
        }
        if !matches_owned_input(stored, &expected) {
            return Err(DENIED);
        }
        Ok((
            inputs,
            CallScope {
                agent_id: Some(self.claim.agent_id),
                round_id: Some(self.claim.round_id),
                origin_lease_until: Some(scope.lease_until),
                ..Default::default()
            },
        ))
    }
}

pub(in crate::app::llm::worker) async fn authorize(
    tx: &mut Tx<'_>,
    claim: &Claim,
    key: Option<&Encryption>,
    count: bool,
) -> Result<CallScope, InferenceError> {
    let frozen = if claim.request.get("run_file").is_some() {
        claim.request.get("process_input_proof")
    } else {
        claim.authority.origin_claim.as_ref()
    };
    let proof: Proof = serde_json::from_value(frozen.ok_or(DENIED)?.clone()).map_err(|_| DENIED)?;
    Ok(Box::pin(proof.check(
        tx,
        claim.lease.inference_id,
        &claim.authority,
        &claim.request,
        key.ok_or(DENIED)?,
        count,
    ))
    .await?
    .1)
}

/// The private proof binds the exact pending reference, proposed values,
/// round, turn, agent and authenticated participant. It cannot authorize a
/// general process gate or a different conversation.
pub(in crate::app::llm) fn owns_reply_decision(
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    binding: &DecisionProfileBinding,
    stored: &Value,
) -> bool {
    let Some(frozen) = stored.get("process_input_proof") else {
        return false;
    };
    let Ok(proof) = serde_json::from_value::<Proof>(frozen.clone()) else {
        return false;
    };
    proof.call.tool_name == "process_respond"
        && proof.call.operation_id == id
        && request.run_id == proof.claim.round_id
        && request.purpose == "conversation.process_inputs"
        && matches!(request.origin, InferenceOrigin::Standalone)
        && matches!(request.output, Output::Decision { .. })
        && request.llm_id == binding.primary_llm_id()
        && request.history.is_empty()
        && binding.process_reply_agent() == Some(proof.claim.agent_id)
        && authority.source_kind.as_deref() == Some(SOURCE)
        && authority.source_id == Some(proof.claim.round_id.to_string())
        && authority.requester_user_id == Some(proof.user)
        && !authority.authenticated_direct
        && !authority.manual_driver
        && !authority.messenger_origin
        && authority.origin_claim.as_ref() == Some(&proof.marker(frozen))
}

pub(in crate::app::llm) async fn authorize_reply_decision(
    tx: &mut Tx<'_>,
    id: Uuid,
    authority: &InferenceAuthority,
    stored: &Value,
    key: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let proof: Proof =
        serde_json::from_value(stored["process_input_proof"].clone()).map_err(|_| DENIED)?;
    if proof.call.tool_name != "process_respond" {
        return Err(DENIED);
    }
    let (assessment, _) =
        Box::pin(proof.check(tx, id, authority, stored, key.ok_or(DENIED)?, true)).await?;
    if !matches!(assessment, Assessment::HumanReply(_)) {
        return Err(DENIED);
    }
    Ok(())
}

pub(in crate::app::llm::worker) struct Pending {
    proof: Proof,
    turn: Turn,
    chain: Chain,
}
pub(super) async fn prepare(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    parent: Uuid,
    turn: &Turn,
    chain: Chain,
    call: EffectCall,
    binding: Binding,
    key: &Encryption,
) -> Result<Progress, InferenceError> {
    let Context::Conversation {
        claim, requester, ..
    } = &turn.context
    else {
        return Err(DENIED);
    };
    // Finding a missing document can require a second assessment in the
    // same turn. Only continue the same incomplete dossier. Never chain
    // another mutation, a launch or a human reply through this exception.
    if chain.reads.iter().any(|r| {
        !r.rejected_batch()
            && r.call.policy != EffectPolicy::Read
            && !(call.tool_name == "process_prepare"
                && r.call.tool_name == "process_prepare"
                && !r.rejected
                && r.content["status"] == "collecting"
                && r.call.arguments.get("workflow_id") == call.arguments.get("workflow_id"))
    }) {
        return Err(DENIED);
    }
    let proof = Proof {
        parent,
        claim: claim.clone(),
        user: *requester,
        call,
        binding,
    };
    let (_, mut request) = proof.load(tx, key).await?;
    request["process_input_proof"] = json!(proof);
    let authority = InferenceAuthority {
        requester_user_id: Some(*requester),
        source_kind: Some(SOURCE.into()),
        source_id: Some(claim.round_id.to_string()),
        origin_claim: Some(proof.marker(&request["process_input_proof"])),
        ..Default::default()
    };
    submit_owned_in(
        store,
        tx,
        proof.call.operation_id,
        &request,
        &authority,
        false,
    )
    .await
    .map_err(|_| STORAGE)?;
    let turn = Turn {
        history: turn.history.clone(),
        allowance: turn.allowance,
        context: proof.context(),
        definitions: Vec::new(),
        chain: turn.chain.clone(),
    };
    Ok(Progress::Process(Box::new(Pending { proof, turn, chain })))
}

// Source tools return serialized JSON. Only inspect the descriptor slots of
// verified navigation receipts. Text, snippets and tool arguments are not evidence.
fn retrieved_files(tool: &str, content: &Value, files: &mut BTreeSet<String>) {
    if !matches!(tool, "file_search" | "file_list" | "file_info") {
        return;
    }
    let decoded;
    let page = if let Some(text) = content.as_str() {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return;
        };
        decoded = value;
        &decoded
    } else {
        content
    };
    let entries = match tool {
        "file_search" => page["hits"].as_array().map(Vec::as_slice),
        "file_list" => page["entries"].as_array().map(Vec::as_slice),
        _ => Some(std::slice::from_ref(page)),
    };
    for entry in entries.unwrap_or_default() {
        let resource = if tool == "file_search" {
            &entry["resource"]
        } else {
            entry
        };
        if resource["is_collection"] == false
            && let Some(uri) = resource["uri"].as_str()
        {
            files.insert(uri.to_owned());
        }
    }
}

impl Pending {
    pub(in crate::app::llm::worker) async fn run(
        self: Box<Self>,
        store: &InferenceStore,
        pool: &PgPool,
        key: Option<&Encryption>,
        parent: &Claim,
        shutdown: &CancellationToken,
    ) -> Result<Box<Chain>, InferenceError> {
        let key = key.ok_or(DENIED)?;
        let id = self.proof.call.operation_id;
        Box::pin(await_nested(store, pool, key, parent, id, shutdown)).await?;
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        let (request, owner, status, result) = store
            .terminal_in(&mut tx, id)
            .await
            .map_err(|_| STORAGE)?
            .ok_or(DENIED)?;
        if status != InferenceState::Completed || !result.success {
            return Err(DENIED);
        }
        let (inputs, _) =
            Box::pin(self.proof.check(&mut tx, id, &owner, &request, key, false)).await?;
        self.turn.verify(&mut tx, Some(key)).await?;
        let needs_decision =
            native::conversation_approval::required(&self.turn.context, &self.proof.binding);
        if needs_decision
            && !native::conversation_approval::authorized(
                &mut tx,
                &self.turn.context,
                key,
                &self.proof.binding,
                &self.proof.call,
            )
            .await?
        {
            return Err(DENIED);
        }
        let mut retrieved = BTreeSet::new();
        for read in &self.chain.reads {
            if !read.rejected {
                retrieved_files(&read.call.tool_name, &read.content, &mut retrieved);
            }
        }
        let judgment = result.structured_output.as_ref().ok_or(DENIED)?;
        let outcome = match inputs {
            Assessment::Inputs(inputs) => {
                Outcome::Completed(Box::pin(inputs.apply(&mut tx, judgment, &retrieved)).await?)
            }
            Assessment::HumanReply(data) => {
                // Only a new human contribution can reverse an incomplete
                // answer. A repeated tool proposal is not new evidence.
                let already_incomplete = self.chain.reads.iter().any(|read| {
                    read.call.tool_name == "process_respond"
                        && read.content["completed"] == false
                        && read.content["reference"] == data["reference"]
                });
                let complete = if request
                    .get(crate::app::llm::decision_execution::PROFILE_BINDING)
                    .is_some()
                {
                    judgment
                        .pointer("/answers/decision/choice")
                        .and_then(Value::as_str)
                        == Some("true")
                } else {
                    judgment["decision"] == true
                };
                Box::pin(native::response::after_assessment(
                    &mut tx,
                    &self.turn.context,
                    &self.proof.binding,
                    &self.proof.call,
                    complete && !already_incomplete,
                ))
                .await?
            }
        };
        if needs_decision {
            native::conversation_approval::finish(&mut tx, key, &self.proof.call, &outcome).await?;
        }
        let mut chain = self.chain;
        let first = chain.reads.len();
        chain.record(self.proof.call, self.proof.binding, outcome, None)?;
        self.turn
            .trace_tools(&mut tx, &chain.reads[first..])
            .await?;
        let next = self.turn.advance(&mut tx, chain, first, key).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Box::new(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_navigation_descriptors_supply_process_files() {
        let mut files = BTreeSet::new();
        let file = json!({"uri":"document://selected","is_collection":false});
        let folder = json!({"uri":"document://folder","is_collection":true});
        let other = json!({"uri":"document://excerpt","is_collection":false});
        let search = json!({"hits":[{"resource":file,"excerpt":other},{"resource":folder}],"uri":"document://"});
        retrieved_files("file_search", &json!(search.to_string()), &mut files);
        assert_eq!(files, BTreeSet::from(["document://selected".to_owned()]));
        files.clear();
        retrieved_files("file_list", &json!({"entries":[file,folder]}), &mut files);
        assert_eq!(files, BTreeSet::from(["document://selected".to_owned()]));
        files.clear();
        retrieved_files("file_info", &json!(file.to_string()), &mut files);
        retrieved_files("file_search", &other, &mut files);
        retrieved_files("file_info", &json!("not a descriptor"), &mut files);
        retrieved_files("file_read", &other, &mut files);
        assert_eq!(files, BTreeSet::from(["document://selected".to_owned()]));
    }
}
