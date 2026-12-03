//! Two closed slots on the same Conversation ledger for a single read turn.

use galaris_database::{Error, Row, Settings, query};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{DEADLINE, Model, PURPOSE, Slot, Tx, internal_contact_catalog};
use crate::{call_admission::reserve_standalone_conversation,
    conversation_admission::{ConversationAuthorizer, ConversationKind, ConversationScope},
    responses::GatewayFunction,
    standalone_responses::{Completed, Submission, plain_conversation_submission}};

/// Bound the whole read transcript to the provider that initially saw its
/// declaration. Store the resulting digest only inside the owner checkpoint.
pub fn model_witness(model: &Model) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(json!([model.id,model.code,model.name,model.provider_id,model.provider_name,
        model.base_url,model.encrypted_key,model.rates]).to_string()).into()
}

#[derive(Clone, Copy)]
pub enum Stage { Ask, Answer }

impl Stage {
    fn marker(self) -> &'static str { match self {
        Self::Ask => "standalone-chat-read/v1:ask:", Self::Answer => "standalone-chat-read/v1:answer:",
    }}

    fn call_id(self, round: &str) -> String {
        use sha2::{Digest, Sha256};
        let hash = format!("{:x}", Sha256::digest(format!("{}{round}", self.marker()).as_bytes()));
        format!("{}-{}-{}-{}-{}", &hash[..8], &hash[8..12], &hash[12..16], &hash[16..20], &hash[20..32])
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct Requested {
    pub id: String,
    pub item_id: String,
    pub name: String,
    pub arguments: Value,
}

impl Requested {
    pub fn provider_items(&self, result: &Value) -> [Value; 2] {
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
    Unusable,
}

pub async fn receipt(
    tx: &mut Tx<'_>, round: &str, agent: i32, requester: i32, model_id: i32, stage: Stage, name: &str,
) -> Result<Receipt, Error> {
    let rows = query(
        "SELECT c.status,c.response_text,c.upstream_request_id,c.cost,c.prompt,c.system_prompt,c.tool_calls,
                jsonb_build_object('requests',1,'input_tokens',c.input_tokens,'output_tokens',c.output_tokens,
                    'cache_read_tokens',c.cache_read_tokens,'cache_write_tokens',c.cache_write_tokens,
                    'reasoning_tokens',c.reasoning_tokens,'cost',c.cost,
                    'token_quality',CASE WHEN c.usage ?& array['input_tokens','output_tokens'] THEN 'exact' ELSE 'unknown' END,
                    'cost_quality',CASE c.usage#>>'{_galaris_cost,source}' WHEN 'provider' THEN 'exact'
                       WHEN 'pricing' THEN 'estimated' ELSE 'unknown' END) AS usage,
                coalesce(c.conversation_round_id=$1::text::uuid AND c.agent_run_id=$1::text::uuid AND c.agent_id=$2
                    AND c.requester_user_id=$3 AND c.purpose='conversation.text' AND c.provider_code='openai-api'
                    AND c.llm_id=$4 AND to_jsonb(c.llm_id)=a.inference_admission->'model_id'
                    AND a.inference_admission->'request_limit'='2'::jsonb AND a.inference_admission->'tool_call_limit'='1'::jsonb
                    AND c.deleted_at IS NULL AND NOT c.is_subscription, false) AS bound
         FROM public.llm_calls c LEFT JOIN public.conversation_round_attempts a
           ON a.round_id=c.conversation_round_id AND c.correlation_ref=$5 || a.id::text
         WHERE c.id=$6::text::uuid FOR UPDATE OF c",
    ).bind(round).bind(agent).bind(requester).bind(model_id).bind(stage.marker()).bind(stage.call_id(round))
        .fetch_optional(&mut **tx).await?;
    let Some(row) = rows else { return Ok(Receipt::Absent) };
    if !row.try_get::<bool, _>("bound")? { return Ok(Receipt::Unusable); }
    match row.try_get::<&str, _>("status")? {
        "running" => Ok(Receipt::Running),
        "completed" if row.try_get::<Option<&str>, _>("upstream_request_id")?.is_some_and(|id| !id.is_empty()) => {
            let accounting = Accounting { cost: row.try_get("cost")?, usage: row.try_get("usage")? };
            let calls: Value = row.try_get("tool_calls")?;
            match calls.as_array().map(Vec::as_slice) {
                Some([]) => {
                    let text: String = row.try_get("response_text")?;
                    if text.trim().is_empty() { return Ok(Receipt::Unusable); }
                    Ok(Receipt::Text { text, prompt: row.try_get("prompt")?, instructions: row.try_get("system_prompt")?, accounting })
                }
                Some([call]) if matches!(stage, Stage::Ask) && call["name"] == name && call["type"] == "function"
                    && call["status"] == "requested" && GatewayFunction::identifier(&call["id"]).is_some()
                    && GatewayFunction::identifier(&call["item_id"]).is_some() && call["arguments"].is_object() => {
                    Ok(serde_json::from_value(call.clone()).map_or(Receipt::Unusable, |call| Receipt::Read(call, accounting)))
                }
                _ => Ok(Receipt::Unusable),
            }
        }
        _ => Ok(Receipt::Unusable),
    }
}

/// No other call, legacy or otherwise, may be mixed into these two slots.
pub async fn has_foreign_calls(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    galaris_database::query_scalar(
        "SELECT EXISTS (SELECT FROM public.llm_calls WHERE (conversation_round_id=$1::text::uuid OR id=$1::text::uuid)
            AND id NOT IN ($2::text::uuid,$3::text::uuid))",
    ).bind(round).bind(Stage::Ask.call_id(round)).bind(Stage::Answer.call_id(round)).fetch_one(&mut **tx).await
}

pub async fn reserve<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: Slot<'_>, model: Model, key: &str, history: Value, prompt: &str, instructions: &str,
    stage: Stage, definition: Option<&Value>,
) -> Result<Result<Submission, String>, Error> {
    let Some(submission) = plain_conversation_submission(
        &model.base_url, model.name.clone(), key, history.clone(), model.rates, DEADLINE,
    ) else { return Ok(Err("invalid provider API credential".into())); };
    let submission = match (stage, definition) {
        (Stage::Ask, Some(definition)) => match submission.with_conversation_tool(definition) {
            Some(submission) => submission,
            None => return Ok(Err("invalid Conversation read declaration".into())),
        },
        (Stage::Answer, None) => submission,
        _ => return Ok(Err("invalid Conversation read stage".into())),
    };
    let scope = ConversationScope { attempt_id:slot.attempt.into(), model_id:model.id, model_code:model.code,
        reasoning_effort:None, request_limit:Some(2), effective_limit:2, contact_catalog:Some(internal_contact_catalog()),
        kind:ConversationKind::Round { audio:false, driver_code:"internal".into() } };
    let outcome = reserve_standalone_conversation::<C>(tx, stage.call_id(slot.round), model.provider_id, scope, json!({
        "agent_id":slot.agent,"agent_run_id":slot.round,"conversation_round_id":slot.round,"llm_id":model.id,
        "purpose":PURPOSE,"provider_code":"openai-api","provider_name":model.provider_name,
        "requested_model":model.name,"effective_model":model.name,"prompt":prompt,"system_prompt":instructions,
        "request_messages":history,"correlation_ref":format!("{}{}", stage.marker(), slot.attempt),
        "stream":true,"is_subscription":false,
    })).await?;
    if outcome["state"] == "admitted" { Ok(Ok(submission)) }
    else { Ok(Err(outcome["state"].as_str().unwrap_or("provider_denied").into())) }
}

pub async fn record(tx: &mut Tx<'_>, settings: &Settings, round: &str, stage: Stage, outcome: Completed) -> Result<(), String> {
    outcome.record_conversation(tx, settings, stage.call_id(round)).await
}
