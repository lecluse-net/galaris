//! One authenticated Chat Completions submission to a live signed provider.

use std::{future::Future, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{
    Error, Postgres, Row, Settings, Transaction, query, query_scalar, sanitize_jsonb,
};
use galaris_runtime_protocol::http_transport;
use reqwest::{Url, header};
use serde_json::{Map, Value, json};

use crate::{
    call_admission::reserve_standalone_responses_gateway,
    call_lifecycle::{Candidate, Trace, settle_standalone_call},
    inference_journal::append_gateway,
    inference_lifecycle::{
        Owner, admit_gateway, finish_gateway, gateway_messages, keep_gateway, owned,
        request_gateway_stop,
    },
    inference_result::blank,
    provider_profile::SignedChatProfile,
    standalone_responses::account_openai_usage,
    standard_chat_profile::{DeepSeek, Fault},
};

#[path = "signed_chat_wire.rs"]
mod wire;
pub use wire::{ChatSse, Frame, Input, InputFault, JsonReply, Receipt};

type Tx<'a> = Transaction<'a, Postgres>;
const MARKER: &str = "standalone-signed-chat/v1";
const JSON_LIMIT: usize = 2 * 1024 * 1024;
pub const HTTP_BODY_LIMIT: usize = 128 * 1024;

fn protocol(message: &'static str) -> Error {
    Error::Protocol(message.to_owned())
}

pub enum Selection {
    Missing,
    Unavailable,
    Unsupported,
    Configured(ConfiguredModel),
}

pub struct ConfiguredModel {
    id: i32,
    name: String,
    provider_id: i32,
    provider_name: String,
    catalog_code: String,
    base_url: String,
    encrypted_key: Option<String>,
    rates: [Option<f64>; 3],
}

pub struct BoundModel {
    model: ConfiguredModel,
    endpoint: Url,
    route: Route,
}

enum Route {
    Signed { digest: String, requires_key: bool },
    DeepSeek(DeepSeek),
}

impl ConfiguredModel {
    pub fn catalog_code(&self) -> &str {
        &self.catalog_code
    }

    pub fn bind(self, profile: &SignedChatProfile) -> Option<BoundModel> {
        if self.catalog_code != profile.code() {
            return None;
        }
        let endpoint = profile.chat_endpoint(&self.base_url)?;
        Some(BoundModel {
            model: self,
            endpoint,
            route: Route::Signed {
                digest: profile.digest().to_owned(),
                requires_key: profile.requires_api_key(),
            },
        })
    }

    pub fn bind_deepseek(self) -> Result<BoundModel, Fault> {
        // The common model query already qualifies the provider type.
        let profile = DeepSeek::bind(
            &self.catalog_code,
            "openai_compatible",
            &self.name,
            &self.base_url,
        )?;
        Ok(BoundModel {
            model: self,
            endpoint: profile.endpoint().clone(),
            route: Route::DeepSeek(profile),
        })
    }
}

impl BoundModel {
    pub fn encrypted_key(&self) -> Option<&str> {
        self.model.encrypted_key.as_deref()
    }
}

/// Call inside the authorization/admission transaction, after locking the
/// registry and before resolving the exact selected archive. No fallback by URL.
pub async fn model(tx: &mut Tx<'_>, input: &Input) -> Result<Selection, Error> {
    let row = query(
        "SELECT l.id, l.llm_name, l.resource_type, l.primary_capability, l.input_text, l.output_text,
              l.is_subscription, l.cost_per_input_token, l.cost_per_cached_input_token, l.cost_per_output_token,
              p.id AS provider_id, p.name AS provider_name, p.catalog_code, p.provider_type,
              p.is_active, p.deleted_at IS NOT NULL AS retired, p.user_id,
              p.oauth_credentials IS NULL AS api_only, p.configuration='{}'::jsonb AS straightforward,
              p.base_url, p.api_key
         FROM public.llms l JOIN public.llm_providers p ON p.id=l.llm_provider_id
         WHERE l.code=$1 AND l.deleted_at IS NULL FOR SHARE OF l FOR NO KEY UPDATE OF p",
    ).bind(&input.model).fetch_optional(&mut **tx).await?;
    let Some(row) = row else {
        return Ok(Selection::Missing);
    };
    if !row.try_get::<bool, _>("is_active")? || row.try_get::<bool, _>("retired")? {
        return Ok(Selection::Unavailable);
    }
    let code: Option<String> = row.try_get("catalog_code")?;
    let Some(catalog_code) = code.filter(|code| code.contains('.') || code == "deepseek") else {
        return Ok(Selection::Unsupported);
    };
    if row.try_get::<&str, _>("provider_type")? != "openai_compatible"
        || row.try_get::<&str, _>("resource_type")? != "model"
        || row.try_get::<&str, _>("primary_capability")? != "chat"
        || !row.try_get::<bool, _>("input_text")?
        || !row.try_get::<bool, _>("output_text")?
        || row.try_get::<bool, _>("is_subscription")?
        || row.try_get::<Option<i32>, _>("user_id")?.is_some()
        || !row.try_get::<bool, _>("api_only")?
        || (catalog_code == "deepseek"
            && row.try_get::<Option<bool>, _>("straightforward")? != Some(true))
    {
        return Ok(Selection::Unsupported);
    }
    Ok(Selection::Configured(ConfiguredModel {
        id: row.try_get("id")?,
        name: row.try_get("llm_name")?,
        provider_id: row.try_get("provider_id")?,
        provider_name: row.try_get("provider_name")?,
        catalog_code,
        base_url: row.try_get("base_url")?,
        encrypted_key: row.try_get("api_key")?,
        rates: [
            row.try_get("cost_per_input_token")?,
            row.try_get("cost_per_cached_input_token")?,
            row.try_get("cost_per_output_token")?,
        ],
    }))
}

pub enum Admission {
    Open(Box<Call>),
    Denied(Value),
    CredentialUnavailable,
}

pub struct Call {
    owner: Owner,
    id: String,
    model: BoundModel,
    input: Input,
    request: Option<reqwest::RequestBuilder>,
}

/// There is no physical request until the caller commits this reservation
/// and rechecks the verified profile immediately before `Call::open`.
pub async fn reserve(
    tx: &mut Tx<'_>,
    input: Input,
    model: BoundModel,
    key: Option<&str>,
    user: i32,
    api_token_label: Option<String>,
    timeout: Duration,
) -> Result<Admission, Error> {
    let key = key.filter(|value| !value.trim().is_empty());
    // Missing and unreadable credentials are not equivalent for optional auth.
    let requires_key = match &model.route {
        Route::Signed { requires_key, .. } => *requires_key,
        Route::DeepSeek(_) => true,
    };
    if matches!(model.route, Route::DeepSeek(_)) && (!input.stream || input.count != 1) {
        return Err(protocol(
            "The direct DeepSeek request is not a single-choice stream.",
        ));
    }
    if key.is_none() && (requires_key || model.model.encrypted_key.is_some()) {
        return Ok(Admission::CredentialUnavailable);
    }
    let (body, marker) = match &model.route {
        Route::Signed { .. } => {
            let mut body = input.body.clone();
            body["model"] = json!(model.model.name);
            (body, MARKER)
        }
        Route::DeepSeek(profile) => (
            profile.project(input.body.clone()),
            "standalone-deepseek-chat/v1",
        ),
    };
    let client = http_transport::client_builder()
        .http1_only()
        .pool_max_idle_per_host(0)
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .build()
        .map_err(|_| protocol("Unable to initialize the signed Chat transport."))?;
    let mut request = client
        .post(model.endpoint.clone())
        .header(header::CONNECTION, "close")
        .header(
            header::ACCEPT,
            if input.stream {
                "text/event-stream"
            } else {
                "application/json"
            },
        );
    if let Some(key) = key {
        let Ok(mut authorization) = header::HeaderValue::from_str(&format!("Bearer {key}")) else {
            return Ok(Admission::CredentialUnavailable);
        };
        authorization.set_sensitive(true);
        request = request.header(header::AUTHORIZATION, authorization);
    }
    let request = request.json(&body);
    let mut inference = json!({
        "_standalone_gateway": marker,
        "schema_version":"galaris.protocol-inference-request/v1",
        "llm_id":model.model.id,"prompt":input.prompt,"system_prompt":input.instructions,"purpose":"",
        "protocol":"chat","body":input.body,"request_limit":1,"allow_profile_fallback":false,
        "profile_fallback_resolved":true,"deadline_seconds":timeout.as_secs(),"rust_transport":true,
    });
    match &model.route {
        Route::Signed { digest, .. } => inference["_signed_provider_digest"] = json!(digest),
        Route::DeepSeek(_) => {
            inference["reasoning_effort"] = json!("none");
            inference["body"]["reasoning_effort"] = json!("none");
        }
    }
    sanitize_jsonb(&mut inference);
    let mut journal = json!({
        "llm_id":model.model.id,"provider_name":model.model.provider_name,"provider_code":model.model.catalog_code,
        "requester_user_id":user,"api_token_label":api_token_label,"requested_model":input.model,
        "effective_model":model.model.name,"stream":input.stream,"is_subscription":false,
        "request_messages":input.body["messages"],"prompt":input.prompt,"system_prompt":input.instructions,
    });
    sanitize_jsonb(&mut journal);
    let authority = json!({"requester_user_id":user,"api_token_label":api_token_label});
    let owner = admit_gateway(tx, inference.clone(), user, authority).await?;
    let id: String = query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut **tx)
        .await?;
    let admitted = reserve_standalone_responses_gateway(
        tx,
        id.clone(),
        model.model.provider_id,
        user,
        owner.clone(),
        journal,
        inference,
    )
    .await?;
    if admitted["state"] != "admitted" {
        return Ok(Admission::Denied(admitted));
    }
    Ok(Admission::Open(Box::new(Call {
        owner,
        id,
        model,
        input,
        request: Some(request),
    })))
}

