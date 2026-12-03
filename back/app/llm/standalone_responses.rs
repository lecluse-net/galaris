//! A single tool-free provider slot for the standalone Task worker.

#[path = "standalone_deep.rs"]
pub mod deep;

use std::time::Duration;

use galaris_database::{Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use reqwest::{Client, Url, header, redirect::Policy};
use serde_json::{Value, json};

use crate::{
    call_admission::{TaskAuthorizer, reserve_standalone_task},
    call_lifecycle::{Candidate, FailureWriter, Trace, settle_standalone_call, settle_standalone_task},
    conversation_admission::ConversationAuthorizer,
    responses::{GatewayFunction, complete_serial_tool_sse, complete_standalone_reasoning_sse, complete_tool_free_sse},
    standalone_anthropic, standalone_chat, standalone_gemini,
    text_wire::standalone_openai_body,
};

type Tx<'a> = Transaction<'a, Postgres>;
const SOURCE: &str = "standalone-task/v1";
const PURPOSE: &str = "agent.exec";
const LIMIT: usize = 1024 * 1024;

pub struct Model {
    pub id: i32,
    pub code: String,
    pub name: String,
    pub profile_id: i32,
    pub reasoning_effort: Option<String>,
    provider: i32,
    provider_name: String,
    endpoint: String,
    wire: Wire,
    pub encrypted_key: String,
    rates: [Option<f64>; 3],
}

#[derive(Clone, Copy)]
enum Wire {
    OpenAiResponses,
    OpenAiReasoning,
    DeepSeekChat,
    AnthropicMessages,
    GeminiChat,
}

impl Wire {
    fn catalog(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning => "openai-api",
            Self::DeepSeekChat => standalone_chat::CATALOG,
            Self::AnthropicMessages => standalone_anthropic::CATALOG,
            Self::GeminiChat => standalone_gemini::CATALOG,
        }
    }

    fn host(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning => "api.openai.com",
            Self::DeepSeekChat => standalone_chat::HOST,
            Self::AnthropicMessages => standalone_anthropic::HOST,
            Self::GeminiChat => standalone_gemini::HOST,
        }
    }

    fn base_path(self) -> &'static str {
        match self {
            Self::GeminiChat => standalone_gemini::BASE_PATH,
            _ => "/v1",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning => "/responses",
            Self::DeepSeekChat => standalone_chat::PATH,
            Self::AnthropicMessages => standalone_anthropic::PATH,
            Self::GeminiChat => standalone_gemini::PATH,
        }
    }

    fn messages(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning => "input",
            Self::DeepSeekChat | Self::AnthropicMessages | Self::GeminiChat => "messages",
        }
    }

    fn finish_reason(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning => "completed",
            Self::DeepSeekChat | Self::GeminiChat => "stop",
            Self::AnthropicMessages => "end_turn",
        }
    }
}

fn endpoint(base: &str, wire: Wire) -> Option<String> {
    let url = Url::parse(base).ok()?;
    if !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some()
        || url.path().trim_end_matches('/') != wire.base_path()
    {
        return None;
    }
    let official = url.scheme() == "https"
        && url.host_str() == Some(wire.host()) && url.port().is_none();
    let local = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    (official || local).then(|| format!("{}{}", url.as_str().trim_end_matches('/'), wire.path()))
}

