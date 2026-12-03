//! Authenticated public Responses and Messages on the ordinary inference ledger.

use std::{collections::BTreeSet, future::Future, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{
    Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar, sanitize_jsonb,
};
use reqwest::{Client, Url, header, redirect::Policy};
use serde_json::{Map, Value, json};

use crate::{
    call_admission::reserve_standalone_responses_gateway,
    call_lifecycle::{Trace, settle_standalone_call},
    inference_journal::append_gateway,
    inference_lifecycle::{
        Owner, admit_gateway, finish_gateway, gateway_messages, keep_gateway, owned,
        request_gateway_stop,
    },
    inference_result::blank,
    responses::GatewayFunction,
    standalone_anthropic::{self, SerialClientTool},
    standalone_profile_gateway::{TextBinding, text_binding},
    standalone_responses::{account_anthropic_usage, account_openai_usage},
};

pub use crate::responses::{GatewayFrame, GatewayTextSse};

#[path = "standalone_gateway_anthropic.rs"]
mod messages;
#[path = "standalone_anthropic_count.rs"]
mod messages_count;
pub use messages_count::count_messages;

type Tx<'a> = Transaction<'a, Postgres>;
const MAX_TEXT: usize = 96 * 1024;
const MAX_MESSAGES_JSON: usize = 512 * 1024;
pub const HTTP_BODY_LIMIT: usize = 128 * 1024;
const MARKER: &str = "standalone-public-responses/v1";
pub const MESSAGES_API_VERSION: &str = standalone_anthropic::VERSION;

pub struct Input {
    model: String,
    body: Value,
    prompt: String,
    instructions: String,
    trace_messages: Vec<Value>,
    tool: Option<String>,
    previous_call: Option<usize>,
    anthropic_tool: Option<SerialClientTool>,
}

pub enum InputFault {
    Invalid(&'static str),
    Unsupported,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Concrete,
    Profile,
    AnthropicConcrete,
    AnthropicProfile,
}

impl Route {
    pub fn is_profile(self) -> bool {
        matches!(self, Self::Profile | Self::AnthropicProfile)
    }

    pub fn is_anthropic(self) -> bool {
        matches!(self, Self::AnthropicConcrete | Self::AnthropicProfile)
    }

    fn catalog(self) -> &'static str {
        if self.is_anthropic() {
            standalone_anthropic::CATALOG
        } else {
            "openai-api"
        }
    }
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| {
        !value.trim().is_empty() && value.len() <= MAX_TEXT && !value.contains('\0')
    })
}

fn bounded_text(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.len() <= MAX_TEXT && !text.contains('\0'))
}

fn accepts_only(value: &Value, fields: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.keys().all(|key| fields.contains(&key.as_str())))
}

fn external_tool(body: &Value) -> Result<Option<String>, InputFault> {
    let Some(tools) = body.get("tools") else {
        return if body.get("parallel_tool_calls").is_none() {
            Ok(None)
        } else {
            Err(InputFault::Unsupported)
        };
    };
    let [tool] = tools.as_array().map(Vec::as_slice).unwrap_or_default() else {
        return Err(InputFault::Unsupported);
    };
    if body["parallel_tool_calls"] != false
        || tool["type"] != "function"
        || !accepts_only(
            tool,
            &["type", "name", "description", "parameters", "strict"],
        )
        || tool
            .get("description")
            .is_some_and(|description| !bounded_text(description))
        || tool
            .get("strict")
            .is_some_and(|strict| !strict.is_boolean())
        || !tool["parameters"].is_object()
        || tool["parameters"]["type"] != "object"
    {
        return Err(InputFault::Unsupported);
    }
    GatewayFunction::name(&tool["name"])
        .map(str::to_owned)
        .map(Some)
        .ok_or(InputFault::Invalid("Invalid caller function name."))
}

fn content(item: &Value, assistant: bool) -> Option<String> {
    let value = &item["content"];
    if value.is_string() && bounded_text(value) {
        return value.as_str().map(str::to_owned);
    }
    let parts = value.as_array()?;
    if parts.is_empty()
        || !parts.iter().all(|part| {
            if assistant && part["type"] == "output_text" {
                accepts_only(part, &["type", "text", "annotations"])
                    && bounded_text(&part["text"])
                    && part
                        .get("annotations")
                        .is_none_or(|a| a.as_array().is_some_and(Vec::is_empty))
            } else {
                part["type"] == "input_text"
                    && accepts_only(part, &["type", "text"])
                    && bounded_text(&part["text"])
            }
        })
    {
        return None;
    }
    Some(
        parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect(),
    )
}

