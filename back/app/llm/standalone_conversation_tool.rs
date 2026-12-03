//! Closed Conversation slots for one Enabled read or one local Task proposal.

use galaris_database::{Error, Row, Settings, query};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ClosedChat, DEADLINE, Model, PURPOSE, Slot, Tx, internal_contact_catalog};
use crate::{call_admission::reserve_standalone_conversation,
    conversation_admission::{ConversationAuthorizer, ConversationKind, ConversationScope},
    responses::GatewayFunction,
    standalone_responses::{Completed, Submission, openrouter, openrouter_documentation_read,
        openrouter_documentation_submission, plain_conversation_submission, plain_voice_anthropic_chat_submission}};

#[path = "standalone_conversation_tool_set.rs"]
pub mod tool_set;

/// Bound the whole read transcript to the provider that initially saw its
/// declaration. Store the resulting digest only inside the owner checkpoint.
pub fn model_witness(model: &Model) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(json!([model.id,model.code,model.name,model.provider_id,model.provider_name,
        model.base_url,model.encrypted_key,model.rates]).to_string()).into()
}

#[derive(Clone, Copy)]
pub enum SonnetReadTransport { Sse, Streamable }

impl SonnetReadTransport {
    pub fn checkpoint_version(self) -> &'static str { match self {
        Self::Sse => "standalone-chat-read/anthropic-sse-v1",
        Self::Streamable => "standalone-chat-read/anthropic-http-v1",
    }}
}

#[derive(Clone, Copy)]
pub enum Stage {
    Ask, Answer, TaskProposal, SonnetAsk(SonnetReadTransport), SonnetAnswer(SonnetReadTransport),
    SonnetSerialFirst, SonnetSerialSecond, SonnetSerialAnswer,
    DocumentationAsk, DocumentationAnswer,
    OpenRouterToolSet(tool_set::Step),
}