/// Resolve the existing standard model of an explicit or instance-default profile.
/// Lock the provider with the same mode as physical admission (avoids a lock upgrade).
pub async fn model(tx: &mut Tx<'_>, explicit_profile: Option<i32>, lock: bool) -> Result<Option<Model>, Error> {
    let profile = if let Some(id) = explicit_profile { Some(id) } else {
        query_scalar::<_, String>(if lock {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL FOR SHARE"
        } else {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL"
        })
            .bind(crate::dbadmin::CURRENT_PARAM).fetch_optional(&mut **tx).await?
            .and_then(|value| value.parse::<i32>().ok())
    };
    let Some(profile) = profile else { return Ok(None) };
    let sql = format!(
        "SELECT l.id, l.code, l.llm_name, l.cost_per_input_token, l.cost_per_cached_input_token,
                l.cost_per_output_token, p.id AS provider, p.name, p.base_url, p.api_key,
                p.catalog_code, f.text_standard_reasoning_effort
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_standard_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND l.deleted_at IS NULL
            AND l.resource_type='model' AND l.primary_capability='chat' AND NOT l.is_subscription
            AND l.input_text AND l.output_text
            AND p.catalog_code IN ('openai-api','deepseek','anthropic-api','gemini') AND p.provider_type='openai_compatible'
            AND p.is_active AND p.deleted_at IS NULL AND p.user_id IS NULL
            AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb
            AND p.api_key IS NOT NULL {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    );
    let row = query(&sql).bind(profile).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.try_get("llm_name")?;
    let effort: Option<&str> = row.try_get("text_standard_reasoning_effort")?;
    let wire = match row.try_get::<&str, _>("catalog_code")? {
        "openai-api"
            if ["gpt-4o", "gpt-4.1"].iter().any(|family| name == *family
                || name.strip_prefix(family).is_some_and(|suffix| suffix.starts_with('-')))
                && !crate::openai_profile::profile(&name, false).supports_reasoning =>
            Wire::OpenAiResponses,
        "openai-api" if effort.is_some_and(|effort| crate::openai_profile::standalone_reasoning(&name, effort)) =>
            Wire::OpenAiReasoning,
        standalone_chat::CATALOG if standalone_chat::qualified(&name, effort) =>
            Wire::DeepSeekChat,
        standalone_anthropic::CATALOG if explicit_profile == Some(profile) && standalone_anthropic::qualified(&name, effort) =>
            Wire::AnthropicMessages,
        standalone_gemini::CATALOG if explicit_profile == Some(profile) && standalone_gemini::qualified(&name, effort) =>
            Wire::GeminiChat,
        _ => return Ok(None),
    };
    let reasoning_effort = match wire {
        Wire::OpenAiReasoning | Wire::GeminiChat => effort.map(str::to_owned),
        Wire::DeepSeekChat => effort.filter(|effort| *effort != "none").map(str::to_owned),
        Wire::OpenAiResponses | Wire::AnthropicMessages => None,
    };
    let Some(endpoint) = endpoint(row.try_get("base_url")?, wire) else { return Ok(None) };
    Ok(Some(Model {
        id: row.try_get("id")?,
        code: row.try_get("code")?,
        name,
        profile_id: profile,
        reasoning_effort,
        provider: row.try_get("provider")?,
        provider_name: row.try_get("name")?,
        endpoint,
        wire,
        encrypted_key: row.try_get("api_key")?,
        rates: [row.try_get("cost_per_input_token")?, row.try_get("cost_per_cached_input_token")?,
                row.try_get("cost_per_output_token")?],
    }))
}

pub struct Slot<'a> {
    pub run: &'a str,
    pub task: &'a str,
    pub attempt: &'a str,
    pub agent: i32,
}

/// Each tool-free PLAN stage owns a different call purpose and an exact
/// execution-attempt receipt. The ordinary standalone EXEC path is unchanged.
#[derive(Clone, Copy)]
pub enum PlanStage {
    Planner,
    Leaf,
    Summary,
}

impl PlanStage {
    fn purpose(self) -> &'static str {
        match self {
            Self::Planner => "agent.plan",
            Self::Leaf => PURPOSE,
            Self::Summary => "agent.plan.synthesis",
        }
    }

    fn witness(self) -> &'static str {
        match self {
            Self::Planner => "planner",
            Self::Leaf => "leaf",
            Self::Summary => "summary",
        }
    }
}

pub fn supports_plain_plan(model: &Model) -> bool {
    matches!(model.wire, Wire::OpenAiResponses) && model.reasoning_effort.is_none()
}

pub enum State {
    Unsubmitted,
    Running,
    Ambiguous,
    Interrupted { cost: f64 },
    Paused { cost: f64 },
    Failed { cost: f64 },
    Complete { text: String, cost: f64, usage: Value },
}