fn history(
    input: &Value,
    tool: Option<&str>,
    messages: &mut Vec<Value>,
) -> Result<(String, Option<usize>), InputFault> {
    let entries = input
        .as_array()
        .filter(|entries| !entries.is_empty() && entries.len() <= 64)
        .ok_or(InputFault::Invalid(
            "Expected a nonempty bounded text history.",
        ))?;
    let mut previous_call = None;
    let mut ids = BTreeSet::new();
    let mut items = BTreeSet::new();
    let mut pending = None;
    let mut prompt = None;
    for (index, item) in entries.iter().enumerate() {
        if let Some((position, call_id)) = pending.take() {
            if item["type"] != "function_call_output"
                || item["call_id"] != call_id
                || !accepts_only(item, &["type", "call_id", "output"])
                || !bounded_text(&item["output"])
            {
                return Err(InputFault::Invalid(
                    "Function output does not match the preceding call.",
                ));
            }
            messages.push(json!({"role":"tool","tool_call_id":call_id,"content":item["output"]}));
            previous_call = Some(position);
            continue;
        }
        match item["type"].as_str() {
            Some("function_call") => {
                let Some(tool) = tool else {
                    return Err(InputFault::Unsupported);
                };
                let function = GatewayFunction::completed(item, tool)
                    .ok_or(InputFault::Invalid("Invalid historical function call."))?;
                if !accepts_only(
                    item,
                    &["type", "id", "call_id", "name", "arguments", "status"],
                ) || !ids.insert(function.call_id)
                    || !items.insert(function.item_id)
                {
                    return Err(InputFault::Invalid(
                        "Function call identifiers must not be repeated in history.",
                    ));
                }
                pending = Some((index, function.call_id));
                messages.push(json!({"role":"assistant","content":null,"tool_calls":[{
                    "id":function.call_id,"type":"function","function":{"name":function.name,"arguments":item["arguments"]},
                }]}));
            }
            Some("function_call_output") => {
                return Err(InputFault::Invalid("Function output has no matching call."));
            }
            None | Some("message") => {
                let role = item["role"]
                    .as_str()
                    .filter(|role| matches!(*role, "user" | "system" | "developer" | "assistant"))
                    .ok_or(InputFault::Invalid("Invalid text history role."))?;
                if !accepts_only(item, &["type", "role", "content", "id", "status"])
                    || item.get("type").is_some_and(|kind| kind != "message")
                    || item
                        .get("status")
                        .is_some_and(|status| status != "completed")
                    || item
                        .get("id")
                        .is_some_and(|id| GatewayFunction::identifier(id).is_none())
                {
                    return Err(InputFault::Unsupported);
                }
                let content = content(item, role == "assistant").ok_or(InputFault::Unsupported)?;
                if role == "user" && !content.trim().is_empty() {
                    prompt = Some(content);
                }
                messages.push(json!({"role":role,"content":item["content"]}));
            }
            _ => return Err(InputFault::Unsupported),
        }
    }
    if pending.is_some() {
        return Err(InputFault::Invalid(
            "Function call awaits its client output.",
        ));
    }
    if previous_call.is_some_and(|index| index + 2 != entries.len()) {
        return Err(InputFault::Unsupported);
    }
    let prompt = prompt.ok_or(InputFault::Invalid("Text history needs a user message."))?;
    Ok((prompt, previous_call))
}

impl Input {
    pub fn parse_anthropic(body: Value) -> Result<Self, InputFault> {
        messages::parse(body)
    }