pub enum Upstream {
    Stream(ProviderResponse),
    Json(ProviderResponse),
    Rejected {
        status: u16,
        retry_after: Option<String>,
    },
}

pub struct ProviderResponse {
    response: reqwest::Response,
    pub request_id: Option<String>,
}

impl ProviderResponse {
    pub async fn chunk(&mut self) -> Result<Option<Vec<u8>>, &'static str> {
        self.response
            .chunk()
            .await
            .map(|c| c.map(|c| c.to_vec()))
            .map_err(|_| "The signed Chat transport was interrupted.")
    }
}

#[derive(Default)]
pub struct Progress {
    text: String,
    first_token_at: Option<String>,
    seconds: f64,
}

impl Progress {
    pub fn set_elapsed(&mut self, seconds: f64) {
        self.seconds = seconds;
    }
}

pub enum Settlement {
    Complete(Receipt),
    Failed(&'static str),
    Stopped,
}

pub struct DirectProof(String);

pub enum OpenProof {
    Signed(Option<SignedChatProfile>),
    DeepSeek(Option<DirectProof>),
}

pub struct GatewayDecoder {
    common: ChatSse,
    deepseek: Option<DeepSeekStream>,
}

#[derive(Default)]
struct DeepSeekStream {
    wire: Vec<u8>,
    closing: Vec<Frame>,
}

impl GatewayDecoder {
    pub fn push(&mut self, data: &[u8]) -> (Vec<Frame>, Result<(), &'static str>) {
        let Some(deepseek) = &mut self.deepseek else {
            return self.common.push(data);
        };
        if data.len() as u64
            > crate::inference::MAX_STREAM_BYTES.saturating_sub(deepseek.wire.len() as u64)
        {
            return (
                Vec::new(),
                Err("The DeepSeek Chat stream exceeded its bound."),
            );
        }
        deepseek.wire.extend_from_slice(data);
        let (frames, decoded) = self.common.push(data);
        let mut visible = Vec::new();
        for frame in frames {
            if frame.closing {
                deepseek.closing.push(frame);
            } else {
                visible.push(frame);
            }
        }
        if decoded.is_ok()
            && let Some(receipt) = deepseek
                .closing
                .last_mut()
                .and_then(|frame| frame.terminal.as_mut())
        {
            // Both the usage-bearing stop and [DONE] become visible only
            // once the established provider-specific receipt has qualified.
            let witness = match DeepSeek::receipt(&deepseek.wire) {
                Ok((_, witness)) => witness,
                Err(error) => return (visible, Err(error)),
            };
            receipt.usage = Some(witness["usage"].clone());
            receipt.raw["usage"] = witness["usage"].clone();
            visible.append(&mut deepseek.closing);
        }
        (visible, decoded)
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
    pub fn profile_code(&self) -> &str {
        &self.model.model.catalog_code
    }
    pub fn is_deepseek(&self) -> bool {
        matches!(self.model.route, Route::DeepSeek(_))
    }
    pub fn decoder(&self) -> GatewayDecoder {
        GatewayDecoder {
            common: ChatSse::new(self.input.count),
            deepseek: self.is_deepseek().then(DeepSeekStream::default),
        }
    }

    /// Validate the stored direct binding again after reservation commits. A
    /// changed model, account, endpoint or key cannot reuse the prepared slot.
    pub async fn verify_deepseek(&self, tx: &mut Tx<'_>) -> Result<Option<DirectProof>, Error> {
        if !self.is_deepseek() {
            return Ok(None);
        }
        let Selection::Configured(configured) = model(tx, &self.input).await? else {
            return Ok(None);
        };
        let Ok(current) = configured.bind_deepseek() else {
            return Ok(None);
        };
        let previous = &self.model.model;
        Ok((current.model.id == previous.id
            && current.model.provider_id == previous.provider_id
            && current.model.name == previous.name
            && current.model.encrypted_key == previous.encrypted_key
            && current.endpoint == self.model.endpoint)
            .then(|| DirectProof(self.id.clone())))
    }

    /// Revalidate the post-commit archive receipt before the one physical
    /// slot. Refusal also consumes the slot. Neither redirects nor retries
    /// may move the stored credential to a different destination.
    pub fn open(
        &mut self,
        proof: OpenProof,
    ) -> impl Future<Output = Result<Upstream, &'static str>> + use<> {
        let live = match (&self.model.route, proof) {
            (Route::Signed { digest, .. }, OpenProof::Signed(Some(profile))) => {
                profile.code() == self.profile_code()
                    && profile.digest() == digest
                    && profile.chat_endpoint(&self.model.model.base_url).as_ref()
                        == Some(&self.model.endpoint)
            }
            (Route::DeepSeek(_), OpenProof::DeepSeek(Some(proof))) => proof.0 == self.id,
            _ => false,
        };
        let request = self.request.take();
        let stream = self.input.stream;
        async move {
            if !live {
                return Err("The Chat provider is no longer selected.");
            }
            let response = request
                .ok_or("This signed Chat call already used its physical slot.")?
                .send()
                .await
                .map_err(|_| "The signed Chat upstream request failed.")?;
            if !response.status().is_success() {
                let retry_after = response
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .filter(|value| {
                        !value.is_empty()
                            && value.len() <= 64
                            && value.bytes().all(|b| b.is_ascii_digit())
                    })
                    .map(str::to_owned);
                return Ok(Upstream::Rejected {
                    status: response.status().as_u16(),
                    retry_after,
                });
            }
            let expected = if stream {
                "text/event-stream"
            } else {
                "application/json"
            };
            if response.status().as_u16() != 200
                || !response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.split(';').next())
                    .is_some_and(|media| media.trim().eq_ignore_ascii_case(expected))
            {
                return Err("The signed Chat provider returned an unsupported content type.");
            }
            let request_id = response
                .headers()
                .get("x-request-id")
                .and_then(|v| v.to_str().ok())
                .filter(|value| !value.is_empty() && value.len() <= 300)
                .map(str::to_owned);
            let upstream = ProviderResponse {
                response,
                request_id,
            };
            Ok(if stream {
                Upstream::Stream(upstream)
            } else {
                Upstream::Json(upstream)
            })
        }
    }