impl Stage {
    fn marker(self) -> &'static str { match self {
        Self::Ask => "standalone-chat-read/v1:ask:", Self::Answer => "standalone-chat-read/v1:answer:",
        Self::SonnetAsk(SonnetReadTransport::Sse) => "standalone-chat-read/anthropic-sse-v1:ask:",
        Self::SonnetAnswer(SonnetReadTransport::Sse) => "standalone-chat-read/anthropic-sse-v1:answer:",
        Self::SonnetAsk(SonnetReadTransport::Streamable) => "standalone-chat-read/anthropic-http-v1:ask:",
        Self::SonnetAnswer(SonnetReadTransport::Streamable) => "standalone-chat-read/anthropic-http-v1:answer:",
        Self::SonnetSerialFirst => "standalone-chat-read/anthropic-http-serial-v1:first:",
        Self::SonnetSerialSecond => "standalone-chat-read/anthropic-http-serial-v1:second:",
        Self::SonnetSerialAnswer => "standalone-chat-read/anthropic-http-serial-v1:answer:",
        Self::DocumentationAsk => "standalone-chat-read/openrouter-documentation-v1:ask:",
        Self::DocumentationAnswer => "standalone-chat-read/openrouter-documentation-v1:answer:",
        Self::OpenRouterToolSet(step) => step.marker(),
        Self::TaskProposal => "standalone-chat-task/v1:propose:",
    }}

    pub fn read(sonnet: Option<SonnetReadTransport>) -> (Self, Self) {
        sonnet.map_or((Self::Ask, Self::Answer), |transport| (Self::SonnetAsk(transport), Self::SonnetAnswer(transport)))
    }

    pub const SERIAL_READ: [Self; 3] = [Self::SonnetSerialFirst, Self::SonnetSerialSecond, Self::SonnetSerialAnswer];
    pub const DOCUMENTATION_READ: [Self; 2] = [Self::DocumentationAsk, Self::DocumentationAnswer];

    fn serial(self) -> bool { matches!(self, Self::SonnetSerialFirst | Self::SonnetSerialSecond | Self::SonnetSerialAnswer) }

    fn sonnet(self) -> bool { self.serial() || matches!(self, Self::SonnetAsk(_) | Self::SonnetAnswer(_)) }

    fn documentation(self) -> bool { matches!(self, Self::DocumentationAsk | Self::DocumentationAnswer) }

    fn openrouter(self) -> bool { self.documentation() || matches!(self, Self::OpenRouterToolSet(_)) }

    fn provider(self) -> &'static str {
        if self.sonnet() { "anthropic-api" } else if self.openrouter() { openrouter::CATALOG } else { "openai-api" }
    }

    pub fn asks_for_read(self) -> bool {
        matches!(self, Self::Ask | Self::SonnetAsk(_) | Self::SonnetSerialFirst | Self::SonnetSerialSecond | Self::DocumentationAsk)
    }

    fn request_limit(self) -> i64 { match self {
        Self::OpenRouterToolSet(_) => tool_set::REQUEST_LIMIT as i64,
        Self::TaskProposal => 1,
        _ if self.serial() => 3,
        _ => 2,
    }}

    fn tool_limit(self) -> i64 { match self {
        Self::OpenRouterToolSet(_) => tool_set::TOOL_CALL_LIMIT as i64,
        _ if self.serial() => 2,
        _ => 1,
    }}

    fn call_id(self, round: &str) -> String {
        use sha2::{Digest, Sha256};
        // Keep the original one physical slot per stage and round, even if a
        // different provider is configured later. The correlation is wire-specific.
        let marker = match self { Self::SonnetAsk(_) => Self::Ask, Self::SonnetAnswer(_) => Self::Answer, _ => self }.marker();
        let hash = format!("{:x}", Sha256::digest(format!("{marker}{round}").as_bytes()));
        format!("{}-{}-{}-{}-{}", &hash[..8], &hash[8..12], &hash[12..16], &hash[16..20], &hash[20..32])
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Requested {
    pub id: String,
    pub item_id: String,
    pub name: String,
    pub arguments: Value,
}

/// A completed physical slot, scoped to the requester and attempt by the
/// ledger reader. No authorization can be opened from free-form reply text.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskProposal {
    pub request: Requested,
    pub ledger_id: String,
    pub upstream_id: String,
    pub attempt_id: String,
    pub transcript_sha256: [u8;32],
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Requested {
    pub fn provider_items(&self, result: &Value, answer: Stage) -> [Value; 2] {
        if answer.sonnet() {
            return [json!({"role":"assistant", "content":null, "tool_calls":[{"id":self.id,"type":"function",
                "function":{"name":self.name,"arguments":self.arguments.to_string()}}]}),
                json!({"role":"tool","tool_call_id":self.id,"content":result.to_string()})];
        }
        [json!({"type":"function_call", "id":self.item_id, "call_id":self.id, "name":self.name,
            "arguments":self.arguments.to_string(), "status":"completed"}),
         json!({"type":"function_call_output", "call_id":self.id, "output":result.to_string()})]
    }
}

pub struct Accounting {
    pub cost: f64,
    pub usage: Value,
}

pub enum Receipt {
    Absent,
    Running,
    Text { text: String, prompt: String, instructions: String, accounting: Accounting },
    Read(Requested, Accounting),
    Task(TaskProposal, Accounting),
    Unusable,
}

pub async fn receipt(
    tx: &mut Tx<'_>, round: &str, agent: i32, requester: i32, model_id: i32, stage: Stage, name: &str,
) -> Result<Receipt, Error> {
    if matches!(stage, Stage::OpenRouterToolSet(_)) { return Ok(Receipt::Unusable); }
    receipt_with_history(tx, round, agent, requester, model_id, stage, name, None, None).await
}

pub async fn serial_read_receipt(
    tx: &mut Tx<'_>, round: &str, agent: i32, requester: i32, model_id: i32, stage: Stage, name: &str, history: &Value,
) -> Result<Receipt, Error> {
    if !stage.serial() { return Ok(Receipt::Unusable); }
    receipt_with_history(tx, round, agent, requester, model_id, stage, name, Some(history), None).await
}

pub async fn documentation_receipt(
    tx: &mut Tx<'_>, round: &str, agent: i32, requester: i32, model_id: i32, stage: Stage, history: &Value,
) -> Result<Receipt, Error> {
    if !stage.documentation() { return Ok(Receipt::Unusable); }
    receipt_with_history(tx, round, agent, requester, model_id, stage, openrouter_documentation_read::TOOL, Some(history), None).await
}

async fn receipt_with_history(
    tx: &mut Tx<'_>, round: &str, agent: i32, requester: i32, model_id: i32, stage: Stage, name: &str,
    history: Option<&Value>, projection: Option<&tool_set::Prepared>,
) -> Result<Receipt, Error> {
    let correlation = projection.map(|prepared| prepared.prefix());
    let rows = query(
        "SELECT c.status,c.response_text,c.upstream_request_id,c.cost,c.prompt,c.system_prompt,c.tool_calls,
                c.request_messages,a.id::text AS attempt_id,
                jsonb_build_object('requests',1,'input_tokens',c.input_tokens,'output_tokens',c.output_tokens,
                    'cache_read_tokens',c.cache_read_tokens,'cache_write_tokens',c.cache_write_tokens,
                    'reasoning_tokens',c.reasoning_tokens,'cost',c.cost,
                    'token_quality',CASE WHEN c.usage ?& array['input_tokens','output_tokens'] THEN 'exact' ELSE 'unknown' END,
                    'cost_quality',CASE c.usage#>>'{_galaris_cost,source}' WHEN 'provider' THEN 'exact'
                       WHEN 'pricing' THEN 'estimated' ELSE 'unknown' END) AS usage,
                coalesce(c.conversation_round_id=$1::text::uuid AND c.agent_run_id=$1::text::uuid AND c.agent_id=$2
                    AND c.requester_user_id=$3 AND c.purpose='conversation.text' AND c.provider_code=$8
                    AND (NOT $9 OR (c.requested_model='claude-sonnet-4-6' AND c.effective_model=c.requested_model
                        AND c.reasoning_effort='none' AND c.fallback_from_llm_id IS NULL))
                    AND (NOT $12 OR (c.requested_model=$13 AND c.effective_model=c.requested_model
                        AND c.reasoning_effort=$14 AND c.fallback_from_llm_id IS NULL))
                    AND c.llm_id=$4 AND to_jsonb(c.llm_id)=a.inference_admission->'model_id'
                    AND a.inference_admission->'request_limit'=to_jsonb($7::bigint)
                    AND a.inference_admission->'tool_call_limit'=to_jsonb($10::bigint)
                    AND ($11::jsonb IS NULL OR c.request_messages=$11::jsonb)
                    AND c.deleted_at IS NULL AND NOT c.is_subscription, false) AS bound
         FROM public.llm_calls c LEFT JOIN public.conversation_round_attempts a
           ON a.round_id=c.conversation_round_id AND c.correlation_ref=$5 || a.id::text
         WHERE c.id=$6::text::uuid FOR UPDATE OF c",
    ).bind(round).bind(agent).bind(requester).bind(model_id).bind(correlation.as_deref().unwrap_or(stage.marker())).bind(stage.call_id(round)).bind(stage.request_limit())
        .bind(stage.provider()).bind(stage.sonnet()).bind(stage.tool_limit()).bind(history)
        .bind(stage.openrouter()).bind(openrouter::MODEL).bind(openrouter::EFFORT)
        .fetch_optional(&mut **tx).await?;
    let Some(row) = rows else { return Ok(Receipt::Absent) };
    if !row.try_get::<bool, _>("bound")? { return Ok(Receipt::Unusable); }
    match row.try_get::<&str, _>("status")? {
        "running" => Ok(Receipt::Running),
        "completed" if row.try_get::<Option<&str>, _>("upstream_request_id")?.is_some_and(|id| !id.is_empty()) => {
            let accounting = Accounting { cost: row.try_get("cost")?, usage: row.try_get("usage")? };
            if stage.openrouter() && accounting.usage["token_quality"] != "exact" { return Ok(Receipt::Unusable); }
            let calls: Value = row.try_get("tool_calls")?;
            if let Some(prepared) = projection {
                let id: String = row.try_get("upstream_request_id")?;
                if GatewayFunction::identifier(&json!(id)).is_none() || !accounting.cost.is_finite() || accounting.cost < 0.0 {
                    return Ok(Receipt::Unusable);
                }
                if let Some([call]) = calls.as_array().map(Vec::as_slice) {
                    let text: String = row.try_get("response_text")?;
                    if !text.is_empty() || call["type"] != "function" || call["status"] != "requested" {
                        return Ok(Receipt::Unusable);
                    }
                    return Ok(serde_json::from_value(call.clone()).ok()
                        .filter(|request| prepared.accepts(request))
                        .map_or(Receipt::Unusable, |request| Receipt::Read(request, accounting)));
                }
            }
            match calls.as_array().map(Vec::as_slice) {
                Some([]) => {
                    let text: String = row.try_get("response_text")?;
                    if text.trim().is_empty() { return Ok(Receipt::Unusable); }
                    Ok(Receipt::Text { text, prompt: row.try_get("prompt")?, instructions: row.try_get("system_prompt")?, accounting })
                }
                Some([call]) if stage.asks_for_read() && call["name"] == name && call["type"] == "function"
                    && call["status"] == "requested" && GatewayFunction::identifier(&call["id"]).is_some()
                    && GatewayFunction::identifier(&call["item_id"]).is_some() && call["arguments"].is_object()
                    && (!stage.documentation() || call["arguments"] == json!({}))
                    && (!stage.sonnet() || (call["item_id"] == call["id"] && accounting.usage["token_quality"] == "exact")) => {
                    Ok(serde_json::from_value(call.clone()).map_or(Receipt::Unusable, |call| Receipt::Read(call, accounting)))
                }
                Some([call]) if matches!(stage, Stage::TaskProposal) && name == "task_run"
                    && call["name"] == name && call["type"] == "function" && call["status"] == "requested"
                    && GatewayFunction::identifier(&call["id"]).is_some()
                    && GatewayFunction::identifier(&call["item_id"]).is_some()
                    && call["arguments"].is_object() && accounting.usage["token_quality"] == "exact" => {
                    use sha2::{Digest, Sha256};
                    let Ok(request) = serde_json::from_value(call.clone()) else { return Ok(Receipt::Unusable); };
                    let upstream_id: String = row.try_get("upstream_request_id")?;
                    if GatewayFunction::identifier(&json!(upstream_id)).is_none() { return Ok(Receipt::Unusable); }
                    let transcript: Value = row.try_get("request_messages")?;
                    let (Some(input_tokens), Some(output_tokens)) = (accounting.usage["input_tokens"].as_u64(),
                        accounting.usage["output_tokens"].as_u64()) else { return Ok(Receipt::Unusable); };
                    Ok(Receipt::Task(TaskProposal { request, ledger_id: stage.call_id(round), upstream_id,
                        attempt_id: row.try_get("attempt_id")?, transcript_sha256: Sha256::digest(transcript.to_string()).into(),
                        input_tokens, output_tokens }, accounting))
                }
                _ => Ok(Receipt::Unusable),
            }
        }
        _ => Ok(Receipt::Unusable),
    }
}

pub async fn task_has_foreign_calls(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    galaris_database::query_scalar(
        "SELECT EXISTS (SELECT FROM public.llm_calls WHERE (conversation_round_id=$1::text::uuid OR id=$1::text::uuid)
            AND id<>$2::text::uuid)",
    ).bind(round).bind(Stage::TaskProposal.call_id(round)).fetch_one(&mut **tx).await
}