    pub fn parse(body: Value) -> Result<Self, InputFault> {
        let fields = body
            .as_object()
            .ok_or(InputFault::Invalid("Expected a JSON object."))?;
        let model = body["model"]
            .as_str()
            .map(str::trim)
            .filter(|model| !model.is_empty() && model.len() <= 200)
            .ok_or(InputFault::Invalid("A concrete model code is required."))?
            .to_owned();
        if fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "model"
                    | "input"
                    | "instructions"
                    | "stream"
                    | "store"
                    | "max_output_tokens"
                    | "tools"
                    | "parallel_tool_calls"
            )
        }) || body["stream"] != true
            || body["store"] != false
            || body["max_output_tokens"]
                .as_u64()
                .is_none_or(|tokens| !(16..=4096).contains(&tokens))
        {
            return Err(InputFault::Unsupported);
        }
        let instructions = match fields.get("instructions") {
            None => "",
            Some(value) => {
                text(value).ok_or(InputFault::Invalid("Instructions must be nonempty text."))?
            }
        }
        .to_owned();
        let mut trace_messages = Vec::new();
        if !instructions.is_empty() {
            trace_messages.push(json!({"role":"system", "content":instructions}));
        }
        let tool = external_tool(&body)?;
        let (prompt, previous_call) = match text(&body["input"]) {
            Some(prompt) if tool.is_none() => {
                trace_messages.push(json!({"role":"user","content":prompt}));
                (prompt.to_owned(), None)
            }
            _ if body["input"].is_array() => {
                history(&body["input"], tool.as_deref(), &mut trace_messages)?
            }
            _ => return Err(InputFault::Unsupported),
        };
        Ok(Self {
            model,
            body,
            prompt,
            instructions,
            trace_messages,
            tool,
            previous_call,
            anthropic_tool: None,
        })
    }

    pub fn needs_personal_token(&self) -> bool {
        self.tool.is_some()
    }

    pub fn selector(&self) -> &str {
        // Unlike the historical concrete-model lookup, profile lookup uses
        // the untouched public selector, including spelling and whitespace.
        self.body["model"].as_str().unwrap_or_default()
    }
}

pub struct Model {
    id: i32,
    name: String,
    endpoint: String,
    pub encrypted_key: String,
    provider_id: i32,
    provider_name: String,
    rates: [Option<f64>; 3],
    route: Route,
    effort: Option<String>,
}

pub enum Selection {
    InvalidProfile,
    Missing,
    Unavailable,
    Unsupported,
    Direct(Model),
}

fn endpoint(raw: &str, route: Route) -> Option<String> {
    let url = Url::parse(raw.trim()).ok()?;
    let host = if route.is_anthropic() {
        standalone_anthropic::HOST
    } else {
        "api.openai.com"
    };
    let official = url.scheme() == "https" && url.host_str() == Some(host) && url.port().is_none();
    let local = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    if !(official || local)
        || url.path().trim_end_matches('/') != "/v1"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = if route.is_anthropic() {
        standalone_anthropic::PATH
    } else {
        "/responses"
    };
    Some(format!("{}{path}", url.as_str().trim_end_matches('/')))
}