pub async fn occupied(tx: &mut Tx<'_>, run: &str) -> Result<bool, Error> {
    query_scalar("SELECT EXISTS (SELECT 1 FROM public.llm_calls WHERE id=$1::text::uuid)")
        .bind(run).fetch_one(&mut **tx).await
}

/// The slot UUID is also its one permitted physical call UUID. All provenance
/// is checked again. An occupied but mismatched slot fails closed.
pub async fn receipt(tx: &mut Tx<'_>, slot: &Slot<'_>, model: i32) -> Result<State, Error> {
    slot_receipt(tx, slot, model, None).await
}

pub async fn plan_stage_receipt(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: i32, stage: PlanStage,
) -> Result<State, Error> {
    slot_receipt(tx, slot, model, Some(stage)).await
}

async fn slot_receipt(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: i32, stage: Option<PlanStage>,
) -> Result<State, Error> {
    let row = query(
        "SELECT c.status, c.response_text, c.upstream_request_id, c.cost, c.finish_reason,
                jsonb_build_object(
                  'input_tokens', c.input_tokens, 'output_tokens', c.output_tokens,
                  'cache_read_tokens', c.cache_read_tokens, 'cache_write_tokens', c.cache_write_tokens,
                  'reasoning_tokens', c.reasoning_tokens, 'requests', 1, 'cost', c.cost,
                  'token_quality',
                    CASE WHEN c.usage ?& array['input_tokens','output_tokens'] THEN 'exact' ELSE 'unknown' END,
                  'cost_quality', CASE c.usage#>>'{_galaris_cost,source}'
                    WHEN 'provider' THEN 'exact' WHEN 'pricing' THEN 'estimated' ELSE 'unknown' END
                ) AS usage, coalesce(
              c.task_id=$2::text::uuid AND c.agent_run_id=$1::text::uuid
              AND c.agent_id=$3 AND c.llm_id=$4 AND c.purpose=$5
              AND c.correlation_ref=$6 AND c.deleted_at IS NULL
              AND NOT c.is_subscription AND a.task_id=c.task_id
              AND a.data->'agent_run'->>'request_run_id'=$1
              AND c.reasoning_effort IS NOT DISTINCT FROM (a.data->'agent_run'->>'reasoning_effort')
              AND a.data->'agent_run'->>'task_admission'=$6
              AND ($8::text IS NULL OR (a.id=$7::text::uuid
                    AND a.data->'agent_run'->>'standalone_plan_stage'=$8)), false) AS bound
           FROM public.llm_calls c LEFT JOIN public.task_attempts a ON a.id=c.task_attempt_id
          WHERE c.id=$1::text::uuid FOR UPDATE OF c",
    ).bind(slot.run).bind(slot.task).bind(slot.agent).bind(model)
        .bind(stage.map_or(PURPOSE, PlanStage::purpose)).bind(SOURCE)
        .bind(slot.attempt).bind(stage.map(PlanStage::witness))
        .fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(State::Unsubmitted) };
    if !row.try_get::<bool, _>("bound")? {
        return Err(Error::Protocol("unbound standalone Task provider slot".into()));
    }
    let cost: f64 = row.try_get("cost")?;
    match row.try_get::<&str, _>("status")? {
        "completed" => {
            let text: String = row.try_get("response_text")?;
            if !text.trim().is_empty()
                && row.try_get::<Option<&str>, _>("upstream_request_id")?.is_some_and(|id| !id.is_empty())
            {
                return Ok(State::Complete { text, cost, usage: row.try_get("usage")? });
            }
            Ok(State::Ambiguous)
        }
        "running" => Ok(State::Running),
        "cancelled" if row.try_get::<Option<&str>, _>("finish_reason")? == Some("manual_call_recovery") =>
            Ok(State::Interrupted { cost }),
        "cancelled" if row.try_get::<Option<&str>, _>("finish_reason")? == Some("task_pause") =>
            Ok(State::Paused { cost }),
        "cancelled" if stage.is_some()
            && row.try_get::<Option<&str>, _>("finish_reason")? == Some("task_plan_lease_ended") =>
            Ok(State::Interrupted { cost }),
        "failed" | "error" => Ok(State::Failed { cost }),
        _ => Ok(State::Ambiguous),
    }
}

