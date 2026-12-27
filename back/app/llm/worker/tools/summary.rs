//! One private, source-controlled extraction. Release the parent provider
//! ticket and transaction before claiming the child. Both generations must
//! still belong to their original source when committing the memory receipt.
use super::*;
use crate::app::{
    agent::execution::{matches_owned_input, submit_owned_in},
    harness::{
        contracts::ModelParameters,
        structured_output::{StructuredMode, StructuredOutputSpec},
    },
    llm::{
        embedded_limit, profile_selection,
        store::{InferenceAuthority, InferenceState, REQUEST_VERSION},
    },
    memory::acquisition::summary as memory,
    messenger::native_history::summary::{self as history, Source},
    work::inference::{WorkClaim, tool_effects},
};

const PURPOSE: &str = "memory.conversation_summary";
pub(in crate::app::llm::worker) const SOURCE: &str = "memory_summary";
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    parent: Uuid,
    claim: WorkClaim,
    lease: Uuid,
    call: EffectCall,
    binding: Binding,
}

struct Input {
    source: Source,
    french: bool,
    requester: i32,
    request: Value,
}

pub(crate) async fn memory_summary_request(
    tx: &mut Tx<'_>,
    agent: i32,
    run_id: Uuid,
    transcript: &str,
    language: &str,
    subjects: &[(Uuid, String)],
    mut source: Vec<Value>,
) -> Result<Value, InferenceError> {
    let names = subjects
        .iter()
        .map(|(id, name)| json!({"ref":format!("memory://{id}"),"name":name}))
        .collect::<Vec<_>>();
    let profile = crate::app::agent::lock_profile_in(tx, agent, None)
    .await
    .map_err(|_| STORAGE)?
    .ok_or(DENIED)?;
    let model = profile_selection::process_tier(tx, profile, "text_standard_llm_id")
        .await
        .map_err(|_| STORAGE)?
        .ok_or(InferenceError::Unavailable(
            "Missing conversation summary model.",
        ))?;
    let spec = StructuredOutputSpec::specification(
        "galaris.memory.summary/v2",
        StructuredMode::Prompted,
        Default::default(),
    )?;
    let request = InferenceRequest {
        run_id,
        origin: InferenceOrigin::Standalone,
        llm_id: model.llm_id,
        prompt: transcript.to_owned(),
        system_prompt: format!(
            "{}\n\nLanguage: {language}\nKnown subjects: {}",
            crate::app::agent::prompts::render(tx, agent, "conversation-memory", &[crate::app::agent::prompts::CHAT]).await.map_err(|_| STORAGE)?,
            json!(names)
        ),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: Some(0.0),
            additional: model
                .reasoning_effort
                .map(|effort| ("reasoning_effort".to_owned(), json!(effort)))
                .into_iter()
                .collect(),
            ..Default::default()
        },
        output: Output::Registered { spec: spec.clone() },
        purpose: PURPOSE.into(),
        deadline_seconds: None,
    };
    InferenceFacade::validate(&request)?;
    let mut request = json!(request);
    request["schema_version"] = json!(REQUEST_VERSION);
    request["agent_id"] = json!(agent);
    request["api_request"] =
        json!({"request_limit":1,"output_retries":0,"allow_profile_fallback":false,"output":spec});
    source.push(json!(model.profile_id));
    request["summary_source"] = json!(hex::encode(Sha256::digest(
        json!(source).to_string().as_bytes()
    )));
    Ok(request)
}

/// Older receipts carry the entire registered schema in two places. Rebuild
/// those exact fields from the trusted registration only during verification.
/// The prompt, identity, model, proof and storage fields must still match.
pub(crate) fn matches_memory_summary_input(actual: &Value, expected: &Value) -> bool {
    const LEGACY: &str = "galaris.memory.summary/v1";
    if actual["output"]["spec"]["contract"] != LEGACY {
        return matches_owned_input(actual, expected);
    }
    let Ok(spec) =
        StructuredOutputSpec::specification(LEGACY, StructuredMode::Prompted, Default::default())
    else {
        return false;
    };
    let mut previous = expected.clone();
    previous["output"]["spec"] = json!(spec);
    previous["api_request"]["output"] = json!(spec);
    previous["parameters"]["max_output_tokens"] = json!(2500);
    matches_owned_input(actual, &previous)
}