pub async fn model(tx: &mut Tx<'_>, input: &Input, route: Route) -> Result<Selection, Error> {
    let (selected_id, effort) = if route.is_profile() {
        match text_binding(tx, input.selector()).await? {
            TextBinding::Invalid => return Ok(Selection::InvalidProfile),
            TextBinding::Missing => return Ok(Selection::Missing),
            TextBinding::Bound { model, effort } => (Some(model), effort),
        }
    } else {
        (None, None)
    };
    let selected_code = (!route.is_profile()).then_some(input.model.as_str());
    let row = query("SELECT l.id, l.llm_name, l.resource_type, l.primary_capability, l.input_text, l.output_text,
             l.primary_capability='chat' OR l.service_capabilities @> '[\"chat\"]'::jsonb AS supports_chat,
             l.is_subscription, l.cost_per_input_token, l.cost_per_cached_input_token, l.cost_per_output_token,
             p.id AS provider_id, p.name AS provider_name, p.catalog_code, p.provider_type, p.is_active,
             p.deleted_at IS NOT NULL AS retired, p.user_id, p.oauth_credentials IS NULL AS api_only,
             p.configuration='{}'::jsonb AS straightforward, p.base_url, p.api_key
         FROM public.llms l JOIN public.llm_providers p ON p.id=l.llm_provider_id
         WHERE (l.code=$1 OR l.id=$2) AND l.deleted_at IS NULL FOR SHARE OF l FOR NO KEY UPDATE OF p")
        .bind(selected_code).bind(selected_id).fetch_optional(&mut **tx).await?;
    let Some(row) = row else {
        return Ok(Selection::Missing);
    };
    let active = row.try_get::<bool, _>("is_active")? && !row.try_get::<bool, _>("retired")?;
    if route.is_profile() && (!active || !row.try_get::<bool, _>("supports_chat")?) {
        return Ok(Selection::Missing);
    }
    if !active {
        return Ok(Selection::Unavailable);
    }
    let name: String = row.try_get("llm_name")?;
    let qualified = if route.is_anthropic() {
        standalone_anthropic::qualified(&name, Some("none"))
            && matches!(effort.as_deref(), None | Some("none"))
    } else {
        effort.is_none() && matches!(name.as_str(), "gpt-4o-mini" | "gpt-4.1")
    };
    if !qualified
        || row.try_get::<Option<&str>, _>("catalog_code")? != Some(route.catalog())
        || row.try_get::<&str, _>("provider_type")? != "openai_compatible"
        || row.try_get::<&str, _>("resource_type")? != "model"
        || row.try_get::<&str, _>("primary_capability")? != "chat"
        || !row.try_get::<bool, _>("input_text")?
        || !row.try_get::<bool, _>("output_text")?
        || row.try_get::<bool, _>("is_subscription")?
        || row.try_get::<Option<i32>, _>("user_id")?.is_some()
        || !row.try_get::<bool, _>("api_only")?
        || row.try_get::<Option<bool>, _>("straightforward")? != Some(true)
    {
        return Ok(Selection::Unsupported);
    }
    let Some(endpoint) = endpoint(row.try_get("base_url")?, route) else {
        return Ok(Selection::Unsupported);
    };
    let Some(encrypted_key) = row.try_get::<Option<String>, _>("api_key")? else {
        return Ok(Selection::Unavailable);
    };
    Ok(Selection::Direct(Model {
        id: row.try_get("id")?,
        name,
        endpoint,
        encrypted_key,
        provider_id: row.try_get("provider_id")?,
        provider_name: row.try_get("provider_name")?,
        rates: [
            row.try_get("cost_per_input_token")?,
            row.try_get("cost_per_cached_input_token")?,
            row.try_get("cost_per_output_token")?,
        ],
        route,
        effort,
    }))
}

pub enum Admission {
    Open(Box<Call>),
    Denied(Value),
    MissingTranscript,
    UsedTranscript,
}

pub struct Call {
    owner: Owner,
    id: String,
    input: Input,
    model: Model,
    request: Option<reqwest::RequestBuilder>,
}

enum Predecessor {
    Ready(String),
    Missing,
    Used,
}

async fn predecessor(
    tx: &mut Tx<'_>,
    input: &Input,
    model: i32,
    user: i32,
    token: i32,
    index: usize,
    route: Route,
) -> Result<Predecessor, Error> {
    // Lock the immutable receipt's inference row to serialize its single
    // continuation. A denied reservation rolls back without consuming it.
    let rows = query(
        "SELECT c.id::text, c.raw_response, i.request->'body' AS prior_body
         FROM public.llm_calls c
         JOIN public.llm_inference_attempts a ON a.id=c.inference_attempt_id
         JOIN public.llm_inferences i ON i.id=a.inference_id
         WHERE c.user_id=$1 AND c.llm_id=$2 AND c.status='completed' AND c.deleted_at IS NULL
           AND a.status='completed' AND i.status='completed' AND i.requester_user_id=$1
           AND c.tool_calls @> jsonb_build_array(jsonb_build_object('id',$3::text,'status','requested'))
           AND i.request->>'_standalone_gateway'=$5 AND i.request#>>'{_gateway_tool,token}'=$4::int::text
           AND coalesce(i.request#>>'{_gateway_tool,route}', 'concrete')=$6
         LIMIT 2 FOR UPDATE OF i",
    )
    .bind(user).bind(model).bind(input.body["input"][index]["call_id"].as_str().unwrap_or_default())
    .bind(token).bind(MARKER).bind(route.tag()).fetch_all(&mut **tx).await?;
    let [row] = rows.as_slice() else {
        return Ok(Predecessor::Missing);
    };
    let previous: Value = row.try_get("prior_body")?;
    let receipt: Option<String> = row.try_get("raw_response")?;
    let Some(receipt) = receipt.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) else {
        return Ok(Predecessor::Missing);
    };
    let Some((prefix, emitted, submitted)) = previous["input"]
        .as_array()
        .zip(receipt["output"].as_array())
        .zip(input.body["input"].as_array())
        .map(|((prefix, emitted), submitted)| (prefix, emitted, submitted))
    else {
        return Ok(Predecessor::Missing);
    };
    if (route.is_profile() && input.body["model"] != previous["model"])
        || input.body["tools"] != previous["tools"]
        || input.body["instructions"] != previous["instructions"]
        || submitted.len() != prefix.len() + emitted.len() + 1
        || !prefix
            .iter()
            .chain(emitted)
            .eq(submitted.iter().take(submitted.len() - 1))
    {
        return Ok(Predecessor::Missing);
    }
    let id: String = row.try_get("id")?;
    let used = query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM public.llm_inferences WHERE requester_user_id=$1
            AND request->>'_standalone_gateway'=$2 AND request#>>'{_gateway_tool,predecessor}'=$3)",
    )
    .bind(user)
    .bind(MARKER)
    .bind(&id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(if used {
        Predecessor::Used
    } else {
        Predecessor::Ready(id)
    })
}

impl Route {
    fn tag(self) -> &'static str {
        match self {
            Self::Concrete => "concrete",
            Self::Profile => "profile",
            Self::AnthropicConcrete => "anthropic-concrete",
            Self::AnthropicProfile => "anthropic-profile",
        }
    }
}