pub struct Submission {
    endpoint: String,
    authorization: header::HeaderValue,
    body: Value,
    wire: Wire,
    reasoning_effort: Option<String>,
    model: String,
    rates: [Option<f64>; 3],
    deadline: Duration,
}

pub(crate) fn plain_conversation_submission(
    base: &str, name: String, key: &str, input: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    let wire = Wire::OpenAiResponses;
    let endpoint = endpoint(base, wire)?;
    if key.is_empty() { return None; }
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    let body = json!({"model":name, "input":input, "stream":true, "store":false});
    Some(Submission {
        endpoint, authorization, body, wire, reasoning_effort: None, model: name, rates, deadline,
    })
}

pub(crate) fn qualified_plain_openai(base: &str, name: &str, effort: Option<&str>) -> bool {
    matches!(effort, None | Some("none")) && endpoint(base, Wire::OpenAiResponses).is_some()
        && ["gpt-4o", "gpt-4.1"].iter().any(|family| name == *family
            || name.strip_prefix(family).is_some_and(|suffix| suffix.starts_with('-')))
        && !crate::openai_profile::profile(name, false).supports_reasoning
}

/// Browser Voice uses the existing direct Task Chat codec in its qualified
/// non-thinking mode, preserving the completed public conversation history.
pub(crate) fn qualified_voice_deepseek(base: &str, name: &str, effort: Option<&str>) -> bool {
    effort == Some("none") && standalone_chat::qualified(name, effort)
        && endpoint(base, Wire::DeepSeekChat).is_some()
}

pub(crate) fn plain_voice_deepseek_submission(
    base: &str, name: String, key: &str, messages: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    if key.is_empty() || !qualified_voice_deepseek(base, &name, Some("none")) { return None; }
    let wire = Wire::DeepSeekChat;
    let endpoint = endpoint(base, wire)?;
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    let mut body = standalone_chat::body(name.clone(), String::new(), String::new(), None);
    body["messages"] = messages;
    Some(Submission {
        endpoint, authorization, body, wire, reasoning_effort: None, model: name, rates, deadline,
    })
}

pub async fn reserve<A: TaskAuthorizer, C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: Model, key: String, prompt: String,
    instructions: String, deadline: Duration,
) -> Result<Result<Submission, String>, Error> {
    reserve_slot::<A, C>(tx, slot, model, key, prompt, instructions, deadline, None).await
}

pub async fn reserve_plan_stage<A: TaskAuthorizer, C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: Model, key: String, prompt: String,
    instructions: String, deadline: Duration, stage: PlanStage,
) -> Result<Result<Submission, String>, Error> {
    if !supports_plain_plan(&model) {
        return Ok(Err("the model cannot run a plain standalone PLAN stage".into()));
    }
    reserve_slot::<A, C>(tx, slot, model, key, prompt, instructions, deadline, Some(stage)).await
}