/// No other call, legacy or otherwise, may be mixed into these two slots.
pub async fn has_foreign_calls(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    galaris_database::query_scalar(
        "SELECT EXISTS (SELECT FROM public.llm_calls WHERE (conversation_round_id=$1::text::uuid OR id=$1::text::uuid)
            AND id NOT IN ($2::text::uuid,$3::text::uuid))",
    ).bind(round).bind(Stage::Ask.call_id(round)).bind(Stage::Answer.call_id(round)).fetch_one(&mut **tx).await
}

pub async fn has_foreign_serial_read_calls(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    let [first, second, answer] = Stage::SERIAL_READ;
    galaris_database::query_scalar(
        "SELECT EXISTS (SELECT FROM public.llm_calls WHERE (conversation_round_id=$1::text::uuid OR id=$1::text::uuid)
            AND id NOT IN ($2::text::uuid,$3::text::uuid,$4::text::uuid))",
    ).bind(round).bind(first.call_id(round)).bind(second.call_id(round)).bind(answer.call_id(round))
        .fetch_one(&mut **tx).await
}

pub async fn has_foreign_documentation_calls(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    let [ask, answer] = documentation_slot_ids(round);
    galaris_database::query_scalar(
        "SELECT EXISTS (SELECT FROM public.llm_calls WHERE (conversation_round_id=$1::text::uuid OR id=$1::text::uuid)
            AND id NOT IN ($2::text::uuid,$3::text::uuid))",
    ).bind(round).bind(ask).bind(answer).fetch_one(&mut **tx).await
}