pub async fn reserve(
    tx: &mut Tx<'_>,
    input: Input,
    model: Model,
    key: &str,
    user: i32,
    api_token_label: Option<String>,
    token_id: Option<i32>,
    timeout: Duration,
) -> Result<Admission, Error> {
    let bad = |message: &'static str| Error::Protocol(message.into());
    let previous = if let Some(index) = input.previous_call {
        let Some(token) = token_id else {
            return Ok(Admission::MissingTranscript);
        };
        match predecessor(tx, &input, model.id, user, token, index, model.route).await? {
            Predecessor::Missing => return Ok(Admission::MissingTranscript),
            Predecessor::Used => return Ok(Admission::UsedTranscript),
            Predecessor::Ready(id) => Some(id),
        }
    } else {
        None
    };
    let credential = if model.route.is_anthropic() {
        key.to_owned()
    } else {
        format!("Bearer {key}")
    };
    let mut authorization = header::HeaderValue::from_str(&credential)
        .map_err(|_| bad("Invalid direct Responses credential"))?;
    authorization.set_sensitive(true);
    let client = Client::builder()
        .http1_only()
        .pool_max_idle_per_host(0)
        .no_proxy()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| bad("Unable to initialize the Responses transport"))?;
    let mut body = input.body.clone();
    body["model"] = json!(model.name);
    let delivery = Delivery::for_input(&input, model.route);
    let request = client
        .post(&model.endpoint)
        .header(header::CONNECTION, "close")
        .header(header::ACCEPT, delivery.mime());
    let request = if model.route.is_anthropic() {
        request
            .header("anthropic-version", MESSAGES_API_VERSION)
            .header("x-api-key", authorization)
    } else {
        request.header(header::AUTHORIZATION, authorization)
    }
    .json(&body);
    let authority = json!({"requester_user_id":user,"api_token_label":api_token_label});
    let mut inference = json!({
        "_standalone_gateway": MARKER, "schema_version":"galaris.protocol-inference-request/v1",
        "llm_id":model.id,"prompt":input.prompt,"system_prompt":input.instructions,"purpose":"",
        "protocol":if model.route.is_anthropic() { "chat" } else { "responses" },
        "body":input.body,"request_limit":1,"allow_profile_fallback":false,
        "profile_fallback_resolved":true,"deadline_seconds":timeout.as_secs(),"rust_transport":true,
    });
    if input.tool.is_some() {
        let token = token_id.ok_or_else(|| bad("Caller functions require a personal token"))?;
        inference["_gateway_tool"] =
            json!({"token":token,"predecessor":previous,"route":model.route.tag()});
    }
    let mut call = json!({
        "llm_id":model.id,"provider_name":model.provider_name,"provider_code":model.route.catalog(),
        "requester_user_id":user,"api_token_label":api_token_label,"requested_model":input.model,
        "effective_model":model.name,"stream":matches!(delivery, Delivery::Sse),"is_subscription":false,
        "request_messages":input.trace_messages,"prompt":input.prompt,"system_prompt":input.instructions,
    });
    if model.route.is_profile() {
        inference["correlation_ref"] = json!(input.selector());
        inference["reasoning_effort"] = json!(model.effort);
        call["correlation_ref"] = json!(input.selector());
    }
    let owner = admit_gateway(tx, inference.clone(), user, authority).await?;
    let id: String = query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut **tx)
        .await?;
    let reservation = reserve_standalone_responses_gateway(
        tx,
        id.clone(),
        model.provider_id,
        user,
        owner.clone(),
        call,
        inference,
    )
    .await?;
    if reservation["state"] != "admitted" {
        return Ok(Admission::Denied(reservation));
    }
    Ok(Admission::Open(Box::new(Call {
        owner,
        id,
        input,
        model,
        request: Some(request),
    })))
}

pub enum Upstream {
    Stream(ProviderStream),
    AnthropicJson(ProviderStream),
    HttpError {
        code: u16,
        body: Value,
        retry_after: Option<String>,
    },
}

#[derive(Clone, Copy)]
enum Delivery {
    Sse,
    AnthropicJson,
}