    pub async fn read_json(
        &self,
        mut upstream: ProviderResponse,
    ) -> Result<JsonReply, &'static str> {
        let size_error = "The signed Chat JSON response exceeded its bound.";
        if upstream
            .response
            .content_length()
            .is_some_and(|size| size > JSON_LIMIT as u64)
        {
            return Err(size_error);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = upstream.chunk().await? {
            if chunk.len() > JSON_LIMIT.saturating_sub(bytes.len()) {
                return Err(size_error);
            }
            bytes.extend_from_slice(&chunk);
        }
        wire::json_reply(
            serde_json::from_slice(&bytes).map_err(|_| "Invalid signed Chat JSON reply.")?,
            self.input.count,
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
        frame: &Frame,
        progress: &mut Progress,
    ) -> Result<(), Error> {
        self.publish_message(
            tx,
            "chunk",
            STANDARD.encode(&frame.wire),
            frame.delta.as_deref(),
            progress,
        )
        .await
    }

    pub async fn publish_json(
        &self,
        tx: &mut Tx<'_>,
        reply: &JsonReply,
        progress: &mut Progress,
    ) -> Result<(), Error> {
        self.publish_message(
            tx,
            "body",
            STANDARD.encode(reply.body.to_string()),
            Some(&reply.text),
            progress,
        )
        .await
    }

    async fn publish_message(
        &self,
        tx: &mut Tx<'_>,
        phase: &str,
        data: String,
        text: Option<&str>,
        progress: &mut Progress,
    ) -> Result<(), Error> {
        let mut events = vec![object(
            json!({"kind":"wire","wire":{"phase":phase,"data":data}}),
        )];
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            if progress.first_token_at.is_none() {
                progress.first_token_at = Some(
                    query_scalar("SELECT to_jsonb(clock_timestamp()) #>> '{}'")
                        .fetch_one(&mut **tx)
                        .await?,
                );
            }
            let text = text.replace('\0', "");
            progress.text.push_str(&text);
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
        owned(tx, self.owner.clone())
            .await
            .map_err(|error| match error {
                crate::inference_lifecycle::Failure::Database(error) => error,
                _ => protocol("Signed Chat lost its terminal fence."),
            })?;
        let stopped = matches!(settlement, Settlement::Stopped);
        let (receipt, error) = match settlement {
            Settlement::Complete(receipt) => (Some(receipt), None),
            Settlement::Failed(error) => (None, Some(error)),
            Settlement::Stopped => (None, Some("The signed Chat client disconnected.")),
        };
        let usage = receipt
            .as_ref()
            .and_then(|r| r.usage.as_ref())
            .and_then(|value| accounting(value, self.model.model.rates));
        let trace = Trace {
            response_text: progress.text,
            reasoning: String::new(),
            tool_calls: Vec::new(),
            finish_reason: receipt.as_ref().map(|r| r.finish_reason.clone()),
            upstream_request_id: receipt
                .as_ref()
                .and_then(|r| r.request_id.clone())
                .or(request_id)
                .map(|id| id.replace('\0', "")),
            first_token_at: progress.first_token_at,
            raw_response: receipt.map(|r| r.raw.to_string()),
            error: error.map(str::to_owned),
            effective_model: Some(self.model.model.name.clone()),
        };
        settle_standalone_call(tx, settings, self.id.clone(), trace, usage, stopped)
            .await
            .map_err(Error::Protocol)?;
        let mut result = blank(&self.input.prompt, &self.input.instructions);
        result["success"] = json!(error.is_none());
        result["execution_time"] = json!(progress.seconds);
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

fn accounting(usage: &Value, rates: [Option<f64>; 3]) -> Option<Candidate> {
    let count = |value: &Value| value.as_u64().filter(|n| *n <= i32::MAX as u64);
    let input = count(&usage["prompt_tokens"])?;
    let output = count(&usage["completion_tokens"])?;
    let mut normalized = usage.clone();
    normalized["input_tokens"] = json!(input);
    normalized["output_tokens"] = json!(output);
    normalized["input_tokens_details"] = usage["prompt_tokens_details"].clone();
    normalized["output_tokens_details"] = usage["completion_tokens_details"].clone();
    Some(account_openai_usage(normalized, rates))
}
