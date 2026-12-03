//! Unmounted OpenRouter slots for the authorized local Documentation and
//! Skills catalogue. The Conversation owner supplies the exact projection
//! and the outputs of its committed journals, under current authorization.

use galaris_database::{Acquire, Error, Row, Settings, query, query_scalar};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    Accounting, ClosedChat, Completed, ConversationAuthorizer, DEADLINE, Model, Requested, Slot,
    Stage, Submission, Tx, model_witness, receipt_with_history, reserve_bound,
};
use crate::{
    responses::GatewayFunction,
    standalone_responses::{
        openrouter, openrouter_documentation_read::TOOL as DOC, openrouter_tool_set as wire,
        openrouter_tool_set_submission,
    },
};

pub const REQUEST_LIMIT: u64 = 3;
pub const TOOL_CALL_LIMIT: u64 = 2;
const MAX_PRIVATE_ENVELOPE_BYTES: usize = 80 * 1024;
const PRIVATE_START: &str = "<galaris_turn_context>\n{\"long_term_memory\": ";
const PRIVATE_END: &str = "}\n</galaris_turn_context>\n\n## Current conversation messages\n\n";

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Step {
    First,
    Second,
    Final,
}

impl Step {
    pub(super) fn marker(self) -> &'static str {
        match self {
            Self::First => "standalone-chat-read/openrouter-local-tools-v1:first:",
            Self::Second => "standalone-chat-read/openrouter-local-tools-v1:second:",
            Self::Final => "standalone-chat-read/openrouter-local-tools-v1:final:",
        }
    }

    pub fn index(self) -> u32 {
        match self {
            Self::First => 0,
            Self::Second => 1,
            Self::Final => 2,
        }
    }
}

pub fn slot_ids(round: &str) -> [String; 3] {
    [Step::First, Step::Second, Step::Final]
        .map(|step| Stage::OpenRouterToolSet(step).call_id(round))
}