impl Delivery {
    fn for_input(input: &Input, route: Route) -> Self {
        if route.is_anthropic() && input.body["stream"] == false {
            Self::AnthropicJson
        } else {
            Self::Sse
        }
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Sse => "text/event-stream",
            Self::AnthropicJson => "application/json",
        }
    }
}

pub struct ProviderStream {
    response: reqwest::Response,
    pub request_id: Option<String>,
}

enum WireDecoder {
    OpenAi(GatewayTextSse),
    Anthropic(standalone_anthropic::GatewayMessagesSse),
}

pub struct GatewayDecoder(WireDecoder);

impl GatewayDecoder {
    pub fn push(&mut self, data: &[u8]) -> (Vec<GatewayFrame>, Result<(), &'static str>) {
        match &mut self.0 {
            WireDecoder::OpenAi(decoder) => decoder.push(data),
            WireDecoder::Anthropic(decoder) => decoder.push(data),
        }
    }
}

impl ProviderStream {
    pub async fn chunk(&mut self) -> Result<Option<Vec<u8>>, &'static str> {
        self.response
            .chunk()
            .await
            .map(|chunk| chunk.map(|bytes| bytes.to_vec()))
            .map_err(|_| "The Responses provider stream was interrupted.")
    }
}

pub enum Settlement {
    Complete(Value),
    Failed(&'static str, Option<Value>),
    Stopped,
}

#[derive(Default)]
pub struct Progress {
    text: String,
    first_token_at: Option<String>,
    elapsed: f64,
}

impl Progress {
    pub fn set_elapsed(&mut self, seconds: f64) {
        self.elapsed = seconds;
    }
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

impl Call {
    pub fn call_id(&self) -> &str {
        &self.id
    }
    pub fn inference_id(&self) -> &str {
        &self.owner.inference_id
    }

    pub fn is_anthropic(&self) -> bool {
        self.model.route.is_anthropic()
    }

    pub fn decoder(&self) -> GatewayDecoder {
        GatewayDecoder(if self.is_anthropic() {
            WireDecoder::Anthropic(standalone_anthropic::GatewayMessagesSse::new(
                self.input.selector(),
                self.input.anthropic_tool.as_ref(),
            ))
        } else {
            WireDecoder::OpenAi(GatewayTextSse::with_serial_tool(self.input.tool.as_deref()))
        })
    }

    pub fn open(&mut self) -> impl Future<Output = Result<Upstream, &'static str>> + use<> {
        let request = self.request.take();
        let delivery = Delivery::for_input(&self.input, self.model.route);
        async move {
            Self::open_request(
                request.ok_or("This Responses request already used its physical slot.")?,
                delivery,
            )
            .await
        }
    }