async fn reserve_slot<A: TaskAuthorizer, C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: Model, key: String, prompt: String,
    instructions: String, deadline: Duration, stage: Option<PlanStage>,
) -> Result<Result<Submission, String>, Error> {
    if key.is_empty() {
        return Ok(Err("invalid provider API credential".into()));
    }
    let wire = model.wire;
    let credential = match wire {
        Wire::AnthropicMessages => key,
        _ => format!("Bearer {key}"),
    };
    let Ok(mut authorization) = header::HeaderValue::from_str(&credential) else {
        return Ok(Err("invalid provider API credential".into()));
    };
    authorization.set_sensitive(true);
    let effort = model.reasoning_effort.as_deref();
    let body = match wire {
        Wire::OpenAiResponses | Wire::OpenAiReasoning =>
            standalone_openai_body(model.name.clone(), prompt.clone(), instructions.clone(), effort),
        Wire::DeepSeekChat => standalone_chat::body(model.name.clone(), prompt.clone(), instructions.clone(), effort),
        Wire::AnthropicMessages => standalone_anthropic::body(model.name.clone(), prompt.clone(), instructions.clone()),
        Wire::GeminiChat => standalone_gemini::body(model.name.clone(), prompt.clone(), instructions.clone()),
    };
    let outcome = reserve_standalone_task::<A,C>(
        tx, slot.run.to_owned(), model.provider, model.id, model.code, model.reasoning_effort.clone(),
        json!({
            "task_id": slot.task, "task_attempt_id": slot.attempt, "agent_id": slot.agent,
            "agent_run_id": slot.run, "llm_id": model.id, "purpose": stage.map_or(PURPOSE, PlanStage::purpose),
            "provider_code": wire.catalog(), "provider_name": model.provider_name,
            "requested_model": model.name, "effective_model": model.name,
            "reasoning_effort": effort,
            "prompt": prompt, "system_prompt": instructions, "request_messages": body[wire.messages()],
            "correlation_ref": SOURCE, "stream": true, "is_subscription": false,
        }),
    ).await?;
    if outcome["state"] != "admitted" {
        return Ok(Err(outcome["state"].as_str().unwrap_or("provider_denied").to_owned()));
    }
    Ok(Ok(Submission { endpoint: model.endpoint, authorization, body, wire, reasoning_effort: model.reasoning_effort,
        model: model.name, rates: model.rates, deadline }))
}

pub struct Completed(Trace, Option<Candidate>, bool);
type ReceiptDecoder = fn(&[u8]) -> Result<(String, Value), &'static str>;

impl Submission {
    pub(crate) fn with_conversation_tool(mut self, definition: &Value) -> Option<Self> {
        let name = GatewayFunction::name(&definition["name"])?;
        let description = definition["description"].as_str()?;
        if definition["inputSchema"]["type"] != "object" || description.contains('\0') { return None; }
        self.body["tools"] = json!([{"type":"function","name":name,"description":description,
            "parameters":definition["inputSchema"],"strict":false}]);
        self.body["parallel_tool_calls"] = json!(false);
        Some(self)
    }