impl Proof {
    fn context(&self) -> Context {
        Context::Work {
            claim: self.claim.clone(),
            lease_token: self.lease,
        }
    }

    async fn input(&self, tx: &mut Tx<'_>) -> Result<Input, InferenceError> {
        let agent = self.claim.agent_id;
        let (requester, chat, contact) =
            native::summary_reader(tx, &self.context(), &self.binding, &self.call).await?;
        let french = tool_effects::french(tx, &self.claim).await?;
        let source = history::load(
            tx,
            agent,
            (requester, chat, contact),
            self.claim.work_id,
            Value::Object(self.call.arguments.clone()),
            french,
        )
        .await?;
        if crate::app::contact::acquisition::contains_coordinates(tx, &[&source.title])
            .await
            .map_err(|_| STORAGE)?
        {
            return Err(InferenceError::InvalidRequest(
                "Contact coordinates are invalid in a summary title.",
            ));
        }
        let subjects = memory::subjects(tx, agent, &source.transcript).await?;
        let request = memory_summary_request(
            tx,
            agent,
            self.claim.run_id,
            &source.transcript,
            if french { "fr" } else { "en" },
            &subjects,
            vec![
                json!(source.room_uuid),
                json!(source.messages),
                json!(source.truncated),
            ],
        )
        .await?;
        Ok(Input {
            request,
            source,
            requester,
            french,
        })
    }

    async fn check(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        authority: &InferenceAuthority,
        stored: &Value,
    ) -> Result<Input, InferenceError> {
        if self.call.operation_id != id
            || authority.source_kind.as_deref() != Some(SOURCE)
            || authority.source_id != Some(self.claim.work_id.to_string())
            || authority.origin_claim.as_ref() != Some(&json!(self))
        {
            return Err(DENIED);
        }
        let (request,owner)=sqlx::query_as::<_,(Value,Value)>("SELECT i.request,i.authority FROM public.llm_inferences i
            JOIN public.llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
            JOIN public.llm_calls c ON c.inference_attempt_id=a.id AND c.id=$2
            WHERE i.id=$1 AND i.status='running' AND a.status='running' AND a.lease_expires_at>clock_timestamp()
            AND (i.deadline_at IS NULL OR i.deadline_at>clock_timestamp())
            AND c.agent_run_id=$3 AND c.work_attempt_id=$4 AND c.work_id=$5 AND c.agent_id=$6
            AND c.status='completed' AND c.finish_reason='tool_calls' AND c.deleted_at IS NULL FOR SHARE OF i,a,c")
            .bind(self.parent).bind(self.call.turn_id).bind(self.claim.run_id).bind(self.claim.attempt_id)
            .bind(self.claim.work_id).bind(self.claim.agent_id).fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENIED)?;
        let request = crate::app::llm::store::hydrate_input(self.parent, request)
            .await
            .map_err(|_| STORAGE)?;
        work::execution::check_in_flight_in(
            tx,
            self.parent,
            &serde_json::from_value(request).map_err(|_| DENIED)?,
            &serde_json::from_value(owner).map_err(|_| DENIED)?,
        )
        .await?;
        let input = self.input(tx).await?;
        if authority.requester_user_id != Some(input.requester)
            || !matches_memory_summary_input(stored, &input.request)
        {
            return Err(DENIED);
        }
        Ok(input)
    }
}