    async fn open_request(
        request: reqwest::RequestBuilder,
        delivery: Delivery,
    ) -> Result<Upstream, &'static str> {
        let mut response = request
            .send()
            .await
            .map_err(|_| "The Responses provider request failed.")?;
        if !response.status().is_success() {
            let code = response.status().as_u16();
            let retry_after = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .filter(|value| value.len() <= 64)
                .map(str::to_owned);
            let mut raw = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| "The Responses provider rejection was interrupted.")?
            {
                if chunk.len() > (16_usize * 1024).saturating_sub(raw.len()) {
                    break;
                }
                raw.extend_from_slice(&chunk);
            }
            // The provider owns its error shape, but upstream headers and
            // arbitrary non-JSON material never become public headers/body.
            let body = serde_json::from_slice::<Value>(&raw)
                .ok()
                .filter(|value| value["error"].is_object())
                .unwrap_or_else(
                    || json!({"error":{"message":"The Responses provider rejected the request."}}),
                );
            return Ok(Upstream::HttpError {
                code,
                body,
                retry_after,
            });
        }
        if response.status().as_u16() != 200
            || !response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|kind| kind.to_str().ok())
                .and_then(|kind| kind.split(';').next())
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case(delivery.mime()))
        {
            return Err(match delivery {
                Delivery::Sse => "The Responses provider did not open an event stream.",
                Delivery::AnthropicJson => "The Anthropic Messages provider did not return JSON.",
            });
        }
        let request_id = response
            .headers()
            .get("x-request-id")
            .or_else(|| response.headers().get("request-id"))
            .and_then(|id| id.to_str().ok())
            .filter(|id| !id.is_empty() && id.len() <= 300)
            .map(str::to_owned);
        let response = ProviderStream {
            response,
            request_id,
        };
        Ok(match delivery {
            Delivery::Sse => Upstream::Stream(response),
            Delivery::AnthropicJson => Upstream::AnthropicJson(response),
        })
    }

    pub async fn read_anthropic_json(
        &self,
        mut upstream: ProviderStream,
    ) -> Result<(Value, String, Value), &'static str> {
        let too_large = "The Anthropic Messages provider exceeded the JSON response limit.";
        if upstream
            .response
            .content_length()
            .is_some_and(|len| len > MAX_MESSAGES_JSON as u64)
        {
            return Err(too_large);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = upstream
            .response
            .chunk()
            .await
            .map_err(|_| "The Anthropic Messages provider interrupted its JSON response.")?
        {
            if chunk.len() > MAX_MESSAGES_JSON.saturating_sub(bytes.len()) {
                return Err(too_large);
            }
            bytes.extend_from_slice(&chunk);
        }
        standalone_anthropic::gateway_json(
            &bytes,
            self.input.selector(),
            self.input.anthropic_tool.as_ref(),
        )
    }

    pub async fn renew(&self, tx: &mut Tx<'_>) -> Result<bool, Error> {
        keep_gateway(tx, &self.owner, &self.id).await
    }

    pub async fn headers(
        &self,
        tx: &mut Tx<'_>,
        status: u16,
        headers: Value,
        stream: bool,
    ) -> Result<(), Error> {
        append_gateway(
            tx,
            &self.owner,
            &self.id,
            vec![object(json!({"kind":"wire","wire":{
                "phase":"headers","status":status,"headers":headers,"stream":stream,
            }}))],
        )
        .await
    }

    pub async fn publish(
        &self,
        tx: &mut Tx<'_>,
        frame: &GatewayFrame,
        progress: &mut Progress,
    ) -> Result<(), Error> {
        let mut events = vec![object(
            json!({"kind":"wire","wire":{"phase":"chunk","data":STANDARD.encode(&frame.wire)}}),
        )];
        if let Some(delta) = &frame.delta {
            if progress.first_token_at.is_none() {
                progress.first_token_at = Some(
                    query_scalar("SELECT to_jsonb(clock_timestamp()) #>> '{}'")
                        .fetch_one(&mut **tx)
                        .await?,
                );
            }
            progress.text.push_str(delta);
            events.push(object(json!({"kind":"message","message":{"type":"text","content":delta,"stream_id":"text:0"}})));
        }
        for event in &mut events {
            let mut value = Value::Object(std::mem::take(event));
            sanitize_jsonb(&mut value);
            *event = object(value);
        }
        append_gateway(tx, &self.owner, &self.id, events).await
    }

    pub async fn publish_body(
        &self,
        tx: &mut Tx<'_>,
        body: &Value,
        message: Option<(&str, &mut Progress)>,
    ) -> Result<(), Error> {
        let mut events = vec![object(json!({"kind":"wire","wire":{
                "phase":"body","data":STANDARD.encode(body.to_string().as_bytes()),
        }}))];
        if let Some((text, progress)) = message
            && !text.is_empty()
        {
            progress.text.push_str(text);
            events.push(object(json!({"kind":"message","message":{"type":"text","content":text,"stream_id":"text:0"}})));
        }
        append_gateway(tx, &self.owner, &self.id, events).await
    }

    pub async fn settle(
        &self,
        tx: &mut Tx<'_>,
        settings: &Settings,
        progress: Progress,
        request_id: Option<String>,
        settlement: Settlement,
    ) -> Result<(), Error> {
        // Take the lifecycle fence before writing the physical call or events.
        owned(tx, self.owner.clone())
            .await
            .map_err(|error| match error {
                crate::inference_lifecycle::Failure::Database(error) => error,
                _ => Error::Protocol("Standalone Responses lost its terminal fence".into()),
            })?;
        let stopped = matches!(settlement, Settlement::Stopped);
        let (error, terminal) = match settlement {
            Settlement::Complete(receipt) => (None, Some(receipt)),
            Settlement::Failed(error, receipt) => (Some(error), receipt),
            Settlement::Stopped if self.is_anthropic() => {
                (Some("The Anthropic Messages client disconnected."), None)
            }
            Settlement::Stopped => (Some("The Responses client disconnected."), None),
        };
        let mut text = progress.text;
        text.retain(|character| character != '\0');
        let mut terminal = terminal;
        if let Some(receipt) = &mut terminal {
            sanitize_jsonb(receipt);
        }
        let function = if error.is_none() {
            self.input
                .tool
                .as_deref()
                .zip(terminal.as_ref())
                .and_then(|(name, receipt)| {
                    GatewayFunction::completed(receipt["output"].as_array()?.last()?, name)
                })
        } else {
            None
        };
        // The wire and physical call show a *request* from the provider. Do not
        // append a domain tool execution message or claim tools_used.
        let tool_calls = if self.is_anthropic() && error.is_none() {
            terminal
                .as_ref()
                .and_then(|receipt| receipt["caller_tool"].as_object())
                .map(|tool| vec![tool.clone()])
                .unwrap_or_default()
        } else if let Some(tool) = function {
            let mut arguments = tool.arguments;
            sanitize_jsonb(&mut arguments);
            vec![object(
                json!({"id":tool.call_id,"name":tool.name,"type":"function",
                "arguments":arguments,"status":"requested"}),
            )]
        } else {
            Vec::new()
        };
        let provider_id = terminal
            .as_ref()
            .and_then(|value| value["id"].as_str())
            .filter(|id| id.len() <= 300)
            .map(str::to_owned);
        let accounting = terminal
            .as_ref()
            .map(|value| &value["usage"])
            .filter(|usage| usage.is_object())
            .map(|usage| {
                if self.is_anthropic() {
                    account_anthropic_usage(usage.clone(), self.model.rates)
                } else {
                    account_openai_usage(usage.clone(), self.model.rates)
                }
            });
        let trace = Trace {
            response_text: text.clone(),
            reasoning: String::new(),
            finish_reason: if self.is_anthropic() || tool_calls.is_empty() {
                terminal
                    .as_ref()
                    .and_then(|value| value["status"].as_str())
                    .map(str::to_owned)
            } else {
                Some("tool_calls".into())
            },
            tool_calls,
            upstream_request_id: provider_id.or(request_id),
            first_token_at: progress.first_token_at,
            raw_response: terminal.map(|value| {
                if self.is_anthropic() {
                    value["provider_receipt"].to_string()
                } else {
                    value.to_string()
                }
            }),
            error: error.map(str::to_owned),
            effective_model: Some(self.model.name.clone()),
        };
        settle_standalone_call(tx, settings, self.id.clone(), trace, accounting, stopped)
            .await
            .map_err(|error| Error::Protocol(error.into()))?;
        let mut result = blank(&self.input.prompt, &self.input.instructions);
        result["success"] = json!(error.is_none());
        result["execution_time"] = json!(progress.elapsed);
        gateway_messages(tx, &self.owner, &mut result).await?;
        result["metadata"]["llm_call_id"] = json!(self.id);
        if let Some(error) = error {
            result["metadata"]["error"] = json!(error);
        }
        append_gateway(
            tx,
            &self.owner,
            &self.id,
            vec![object(json!({"kind":"result","result":result}))],
        )
        .await?;
        if stopped {
            request_gateway_stop(tx, &self.owner).await?;
        }
        finish_gateway(tx, self.owner.clone(), result).await
    }
}