    /// Dropping the future drops this request's own HTTP/1 connection, including
    /// a response still waiting for its headers. There is no detached reader
    /// or shared/reusable connection. This does not certify remote cancellation.
    async fn receive(&self, decode: Option<ReceiptDecoder>) -> Result<(String, Value), &'static str> {
        let client = Client::builder()
            .http1_only()
            .pool_max_idle_per_host(0)
            .redirect(Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(self.deadline)
            .retry(reqwest::retry::never())
            .build().map_err(|_| "could not initialize standalone Responses client")?;
        let request = client.post(&self.endpoint)
            .header(header::CONNECTION, "close")
            .header(header::ACCEPT, "text/event-stream");
        let request = match self.wire {
            Wire::AnthropicMessages => request.header("x-api-key", self.authorization.clone())
                .header("anthropic-version", standalone_anthropic::VERSION),
            _ => request.header(header::AUTHORIZATION, self.authorization.clone()),
        };
        let mut response = request.json(&self.body)
            .send().await.map_err(|_| "standalone Responses request failed")?;
        if !response.status().is_success()
            || !response.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok())
                .and_then(|value| value.split(';').next())
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("text/event-stream"))
        {
            return Err("provider did not accept the standalone Responses stream");
        }
        let mut stream = Vec::new();
        while let Some(data) = response.chunk().await.map_err(|_| "standalone Responses stream failed")? {
            if data.len() > LIMIT.saturating_sub(stream.len()) {
                return Err("standalone Responses stream exceeded its bound");
            }
            stream.extend_from_slice(&data);
        }
        if let Some(decode) = decode {
            return decode(&stream);
        }
        match self.wire {
            Wire::OpenAiResponses => match self.body["tools"][0]["name"].as_str() {
                Some(tool) => complete_serial_tool_sse(&stream, tool),
                None => complete_tool_free_sse(&stream),
            },
            Wire::OpenAiReasoning => complete_standalone_reasoning_sse(&stream,
                self.reasoning_effort.as_deref().ok_or("missing admitted Responses effort")?),
            Wire::DeepSeekChat => standalone_chat::receipt(&stream, self.reasoning_effort.is_some()),
            Wire::AnthropicMessages => standalone_anthropic::receipt(&stream),
            Wire::GeminiChat => standalone_gemini::receipt(&stream),
        }
    }

    /// Called only after the physical reservation commits. Requests never retry.
    pub async fn send(self) -> Completed {
        self.send_with_decoder(None).await
    }

    async fn send_with_decoder(self, decode: Option<ReceiptDecoder>) -> Completed {
        let response = self.receive(decode).await;
        let mut trace = Trace {
            response_text: String::new(), reasoning: String::new(), tool_calls: Vec::new(),
            finish_reason: None, upstream_request_id: None, first_token_at: None,
            raw_response: None, error: None, effective_model: Some(self.model),
        };
        let mut candidate = None;
        match response {
            Ok((text, terminal)) if terminal["id"].as_str().is_some_and(|id| {
                !id.is_empty() && id.len() <= 300 && !id.contains('\0')
            }) => {
                trace.response_text = text.replace('\0', "");
                trace.finish_reason = Some(self.wire.finish_reason().into());
                trace.upstream_request_id = terminal["id"].as_str().map(str::to_owned);
                if let Some(function) = self.body["tools"][0]["name"].as_str()
                    .and_then(|name| GatewayFunction::completed(terminal["output"].as_array()?.last()?, name))
                {
                    if function.arguments.to_string().contains("\\u0000") {
                        trace.error = Some("The provider returned an unsupported function argument.".into());
                    } else {
                        trace.tool_calls.push(json!({"id":function.call_id,"item_id":function.item_id,
                            "name":function.name,"type":"function","arguments":function.arguments,"status":"requested"})
                            .as_object().cloned().expect("tool call object"));
                        trace.finish_reason = Some("tool_calls".into());
                    }
                }
                candidate = Some(accounting(self.wire, terminal["usage"].clone(), self.rates));
            }
            _ => trace.error = Some("The provider did not return a usable, complete standalone Task receipt.".into()),
        }
        Completed(trace, candidate, false)
    }
}

impl Completed {
    pub(crate) async fn record_conversation(
        mut self, tx: &mut Tx<'_>, settings: &Settings, call_id: String,
    ) -> Result<(), String> {
        if self.0.error.is_some() {
            self.0.error = Some("The provider did not return a usable, complete Conversation receipt.".into());
        }
        settle_standalone_call(tx, settings, call_id, self.0, self.1, self.2).await
    }

    pub fn ambiguous() -> Self {
        Self(Trace {
            response_text: String::new(), reasoning: String::new(), tool_calls: Vec::new(),
            finish_reason: None, upstream_request_id: None, first_token_at: None, raw_response: None,
            error: Some("Standalone Task submission lost its receipt and cannot be replayed.".into()),
            effective_model: None,
        }, None, false)
    }

    /// Constructed only after dropping a live locally-owned transport.
    pub fn interrupted() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("manual_call_recovery".into());
        result.0.error = Some("The standalone provider transport was interrupted locally.".into());
        result.2 = true;
        result
    }

    /// Archive uses the same physical ledger and releases the provider permit,
    /// but is not a request to recover or resume the old Task.
    pub fn archived_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_archive".into());
        result.0.error = Some("LLM trace stopped because its Task was deleted.".into());
        result.2 = true;
        result
    }

    pub fn paused_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_pause".into());
        result.0.error = Some("The standalone provider transport closed locally for a Task pause.".into());
        result.2 = true;
        result
    }

    /// Cancel settles the same provider slot without authorizing a retry.
    pub fn cancelled_task_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_cancel".into());
        result.0.error = Some("The standalone provider transport closed locally for a Task cancellation.".into());
        result.2 = true;
        result
    }

    /// Only the worker dropping the local request can construct this receipt.
    pub fn revoked_plan_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_plan_lease_ended".into());
        result.0.error = Some("The standalone PLAN transport closed after its execution authority ended.".into());
        result.2 = true;
        result
    }

    /// Receipt of local transport closure, separate from revoking the Task lease.
    pub fn forced_task_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_force_terminate".into());
        result.0.error = Some("The standalone provider transport closed locally after forced Task termination.".into());
        result.2 = true;
        result
    }

    pub async fn record<W: FailureWriter>(
        self, tx: &mut Tx<'_>, settings: &Settings, call_id: String,
    ) -> Result<(), String> {
        settle_standalone_task::<W>(tx, settings, call_id, self.0, self.1, self.2).await
    }
}