/// Verify the physical effects of an already-published Conversation result.
/// Unlike `receipt`, this does not reopen a request or need the current tool
/// catalogue. The owner must independently prove terminal publication and
/// the same input/output links. The ledger witness carries no transcript.
pub async fn published_slots(
    tx: &mut Tx<'_>,
    round: &str,
    agent: i32,
    requester: i32,
    model: i32,
    terminal_attempt: i32,
    tools: &[String],
    published: &str,
) -> Result<Option<Vec<String>>, Error> {
    if tools.len() > TOOL_CALL_LIMIT as usize || published.trim().is_empty() {
        return Ok(None);
    }
    let slots = slot_ids(round);
    let steps = [Step::First, Step::Second, Step::Final];
    let prefixes = steps.map(Step::marker);
    let rows = query(
        "SELECT c.id::text AS id, c.tool_calls, c.response_text=$9 AS terminal_text,
                c.response_text='' AS empty_text, c.upstream_request_id,
                a.attempt_number, a.inference_admission->'tool_calls_used' AS debits,
                (SELECT count(*) FROM public.llm_calls all_slots WHERE all_slots.id=ANY($5::text[]::uuid[])) AS slot_count
         FROM public.llm_calls c
         JOIN public.conversation_round_attempts a ON a.round_id=c.conversation_round_id
           AND a.worker_id='standalone-chat/v1' AND a.finished_at IS NOT NULL
           AND ((a.attempt_number=$6 AND a.status='SUCCESS')
                OR (a.attempt_number<$6 AND a.status='INTERRUPTED'))
           AND split_part(c.correlation_ref,':',4)=a.id::text
         WHERE c.conversation_round_id=$1::text::uuid AND c.agent_run_id=$1::text::uuid
           AND c.agent_id=$2 AND c.requester_user_id=$3 AND c.llm_id=$4
           AND c.id=ANY($5::text[]::uuid[]) AND c.purpose='conversation.text'
           AND c.provider_code=$7 AND c.requested_model=$8 AND c.effective_model=c.requested_model
           AND c.reasoning_effort=$10 AND c.fallback_from_llm_id IS NULL AND NOT c.is_subscription
           AND c.deleted_at IS NULL AND c.status='completed' AND c.completed_at IS NOT NULL
           AND c.usage ?& array['input_tokens','output_tokens'] AND c.cost>=0 AND c.cost<'Infinity'::float
           AND a.inference_admission->'model_id'=to_jsonb($4::integer)
           AND a.inference_admission->'request_limit'=to_jsonb($11::bigint)
           AND a.inference_admission->'tool_call_limit'=to_jsonb($12::bigint)
           AND c.correlation_ref=($13::text[])[array_position($5::text[], c.id::text)]
               || split_part(c.correlation_ref,':',3)||':'||a.id::text
           AND split_part(c.correlation_ref,':',3) ~ '^[0-9a-f]{64}$'
         ORDER BY array_position($5::text[], c.id::text) FOR SHARE OF c,a",
    )
    .bind(round)
    .bind(agent)
    .bind(requester)
    .bind(model)
    .bind(&slots[..])
    .bind(terminal_attempt)
    .bind(openrouter::CATALOG)
    .bind(openrouter::MODEL)
    .bind(published)
    .bind(openrouter::EFFORT)
    .bind(REQUEST_LIMIT as i64)
    .bind(TOOL_CALL_LIMIT as i64)
    .bind(&prefixes[..])
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() != tools.len() + 1 {
        return Ok(None);
    }
    let mut previous_attempt = 0;
    let mut call_ids = std::collections::BTreeSet::new();
    let mut item_ids = std::collections::BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        let attempt: i32 = row.try_get("attempt_number")?;
        let debits: Option<Value> = row.try_get("debits")?;
        let upstream: Option<&str> = row.try_get("upstream_request_id")?;
        let calls: Value = row.try_get("tool_calls")?;
        if row.try_get::<&str, _>("id")? != slots[index]
            || row.try_get::<i64, _>("slot_count")? != rows.len() as i64
            || attempt < previous_attempt
            || !debits
                .and_then(|value| value.as_u64())
                .is_some_and(|count| (index as u64..=TOOL_CALL_LIMIT).contains(&count))
            || GatewayFunction::identifier(&json!(upstream)).is_none()
        {
            return Ok(None);
        }
        previous_attempt = attempt;
        match (tools.get(index), calls.as_array().map(Vec::as_slice)) {
            (None, Some([])) if row.try_get::<bool, _>("terminal_text")? => {}
            (Some(name), Some([call]))
                if row.try_get::<bool, _>("empty_text")?
                    && call["name"] == name.as_str()
                    && call["type"] == "function"
                    && call["status"] == "requested"
                    && call["arguments"].is_object() =>
            {
                let (Some(call_id), Some(item_id)) = (
                    GatewayFunction::identifier(&call["id"]),
                    GatewayFunction::identifier(&call["item_id"]),
                ) else {
                    return Ok(None);
                };
                if !call_ids.insert(call_id.to_owned()) || !item_ids.insert(item_id.to_owned()) {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
    }
    Ok(Some(slots.into_iter().take(rows.len()).collect()))
}

#[derive(Clone, Eq, PartialEq)]
pub struct Scope {
    pub round: String,
    pub agent: i32,
    pub requester: i32,
    /// Stable authenticated owner binding, including the actual room and
    /// rights/catalogue witnesses, not a mutable digest of journal entries.
    pub authority: [u8; 32],
}

pub struct Prepared {
    scope: Scope,
    model: [u8; 32],
    model_id: i32,
    base: [u8; 32],
    private_user: Option<[u8; 32]>,
    proof: [u8; 32],
    step: Step,
    body: Value,
    history: Value,
    prompt: String,
    previous: Vec<(PriorSeal, Requested)>,
}

#[derive(Clone, Copy, Eq, PartialEq, serde::Serialize)]
struct PriorSeal {
    proposal: [u8; 32],
    output: [u8; 32],
}

/// A durable earlier proposal plus the exact result already verified by its
/// domain journal. The result is the exact string intended for the model,
/// which can differ from the full Skill receipt retained by that owner.
pub struct Replay<'a> {
    pub read: &'a Read,
    pub model_output: &'a str,
}

impl Prepared {
    /// `public_history` is the canonical text history with its base system
    /// message. `instructions` may change after a sealed Skill load. Callers
    /// reconstruct each prefix from their journals to reopen an older slot.
    pub fn new(
        scope: &Scope,
        model: &Model,
        public_history: &Value,
        instructions: &str,
        projected: &[Value],
        earlier: &[Replay<'_>],
    ) -> Option<Self> {
        Self::new_with_private_user(
            scope,
            model,
            public_history,
            instructions,
            projected,
            earlier,
            None,
        )
    }

    /// The caller reconstructs the exact authorized Memory-only prompt from
    /// the current source, not a stored copy. This entry exists only in the
    /// provider body; the prompt/history fields used by the ledger stay public.
    pub fn new_with_private_user(
        scope: &Scope,
        model: &Model,
        public_history: &Value,
        instructions: &str,
        projected: &[Value],
        earlier: &[Replay<'_>],
        private_user: Option<&str>,
    ) -> Option<Self> {
        if model.closed_chat() != Some(ClosedChat::OpenRouter)
            || !openrouter::qualified(&model.name, Some(openrouter::EFFORT))
        {
            return None;
        }
        let step = match earlier.len() {
            0 => Step::First,
            1 => Step::Second,
            2 => Step::Final,
            _ => return None,
        };
        let tools = wire::definitions(projected)?; // No dropping definitions, even at the final fence.
        let model_witness = model_witness(model);
        let base = digest(public_history)?;
        let mut history = public_history.clone();
        let messages = history.as_array_mut()?;
        let system = messages.first_mut()?;
        if system["role"] != "system"
            || system.as_object()?.len() != 2
            || !system["content"].is_string()
        {
            return None;
        }
        system["content"] = Value::String(instructions.to_owned());
        let prompt = messages.last()?["content"].as_str()?.to_owned();
        let mut body = openrouter::body(&history, instructions)?;
        let private_user = if let Some(private) = private_user {
            let witness = private_user_witness(private, &prompt)?;
            // Before appending tool evidence, the final input is the same
            // validated human message that supplied the public ledger prompt.
            body["input"].as_array_mut()?.last_mut()?["content"] = json!(private);
            Some(witness)
        } else {
            None
        };
        if step != Step::Final {
            body["tools"] = tools.clone();
            body["parallel_tool_calls"] = Value::Bool(false);
        }
        let mut previous: Vec<(PriorSeal, Requested)> = Vec::new();
        let mut bytes = 0usize;
        for (index, item) in earlier.iter().enumerate() {
            let read = item.read;
            bytes = bytes.checked_add(item.model_output.len())?;
            if &read.scope != scope
                || read.model != model_witness
                || read.base != base
                || read.private_user != private_user
                || read.step.index() as usize != index
                || bytes > wire::MAX_RESULT_BYTES
                || !read
                    .previous
                    .iter()
                    .eq(previous.iter().map(|(seal, _)| seal))
            {
                return None;
            }
            if read.request.name == DOC {
                let result: Value = serde_json::from_str(item.model_output).ok()?;
                if result["uri"] != "galaris://documentation/"
                    || !result["pages"].as_u64().is_some_and(|pages| pages > 0)
                {
                    return None;
                }
            }
            let [proposal, _] = read
                .request
                .provider_items(&Value::Null, Stage::OpenRouterToolSet(step));
            let output = json!({"type":"function_call_output", "call_id":read.request.id, "output":item.model_output});
            body["input"]
                .as_array_mut()?
                .extend([proposal.clone(), output.clone()]);
            history.as_array_mut()?.extend([proposal, output]);
            previous.push((
                PriorSeal {
                    proposal: read.proof,
                    output: Sha256::digest(item.model_output.as_bytes()).into(),
                },
                read.request.clone(),
            ));
        }
        let proof = digest(&json!([
            step.marker(),
            scope.round,
            scope.agent,
            scope.requester,
            scope.authority,
            model_witness,
            base,
            tools,
            body,
            previous.iter().map(|(seal, _)| *seal).collect::<Vec<_>>()
        ]))?;
        Some(Self {
            scope: scope.clone(),
            model: model_witness,
            model_id: model.id,
            base,
            private_user,
            proof,
            step,
            body,
            history,
            prompt,
            previous,
        })
    }

    pub fn step(&self) -> Step {
        self.step
    }

    pub(super) fn prefix(&self) -> String {
        let witness = self
            .proof
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        format!("{}{witness}:", self.step.marker())
    }

    pub(super) fn accepts(&self, request: &Requested) -> bool {
        self.step != Step::Final
            && GatewayFunction::identifier(&json!(request.id)).is_some()
            && GatewayFunction::identifier(&json!(request.item_id)).is_some()
            && wire::accepts(&self.body["tools"], &request.name, &request.arguments)
            && self
                .previous
                .iter()
                .all(|(_, p)| p.id != request.id && p.item_id != request.item_id)
    }
}

fn private_user_witness(private: &str, public: &str) -> Option<[u8; 32]> {
    if private.len().checked_sub(public.len())? > MAX_PRIVATE_ENVELOPE_BYTES
        || public.trim().is_empty()
    {
        return None;
    }
    let encoded = private
        .strip_prefix(PRIVATE_START)?
        .strip_suffix(public)?
        .strip_suffix(PRIVATE_END)?;
    let memory: String = serde_json::from_str(encoded).ok()?;
    if memory.trim().is_empty() || memory.contains('\0') {
        return None;
    }
    // Keep only the historically rendered single data field. No second field
    // or unescaped tags may introduce a different turn, system, or tool input.
    let canonical = serde_json::to_string(&memory)
        .ok()?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    (encoded == canonical).then(|| Sha256::digest(private.as_bytes()).into())
}

fn digest(value: &Value) -> Option<[u8; 32]> {
    Some(Sha256::digest(serde_json::to_vec(value).ok()?).into())
}

pub struct Read {
    scope: Scope,
    model: [u8; 32],
    base: [u8; 32],
    private_user: Option<[u8; 32]>,
    proof: [u8; 32],
    previous: Vec<PriorSeal>,
    step: Step,
    ledger: String,
    request: Requested,
}

impl Read {
    pub fn step(&self) -> Step {
        self.step
    }
    pub fn ledger_id(&self) -> &str {
        &self.ledger
    }
    pub fn request(&self) -> &Requested {
        &self.request
    }
}

pub enum Receipt {
    Absent,
    Running,
    Text {
        text: String,
        accounting: Accounting,
    },
    Read(Read, Accounting),
    Unusable,
}

pub async fn receipt(tx: &mut Tx<'_>, prepared: &Prepared) -> Result<Receipt, Error> {
    let stage = Stage::OpenRouterToolSet(prepared.step);
    let scope = &prepared.scope;
    let received = receipt_with_history(
        tx,
        &scope.round,
        scope.agent,
        scope.requester,
        prepared.model_id,
        stage,
        "",
        Some(&prepared.history),
        Some(prepared),
    )
    .await?;
    Ok(match received {
        super::Receipt::Absent => Receipt::Absent,
        super::Receipt::Running => Receipt::Running,
        super::Receipt::Text {
            text, accounting, ..
        } => Receipt::Text { text, accounting },
        super::Receipt::Read(request, accounting) => Receipt::Read(
            Read {
                scope: scope.clone(),
                model: prepared.model,
                base: prepared.base,
                private_user: prepared.private_user,
                proof: prepared.proof,
                previous: prepared.previous.iter().map(|(seal, _)| *seal).collect(),
                step: prepared.step,
                ledger: stage.call_id(&scope.round),
                request,
            },
            accounting,
        ),
        super::Receipt::Task(..) | super::Receipt::Unusable => Receipt::Unusable,
    })
}

/// The caller must fence the old worker and re-prove the local scope before
/// preparing this slot. The existing physical ledger joins the exact attempt
/// and locks its row before classification, so completed or foreign receipts
/// cannot be overwritten by a live or concurrent recovery.
pub async fn mark_abandoned(
    tx: &mut Tx<'_>,
    settings: &Settings,
    prepared: &Prepared,
) -> Result<(), String> {
    if matches!(
        receipt(tx, prepared)
            .await
            .map_err(|error| settings.diagnostic(&error))?,
        Receipt::Running
    ) {
        let stage = Stage::OpenRouterToolSet(prepared.step);
        Completed::ambiguous()
            .record_conversation(tx, settings, stage.call_id(&prepared.scope.round))
            .await?;
    }
    Ok(())
}

pub struct Reserved(Submission, String, bool);
pub struct Settled(Completed, String);

impl Reserved {
    /// Only call after committing the physical reservation. Dropping this
    /// future leaves a running/unknown operation, never permission to retry.
    pub async fn send(self) -> Settled {
        let mut completed = self.0.send().await;
        if self.2 {
            completed.reject_private_turn_echo();
        }
        Settled(completed, self.1)
    }
}

impl Settled {
    pub async fn record(self, tx: &mut Tx<'_>, settings: &Settings) -> Result<(), String> {
        self.0.record_conversation(tx, settings, self.1).await
    }
}

pub async fn reserve<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>,
    slot: Slot<'_>,
    model: Model,
    key: &str,
    prepared: &Prepared,
) -> Result<Result<Reserved, String>, Error> {
    let stage = Stage::OpenRouterToolSet(prepared.step);
    if slot.agent != prepared.scope.agent
        || slot.round != prepared.scope.round
        || prepared.model != model_witness(&model)
    {
        return Ok(Err("local tool slot scope has changed".into()));
    }
    let slots = slot_ids(slot.round);
    let not_before = &slots[prepared.step.index() as usize..];
    // The slot IDs do not change if the catalogue or attempt changes. A row
    // from a later stage is not permission to repair a missing earlier one.
    if query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.llm_calls
            WHERE id IN ($1::text::uuid,$2::text::uuid,$3::text::uuid))",
    )
    .bind(not_before.first())
    .bind(not_before.get(1))
    .bind(not_before.get(2))
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok(Err("local tool slot already reserved".into()));
    }
    let instructions = prepared.body["instructions"]
        .as_str()
        .expect("validated OpenRouter instructions");
    let ledger = stage.call_id(slot.round);
    let Some(submission) = openrouter_tool_set_submission(
        &model.base_url,
        &model.name,
        key,
        prepared.body.clone(),
        model.rates,
        DEADLINE,
    ) else {
        return Ok(Err("invalid OpenRouter API credential".into()));
    };
    let mut work = tx.begin().await?;
    let submission = match reserve_bound::<C>(
        &mut work,
        slot,
        model,
        prepared.history.clone(),
        &prepared.prompt,
        instructions,
        stage,
        submission,
        &prepared.prefix(),
    )
    .await?
    {
        Ok(submission) => submission,
        Err(reason) => {
            work.rollback().await?;
            return Ok(Err(reason));
        }
    };
    // Admission resolves the live requester from the round, never from the
    // caller's scope. A stale sealed scope cannot spend even one request.
    let requester = query_scalar::<_, bool>(
        "SELECT requester_user_id = $2 FROM public.llm_calls
        WHERE id=$1::text::uuid AND status='running' AND requester_user_id IS NOT NULL",
    )
    .bind(&ledger)
    .bind(prepared.scope.requester)
    .fetch_optional(&mut *work)
    .await?;
    if requester != Some(true) {
        work.rollback().await?;
        return Ok(Err("local tool slot requester has changed".into()));
    }
    work.commit().await?;
    Ok(Ok(Reserved(
        submission,
        ledger,
        prepared.private_user.is_some(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        Model {
            id: 7,
            code: "fixture-model".into(),
            encrypted_key: "fixture".into(),
            input_image: false,
            closed_chat: Some(ClosedChat::OpenRouter),
            name: openrouter::MODEL.into(),
            provider_id: 2,
            provider_name: "Fixture".into(),
            base_url: "http://127.0.0.1:19091/api/v1".into(),
            rates: [None; 3],
        }
    }

    fn projection(name: &str) -> Vec<Value> {
        vec![
            json!({"name":DOC,"description":"List Documentation.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}}),
            json!({"type":"function","name":name,"description":"Read a loaded Skill.","parameters":{
                "type":"object","properties":{"path":{"type":"string"},"section":{"type":"string"}},
                "additionalProperties":false}}),
        ]
    }

    fn read(prepared: &Prepared, request: Requested) -> Read {
        assert!(prepared.accepts(&request));
        let stage = Stage::OpenRouterToolSet(prepared.step);
        Read {
            scope: prepared.scope.clone(),
            model: prepared.model,
            base: prepared.base,
            private_user: prepared.private_user,
            proof: prepared.proof,
            previous: prepared.previous.iter().map(|(seal, _)| *seal).collect(),
            step: prepared.step,
            ledger: stage.call_id(&prepared.scope.round),
            request,
        }
    }

    #[test]
    fn private_turn_is_only_a_bound_wire_input_and_cannot_change_on_replay() {
        let scope = Scope {
            round: "5b38f723-96f3-46cf-a8c0-15bea15ccd40".into(),
            agent: 2,
            requester: 3,
            authority: [4; 32],
        };
        let model = model();
        let definitions = projection("skill_galaris_knowledge_read_file");
        let public = "What did I ask about my address?";
        let history = json!([
            {"role":"system","content":"Base instructions"},
            {"role":"user","content":"Previous message"},
            {"role":"assistant","content":"Previous answer"},
            {"role":"user","content":public},
        ]);
        let prepare = |private: Option<&str>, earlier: &[Replay<'_>]| {
            Prepared::new_with_private_user(
                &scope,
                &model,
                &history,
                "Base instructions",
                &definitions,
                earlier,
                private,
            )
        };
        let capsule = format!(
            r#"{PRIVATE_START}"\u003clong_term_memory_context\u003esynthetic-private-datum\u003c/long_term_memory_context\u003e"{PRIVATE_END}{public}"#
        );
        let changed = format!(r#"{PRIVATE_START}"different datum"{PRIVATE_END}{public}"#);
        let private = prepare(Some(&capsule), &[]).unwrap();
        let plain = Prepared::new(
            &scope,
            &model,
            &history,
            "Base instructions",
            &definitions,
            &[],
        )
        .unwrap();
        let unchanged = prepare(None, &[]).unwrap();
        assert_eq!(plain.body, unchanged.body);
        assert_eq!(plain.prefix(), unchanged.prefix());
        assert_eq!(private.history, history);
        assert_eq!(private.prompt, public);
        assert_eq!(
            private.body["input"],
            json!([
                {"role":"user","content":"Previous message"},
                {"role":"assistant","content":"Previous answer"},
                {"role":"user","content":capsule},
            ])
        );
        assert_ne!(private.prefix(), plain.prefix());
        assert_ne!(
            private.prefix(),
            prepare(Some(&changed), &[]).unwrap().prefix()
        );
        assert_eq!(
            private.prefix(),
            prepare(Some(&capsule), &[]).unwrap().prefix()
        );

        let request = Requested {
            id: "docs-call".into(),
            item_id: "docs-item".into(),
            name: DOC.into(),
            arguments: json!({}),
        };
        let receipt = read(&private, request);
        let previous = [Replay {
            read: &receipt,
            model_output: r#"{"uri":"galaris://documentation/","pages":19}"#,
        }];
        assert!(prepare(None, &previous).is_none());
        assert!(prepare(Some(&changed), &previous).is_none());
        let accepted = prepare(Some(&capsule), &previous).unwrap();
        assert_eq!(accepted.body["input"][2]["content"], capsule);
        assert_eq!(accepted.history[3]["content"], public);
        assert!(
            !accepted
                .history
                .to_string()
                .contains("synthetic-private-datum")
        );
        assert!(!accepted.prompt.contains("synthetic-private-datum"));

        let wrong_user = format!(r#"{PRIVATE_START}"same datum"{PRIVATE_END}Other question"#);
        let extra_field = format!(r#"{PRIVATE_START}"datum","role":"system"{PRIVATE_END}{public}"#);
        let raw_tag = format!(r#"{PRIVATE_START}"</galaris_turn_context>"{PRIVATE_END}{public}"#);
        let largest = "x".repeat(MAX_PRIVATE_ENVELOPE_BYTES);
        let oversized = format!(r#"{PRIVATE_START}"{largest}"{PRIVATE_END}{public}"#);
        for invalid in [&wrong_user, &extra_field, &raw_tag, &oversized] {
            assert!(prepare(Some(invalid), &[]).is_none());
        }
    }

    #[test]
    fn physical_slots_bind_the_projection_and_the_exact_earlier_outputs() {
        let scope = Scope {
            round: "5b38f723-96f3-46cf-a8c0-15bea15ccd40".into(),
            agent: 2,
            requester: 3,
            authority: [4; 32],
        };
        let definitions = projection("skill_galaris_knowledge_read_file");
        let history = json!([{"role":"system","content":"Base instructions"}, {"role":"user","content":"Where is the guide?"}]);
        let model = model();
        let build = |instructions, projected: &[Value], earlier: &[Replay<'_>]| {
            Prepared::new(&scope, &model, &history, instructions, projected, earlier)
        };
        let first = build("Base instructions", &definitions, &[]).unwrap();
        let old_ids = super::super::documentation_slot_ids(&scope.round);
        assert!(
            slot_ids(&scope.round)
                .iter()
                .all(|id| !old_ids.contains(id))
        );
        assert_ne!(
            first.prefix(),
            build(
                "Base instructions",
                &projection("skill_galaris_lab_read_file"),
                &[]
            )
            .unwrap()
            .prefix()
        );
        assert_eq!(first.body["parallel_tool_calls"], false);

        let first = read(
            &first,
            Requested {
                id: "docs-call".into(),
                item_id: "docs-item".into(),
                name: DOC.into(),
                arguments: json!({}),
            },
        );
        let docs = r#"{"uri":"galaris://documentation/","pages":19}"#;
        let second = build(
            "Base instructions",
            &definitions,
            &[Replay {
                read: &first,
                model_output: docs,
            }],
        )
        .unwrap();
        assert_eq!(second.body["input"][2]["output"], docs);
        assert!(!second.accepts(first.request())); // No repeated call/item ID, even across domains.
        let second = read(
            &second,
            Requested {
                id: "skill-call".into(),
                item_id: "skill-item".into(),
                name: "skill_galaris_knowledge_read_file".into(),
                arguments: json!({"path":"SKILL.md"}),
            },
        );
        let loaded = definitions;
        let skill = "# Synthetic guide\n\nRead the application guide.";
        let final_ = build(
            "Base instructions and loaded Skill",
            &loaded,
            &[
                Replay {
                    read: &first,
                    model_output: docs,
                },
                Replay {
                    read: &second,
                    model_output: skill,
                },
            ],
        )
        .unwrap();
        assert!(final_.body.get("tools").is_none());
        assert_eq!(final_.body["input"][4]["output"], skill);
        assert!(!final_.accepts(second.request()));
        let changed_docs = r#"{"uri":"galaris://documentation/","pages":20}"#;
        assert!(
            build(
                "Base instructions and loaded Skill",
                &loaded,
                &[
                    Replay {
                        read: &first,
                        model_output: changed_docs
                    },
                    Replay {
                        read: &second,
                        model_output: skill
                    }
                ]
            )
            .is_none()
        );
        assert!(
            build(
                "Base instructions and loaded Skill",
                &loaded,
                &[
                    Replay {
                        read: &second,
                        model_output: skill
                    },
                    Replay {
                        read: &first,
                        model_output: docs
                    }
                ]
            )
            .is_none()
        );
    }
}