/// Only this route's owned inferences can be read through the qualified view.
pub async fn read(
    db: &mut PgConnection,
    id: &str,
    user: i32,
    global: bool,
) -> Result<Option<Value>, Error> {
    query_scalar("SELECT jsonb_build_object('id', i.id, 'replay_of_id', i.replay_of_id, 'request', i.request-ARRAY['_standalone_gateway','_gateway_tool'],
            'status', i.status, 'revision', i.revision, 'deadline_at', i.deadline_at,
            'cost', coalesce((SELECT sum(c.cost) FROM public.llm_calls c
               JOIN public.llm_inference_attempts a ON a.id=c.inference_attempt_id WHERE a.inference_id=i.id), 0),
            'attempts', coalesce((SELECT jsonb_agg(jsonb_build_object('id',a.id,'number',a.number,'status',a.status,
               'started_at',a.started_at,'completed_at',a.completed_at,'result',a.result,
               'call_ids',coalesce((SELECT jsonb_agg(c.id ORDER BY c.started_at,c.id) FROM public.llm_calls c
                   WHERE c.inference_attempt_id=a.id),'[]'::jsonb)) ORDER BY a.number)
               FROM public.llm_inference_attempts a WHERE a.inference_id=i.id),'[]'::jsonb))
         FROM public.llm_inferences i WHERE i.id=$1::text::uuid AND i.request->>'_standalone_gateway'=$2
           AND ($3::bool OR i.requester_user_id=$4)")
        .bind(id).bind(MARKER).bind(global).bind(user).fetch_optional(db).await
}