pub(super) fn account_openai_usage(raw: Value, rates: [Option<f64>; 3]) -> Candidate {
    accounting(Wire::OpenAiResponses, raw, rates)
}

pub(super) fn account_anthropic_usage(raw: Value, rates: [Option<f64>; 3]) -> Candidate {
    accounting(Wire::AnthropicMessages, raw, rates)
}

fn accounting(wire: Wire, raw: Value, rates: [Option<f64>;3]) -> Candidate {
    let mut usage = raw.as_object().cloned().unwrap_or_default();
    let count = |value: &Value| value.as_i64().filter(|n| (0..=i64::from(i32::MAX)).contains(n));
    let input = count(&raw["input_tokens"]);
    let output = count(&raw["output_tokens"]);
    let cache = count(&raw["input_tokens_details"]["cached_tokens"]).unwrap_or(0);
    let cache_write = match wire {
        Wire::AnthropicMessages => count(&raw["input_tokens_details"]["cache_write_tokens"]).unwrap_or(0),
        _ => 0,
    };
    let reasoning = count(&raw["output_tokens_details"]["reasoning_tokens"]).unwrap_or(0);
    let total = count(&raw["total_tokens"]).unwrap_or_else(||
        (input.unwrap_or(0) + output.unwrap_or(0)).min(i64::from(i32::MAX)));
    let counters = json!({"input_tokens": input.unwrap_or(0), "output_tokens": output.unwrap_or(0),
        "total_tokens": total, "cache_read_tokens": cache, "cache_write_tokens": cache_write, "reasoning_tokens": reasoning});
    let amount = |value: f64| value.is_finite() && value >= 0.0;
    let known = rates.into_iter().flatten().all(amount);
    let estimate = match (rates, input, output) {
        ([Some(unit), cached, Some(end_unit)], Some(input), Some(output)) if known => {
            // Like the shared configured pricing contract, writes use the input rate.
            let value = (((input - cache - cache_write).max(0) as f64) * unit
                + (cache_write as f64) * unit + (cache as f64) * cached.unwrap_or(unit)
                + (output as f64) * end_unit) / 1_000_000.0;
            amount(value).then_some(value)
        }
        _ => None,
    };
    let reported = raw["cost"].as_f64().filter(|n| amount(*n));
    let evidence = if let Some(inference_cost) = reported {
        json!({"version":"llm-cost/v1", "currency":"USD", "source":"provider", "reported_inference_cost":inference_cost})
    } else if estimate.is_some() {
        json!({"version":"llm-cost/v1", "currency":"USD", "source":"pricing",
            "input_rate":rates[0], "cached_input_rate":rates[1], "output_rate":rates[2],
            "counters":counters, "input_includes_cache":true})
    } else {
        json!({"version":"llm-cost/v1", "currency":"USD", "source":"unknown"})
    };
    usage.insert("_galaris_cost".into(), evidence);
    let mut usage = Value::Object(usage);
    galaris_database::sanitize_jsonb(&mut usage);
    Candidate { usage: usage.as_object().cloned().unwrap_or_default(), counters: counters.as_object().cloned().unwrap_or_default(),
        inference_cost: reported.or(estimate).unwrap_or_default(), estimated: reported.is_none() }
}