pub fn documentation_slot_ids(round: &str) -> [String; 2] {
    Stage::DOCUMENTATION_READ.map(|stage| stage.call_id(round))
}

pub async fn reserve<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, model: Model, key: &str, history: Value, prompt: &str, instructions: &str,
    stage: Stage, definition: Option<&Value>,
) -> Result<Result<Submission, String>, Error> {
    if matches!(stage, Stage::OpenRouterToolSet(_)) { return Ok(Err("missing bound local tool projection".into())); }
    let submission = match (stage.sonnet(), stage.documentation(), model.closed_chat()) {
        (true, false, Some(ClosedChat::Anthropic)) => plain_voice_anthropic_chat_submission(
            &model.base_url, model.name.clone(), key, history.clone(), model.rates, DEADLINE,
        ),
        (false, true, Some(ClosedChat::OpenRouter)) => openrouter_documentation_submission(
            &model.base_url, &model.name, key, &history, instructions, matches!(stage, Stage::DocumentationAnswer), model.rates, DEADLINE,
        ),
        (false, false, None) => plain_conversation_submission(
            &model.base_url, model.name.clone(), key, history.clone(), model.rates, DEADLINE,
        ),
        _ => return Ok(Err("invalid Conversation read provider".into())),
    };
    let Some(submission) = submission else { return Ok(Err("invalid provider API credential".into())); };
    let submission = match (stage, definition) {
        (Stage::TaskProposal, Some(definition)) if definition["name"] != "task_run" => {
            return Ok(Err("invalid Conversation Task declaration".into()));
        }
        (Stage::Ask | Stage::TaskProposal, Some(definition)) => match submission.with_conversation_tool(definition) {
            Some(submission) => submission,
            None => return Ok(Err("invalid Conversation read declaration".into())),
        },
        (Stage::SonnetAsk(_) | Stage::SonnetSerialFirst | Stage::SonnetSerialSecond, Some(definition)) => match submission.with_anthropic_conversation_read(definition) {
            Some(submission) => submission,
            None => return Ok(Err("invalid Sonnet Conversation read declaration".into())),
        },
        (Stage::DocumentationAsk, Some(definition)) if definition["name"] == openrouter_documentation_read::TOOL
            && definition["inputSchema"]["properties"] == json!({}) => match submission.with_conversation_tool(definition) {
                Some(submission) => submission,
                None => return Ok(Err("invalid Documentation tool declaration".into())),
            },
        (Stage::Answer | Stage::SonnetAnswer(_) | Stage::SonnetSerialAnswer | Stage::DocumentationAnswer, None) => submission,
        _ => return Ok(Err("invalid Conversation read stage".into())),
    };
    reserve_bound::<C>(tx, slot, model, history, prompt, instructions, stage, submission, stage.marker()).await
}