pub(in crate::app::llm::worker) async fn authorize(
    tx: &mut Tx<'_>,
    claim: &Claim,
    count: bool,
) -> Result<CallScope, InferenceError> {
    let proof: Proof = serde_json::from_value(claim.authority.origin_claim.clone().ok_or(DENIED)?)
        .map_err(|_| DENIED)?;
    proof
        .check(
            tx,
            claim.lease.inference_id,
            &claim.authority,
            &claim.request,
        )
        .await?;
    let work = proof.claim;
    if count {
        embedded_limit::enforce(
            tx,
            work.run_id,
            work.agent_id,
            InferenceOrigin::Work {
                work_id: work.work_id,
                attempt_id: work.attempt_id,
            },
            "agent.exec",
            work.request_limit,
        )
        .await
        .map_err(|err| match err {
            embedded_limit::LimitError::InvalidClaim => DENIED,
            embedded_limit::LimitError::Exhausted => InferenceError::BudgetExhausted,
            embedded_limit::LimitError::Storage => STORAGE,
        })?;
    }
    Ok(CallScope {
        agent_id: Some(work.agent_id),
        work_id: Some(work.work_id),
        work_attempt_id: Some(work.attempt_id),
        ..Default::default()
    })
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
    let Context::Work { claim, lease_token } = &turn.context else {
        return Err(DENIED);
    };
    let proof = Proof {
        parent,
        claim: claim.clone(),
        lease: *lease_token,
        call,
        binding,
    };
    let input = match proof.input(tx).await {
        Ok(input) => input,
        Err(error) => {
            return turn.reject_preparation(tx, key, chain, proof.call, proof.binding, error).await;
        }
    };
    tool_effects::reserve(tx, claim, *lease_token, &proof.call, &proof.binding).await?;
    let authority = InferenceAuthority {
        requester_user_id: Some(input.requester),
        source_kind: Some(SOURCE.into()),
        source_id: Some(claim.work_id.to_string()),
        origin_claim: Some(json!(proof)),
        ..Default::default()
    };
    submit_owned_in(
        store,
        tx,
        proof.call.operation_id,
        &input.request,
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
    Ok(Progress::Summary(Box::new(Pending { proof, turn, chain })))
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
        await_nested(store, pool, key, parent, id, shutdown).await?;
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        let Some((request, owner, status, result)) =
            store.terminal_in(&mut tx, id).await.map_err(|_| STORAGE)?
        else {
            return Err(DENIED);
        };
        let input = self.proof.check(&mut tx, id, &owner, &request).await?;
        self.turn.verify(&mut tx, Some(key)).await?;
        let proof = self.proof;
        let response = if status == InferenceState::Completed && result.success {
            memory::apply(
                &mut tx,
                proof.claim.agent_id,
                proof.claim.work_id,
                &input.source,
                input.french,
                input.requester,
                result.structured_output.as_ref().ok_or(DENIED)?,
            )
            .await?
        } else {
            json!({"error":"Conversation summary unavailable. No transcript was stored as a memory."})
        };
        let output = Value::String(response.to_string());
        tool_effects::finish(&mut tx, &proof.claim, &proof.call, &proof.binding, &output).await?;
        let first = self.chain.reads.len();
        let mut chain = self.chain;
        chain.record(proof.call, proof.binding, Outcome::Completed(output), None)?;
        self.turn
            .trace_tools(&mut tx, &chain.reads[first..])
            .await?;
        let chain = self.turn.advance(&mut tx, chain, first, key).await?;
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Box::new(chain))
    }
}

#[test]
fn old_summary_receipts_verify_only_with_their_exact_registered_fields() {
    let v2 = StructuredOutputSpec::specification(
        "galaris.memory.summary/v2",
        StructuredMode::Prompted,
        Default::default(),
    )
    .unwrap();
    let v1 = StructuredOutputSpec::specification(
        "galaris.memory.summary/v1",
        StructuredMode::Prompted,
        Default::default(),
    )
    .unwrap();
    let current = json!({
        "prompt":"synthetic", "output":{"kind":"registered","spec":v2},
        "api_request":{"output":v2},"parameters":{"max_output_tokens":null}
    });
    let mut old = json!({
        "prompt":"synthetic", "output":{"kind":"registered","spec":v1},
        "api_request":{"output":v1},"parameters":{"max_output_tokens":2500}
    });
    assert!(matches_memory_summary_input(&current, &current));
    assert!(matches_memory_summary_input(&old, &current));
    old["prompt"] = json!("different");
    assert!(!matches_memory_summary_input(&old, &current));
    old["prompt"] = json!("synthetic");
    old["api_request"]["output"] = json!(v2);
    assert!(!matches_memory_summary_input(&old, &current));
}