async fn reserve_bound<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, model: Model, history: Value, prompt: &str, instructions: &str,
    stage: Stage, submission: Submission, correlation: &str,
) -> Result<Result<Submission, String>, Error> {
    let limit = stage.request_limit();
    let scope = ConversationScope { attempt_id:slot.attempt.into(), model_id:model.id, model_code:model.code,
        reasoning_effort:None, request_limit:Some(limit), effective_limit:limit, contact_catalog:Some(internal_contact_catalog()),
        kind:ConversationKind::Round { audio:false, driver_code:"internal".into() } };
    let outcome = reserve_standalone_conversation::<C>(tx, stage.call_id(slot.round), model.provider_id, scope, json!({
        "agent_id":slot.agent,"agent_run_id":slot.round,"conversation_round_id":slot.round,"llm_id":model.id,
        "purpose":PURPOSE,"provider_code":stage.provider(),"provider_name":model.provider_name,
        "requested_model":model.name,"effective_model":model.name,"prompt":prompt,"system_prompt":instructions,
        "reasoning_effort":submission.applied_reasoning_effort(),
        "request_messages":history,"correlation_ref":format!("{correlation}{}", slot.attempt),
        "stream":true,"is_subscription":false,
    })).await?;
    if outcome["state"] == "admitted" { Ok(Ok(submission)) }
    else { Ok(Err(outcome["state"].as_str().unwrap_or("provider_denied").into())) }
}

pub async fn record(tx: &mut Tx<'_>, settings: &Settings, round: &str, stage: Stage, outcome: Completed) -> Result<(), String> {
    if matches!(stage, Stage::OpenRouterToolSet(_)) { return Err("missing bound local tool receipt".into()); }
    outcome.record_conversation(tx, settings, stage.call_id(round)).await
}
