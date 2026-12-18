use std::{convert::Infallible, future::Future, net::SocketAddr, time::Duration};

use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, Request, State, rejection::JsonRejection},
    handler::Handler,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Map, Value, json};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::{
    app::{
        harness::contracts::{AIResult, InferenceError, InferenceOrigin, UsageQuality},
        llm::{
            embedded_limit::{self, LimitError},
            model_admission::{AdmissionError, AdmittedModel, TokenPricing, admit_model},
            store::{
                CallAccounting, CallAdmission, DetachedCall, InferenceAuthority, InferenceStore,
                StoreError, check_gateway_attempt,
            },
        },
    },
    core::{
        http::AppState,
        params::{self, crypto::Encryption},
    },
};

use super::{
    EmbeddedAuthority, EmbeddedOrigin,
    wire::{Receipt, count_body_for_grant, encode_frame, journal_request, provider_body_for_grant},
};

const KEEPALIVE: Duration = Duration::from_secs(30);
const SSE: &str = "text/event-stream";
const MAX_COUNT_REPLY: usize = 16 * 1024;
const COUNT_TIMEOUT: Duration = Duration::from_secs(30);

use crate::app::llm::chat_proxy::anthropic;

/// Never retry an embedded credential as a user or accept it on a profile route.
pub(crate) fn routes() -> Router<AppState> {
    discovery_routes()
        .route("/api/llm/anthropic/v1/messages", post(dispatch))
        .route("/api/profile/anthropic/v1/messages", post(dispatch))
}

pub(crate) fn discovery_routes() -> Router<AppState> {
    Router::new()
        .route("/api/llm/anthropic/v1/models", get(dispatch))
        .route(
            "/api/llm/anthropic/v1/messages/count_tokens",
            post(dispatch),
        )
        .route(
            "/api/profile/anthropic/v1/messages/count_tokens",
            post(dispatch),
        )
}

async fn dispatch(State(state): State<AppState>, request: Request) -> Response {
    let path = request.uri().path();
    let profile = path.starts_with("/api/profile/");
    let models_route = path.ends_with("/models");
    let count = path.ends_with("/count_tokens");
    let token = anthropic::token(request.headers()).unwrap_or_default();
    if token.starts_with(super::WORK_TOKEN) || token.starts_with(super::DEEP_TOKEN) {
        if profile {
            return anthropic::error(StatusCode::FORBIDDEN);
        }
        if models_route {
            return models.call(request, state).await;
        }
        if count {
            return count_tokens.call(request, state).await;
        }
        return messages.call(request, state).await;
    }
    anthropic::serve(state, request, profile, models_route, count).await
}

async fn models(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<Value>, GatewayError> {
    let encryption = state
        .encryption
        .as_deref()
        .ok_or(InferenceError::Forbidden)?;
    let origin = EmbeddedOrigin::authenticate_request(encryption, peer, &headers, None)?;
    let mut transaction = state.pool.begin().await.map_err(StoreError::from)?;
    origin.authorize(&mut transaction, encryption).await?;
    transaction.commit().await.map_err(StoreError::from)?;
    let code = origin.gateway_model();
    Ok(Json(json!({
        "data": [{"type":"model", "id": code, "display_name": code, "created_at":"1970-01-01T00:00:00Z"}],
        "has_more": false, "first_id": code, "last_id": code,
    })))
}

async fn messages(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<Map<String, Value>>, JsonRejection>,
) -> Result<Response, GatewayError> {
    let Json(mut body) =
        body.map_err(|_| InferenceError::InvalidRequest("Invalid Claude Messages request."))?;
    let encryption = state
        .encryption
        .as_deref()
        .ok_or(InferenceError::Forbidden)?;
    let origin = EmbeddedOrigin::authenticate_request(encryption, peer, &headers, Some(&body))?;

    // Load provider configuration without retaining a domain row lock or a
    // second checkout from the SQL pool. Recheck the origin for the physical call.
    let (authority, model) = resolve_model(&state, &origin, encryption, &mut body, false).await?;

    let (body, tools) = provider_body_for_grant(
        body,
        &model.model_name,
        authority.reasoning_effort.as_deref(),
        origin.directory_access(),
        origin.image_stamp(),
    )?;
    let wire = serde_json::to_vec(&body)
        .map_err(|_| InferenceError::InvalidRequest("Invalid Claude Messages request."))?;
    let request = model
        .anthropic_request(false)?
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, SSE)
        .body(wire);
    let request = with_sdk_betas(request, &headers)?;
    let timeout_minutes = params::stored_value(&state.pool, "LLM_CALL_TIMEOUT_MINUTES")
        .await
        .map_err(StoreError::from)?
        .as_deref()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (1..=1440).contains(value))
        .unwrap_or(30);

    let store = InferenceStore::new(state.pool.clone());
    let (journal, result) = journal_request(&body, &authority);
    let mut transaction = state.pool.begin().await.map_err(StoreError::from)?;
    let live = origin
        .authorize_provider_io(
            &mut transaction,
            encryption,
            authority.requester_user_id,
            tools.clone(),
            &body,
        )
        .await?;
    embedded_limit::enforce(
        &mut transaction,
        live.run_id,
        live.agent_id,
        live.origin,
        live.purpose,
        live.request_limit,
    )
    .await
    .map_err(|error| match error {
        LimitError::InvalidClaim => InferenceError::Forbidden.into(),
        LimitError::Storage => InferenceError::Storage.into(),
        LimitError::Exhausted => GatewayError::RequestLimit,
    })?;
    let (call_scope, admission) = call_admission(&model, &live);
    let call = store
        .start_detached_call_in(
            &mut transaction,
            &call_scope,
            &journal,
            &admission,
            origin.claims.inference_attempt,
        )
        .await?;
    origin
        .authorize_provider_io(
            &mut transaction,
            encryption,
            authority.requester_user_id,
            tools.clone(),
            &body,
        )
        .await?;
    transaction.commit().await.map_err(StoreError::from)?;

    let call_id = call.id().to_string();
    let mut pending = PendingCall {
        store,
        call: Some(call),
        tool_journal: tools
            .requires_binding()
            .then(|| (state.pool.clone(), encryption.clone(), live.origin)),
        receipt: Receipt::new(result, tools),
        pricing: model.pricing,
        started: Instant::now(),
        deadline: Instant::now() + Duration::from_secs(timeout_minutes * 60),
        next_keepalive: Instant::now() + KEEPALIVE,
        shutdown: state.shutdown,
        settlement_cancelled: None,
    };
    pending.receipt.result.usage.requests = 1;
    let upstream = pending.await_transport(request.send()).await;
    let upstream = match upstream {
        Ok(wire)
            if wire.status().is_success()
                && wire
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .is_some_and(|content| {
                        content
                            .to_str()
                            .is_ok_and(|value| value.split(';').next() == Some(SSE))
                    }) =>
        {
            wire
        }
        Ok(wire) => {
            let error = if wire.status().is_success() {
                InferenceError::Protocol(
                    "The Claude upstream replied with an unexpected transport.",
                )
            } else if matches!(
                wire.status(),
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            ) {
                // A permanent input rejection must not become a retryable 502
                // at the SDK boundary. Never relay the provider's raw body.
                InferenceError::InvalidRequest("The Claude upstream rejected the model request.")
            } else {
                InferenceError::Provider("The Claude upstream rejected the model request.")
            };
            pending.failed(error).await?;
            return Err(error.into());
        }
        Err(error) => {
            pending.failed(error).await?;
            return Err(error.into());
        }
    };
    let mut response = stream_reply(upstream, pending);
    response.headers_mut().insert(
        "x-galaris-llm-call-id",
        HeaderValue::from_str(&call_id).map_err(|_| InferenceError::Storage)?,
    );
    Ok(response)
}

async fn count_tokens(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<Map<String, Value>>, JsonRejection>,
) -> Result<Json<Value>, GatewayError> {
    let Json(mut body) =
        body.map_err(|_| InferenceError::InvalidRequest("Invalid Claude token count request."))?;
    let encryption = state
        .encryption
        .as_deref()
        .ok_or(InferenceError::Forbidden)?;
    let origin = EmbeddedOrigin::authenticate_request(encryption, peer, &headers, Some(&body))?;
    let (authority, model) = resolve_model(&state, &origin, encryption, &mut body, true).await?;
    let (body, tools) = count_body_for_grant(
        body,
        &model.model_name,
        authority.reasoning_effort.as_deref(),
        origin.directory_access(),
        origin.image_stamp(),
    )?;
    let wire = serde_json::to_vec(&body)
        .map_err(|_| InferenceError::InvalidRequest("Invalid Claude token count request."))?;
    let request = model
        .anthropic_request(true)?
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .body(wire);
    let request = with_sdk_betas(request, &headers)?;

    // Counting does not generate a message or spend a logical model request.
    // Still revalidate the admitted attempt immediately before the wire call.
    let mut transaction = state.pool.begin().await.map_err(StoreError::from)?;
    let live = origin
        .authorize_provider_io(
            &mut transaction,
            encryption,
            authority.requester_user_id,
            tools.clone(),
            &body,
        )
        .await?;
    let (_, admission) = call_admission(&model, &live);
    let _ = check_gateway_attempt(
        &mut transaction,
        origin.claims.inference_attempt,
        live.requester_user_id,
        &admission,
        &json!(live.origin),
    )
    .await?;
    transaction.commit().await.map_err(StoreError::from)?;

    let count = async move {
        let failed = || InferenceError::Provider("The Claude upstream token count is unavailable.");
        let mut reply = request.send().await.map_err(|_| failed())?;
        if !reply.status().is_success() {
            return Err(failed());
        }
        let mut content = Vec::new();
        while let Some(bytes) = reply.chunk().await.map_err(|_| failed())? {
            if content.len().saturating_add(bytes.len()) > MAX_COUNT_REPLY {
                return Err(InferenceError::Protocol(
                    "The Claude token count reply is too large.",
                ));
            }
            content.extend_from_slice(&bytes);
        }
        let result: Value = serde_json::from_slice(&content).map_err(|_| failed())?;
        result["input_tokens"].as_u64().ok_or_else(failed)
    };
    let input_tokens = tokio::select! {
        _ = state.shutdown.cancelled() => return Err(InferenceError::Cancelled.into()),
        result = tokio::time::timeout(COUNT_TIMEOUT, count) => result.map_err(|_| InferenceError::Deadline)??,
    };
    Ok(Json(json!({"input_tokens": input_tokens})))
}

fn with_sdk_betas(
    request: reqwest::RequestBuilder,
    headers: &HeaderMap,
) -> Result<reqwest::RequestBuilder, InferenceError> {
    let mut betas = Vec::new();
    for header in headers.get_all("anthropic-beta") {
        let value = header
            .to_str()
            .map_err(|_| InferenceError::InvalidRequest("Invalid Claude beta header."))?;
        for beta in value.split(',').map(str::trim) {
            // These flags describe the pinned Claude CLI's text and thinking
            // protocol. Account, billing, delegation and tool flags are not sent.
            if matches!(
                beta,
                "claude-code-20250219"
                    | "interleaved-thinking-2025-05-14"
                    | "context-management-2025-06-27"
                    | "thinking-token-count-2026-05-13"
                    | "effort-2025-11-24"
                    | "thinking-display-updates-2026-08-18"
            ) && !betas.contains(&beta)
            {
                betas.push(beta);
            }
        }
    }
    Ok(if betas.is_empty() {
        request
    } else {
        request.header("anthropic-beta", betas.join(","))
    })
}

async fn resolve_model(
    state: &AppState,
    origin: &EmbeddedOrigin,
    encryption: &Encryption,
    body: &mut Map<String, Value>,
    count_only: bool,
) -> Result<(EmbeddedAuthority, AdmittedModel), GatewayError> {
    let mut transaction = state.pool.begin().await.map_err(StoreError::from)?;
    let authority = origin.authorize(&mut transaction, encryption).await?;
    if let Some(grant) = origin.claims.work_tools {
        let super::Scope::Work(work) = origin.scope else {
            return Err(InferenceError::Forbidden.into());
        };
        let context = super::Context::Work {
            claim: origin.work_claim(work),
            lease_token: origin.claims.work_lease_token.ok_or(InferenceError::Forbidden)?,
        };
        // CLI declarations are untrusted, including on the token counting route.
        let definitions = Box::pin(grant.recheck(&mut transaction, &context, encryption)).await?;
        for entry in body.get_mut("tools").and_then(Value::as_array_mut).into_iter().flatten() {
            let name = entry["name"].as_str().and_then(|s| s.strip_prefix("mcp__galaris__"))
                .ok_or(InferenceError::Forbidden)?;
            let tool = definitions.iter().find(|d| d.name == name).ok_or(InferenceError::Forbidden)?;
            entry["description"] = json!(tool.description);
            entry["input_schema"] = tool.schema.clone();
        }
    }
    transaction.commit().await.map_err(StoreError::from)?;
    let model = if count_only {
        crate::app::llm::model_admission::admit_model_for_count(
            &state.pool,
            Some(encryption),
            authority.model_id,
            authority.requester_user_id,
        )
        .await?
    } else {
        admit_model(
            &state.pool,
            Some(encryption),
            authority.model_id,
            authority.requester_user_id,
        )
        .await?
    };
    if model.model_code != authority.model_code {
        return Err(InferenceError::Forbidden.into());
    }
    Ok((authority, model))
}

fn call_admission<'a>(
    model: &'a AdmittedModel,
    authority: &'a EmbeddedAuthority,
) -> (InferenceAuthority, CallAdmission<'a>) {
    let (work_id, work_attempt_id, deep_session_id, deep_submission_id) = match authority.origin {
        InferenceOrigin::Work {
            work_id,
            attempt_id,
        } => (Some(work_id), Some(attempt_id), None, None),
        InferenceOrigin::Deep {
            session_id,
            submission_id,
        } => (None, None, Some(session_id), Some(submission_id)),
        _ => unreachable!("only a validated embedded origin can admit a physical call"),
    };
    (
        InferenceAuthority {
            requester_user_id: authority.requester_user_id,
            source_kind: Some(
                if work_id.is_some() {
                    "work"
                } else {
                    "deep_submission"
                }
                .into(),
            ),
            source_id: Some(work_id.unwrap_or(authority.run_id).to_string()),
            messenger_origin: deep_session_id.is_some(),
            ..InferenceAuthority::default()
        },
        CallAdmission {
            llm_id: authority.model_id,
            provider_id: model.provider_id,
            priority: 2,
            provider_name: &model.provider_name,
            provider_code: model.provider_code.as_deref(),
            model: &model.model_name,
            run_id: authority.run_id,
            work_id,
            work_attempt_id,
            conversation_round_id: None,
            deep_session_id,
            deep_submission_id,
            agent_id: Some(authority.agent_id),
            purpose: authority.purpose,
            codex: None,
        },
    )
}

fn stream_reply(mut upstream: reqwest::Response, mut pending: PendingCall) -> Response {
    let stream = async_stream::stream! {
        let failure = 'events: loop {
            let bytes = match pending.await_transport(upstream.chunk()).await {
                Ok(Some(bytes)) => bytes,
                Ok(None) => break InferenceError::Protocol("The Claude upstream closed before its final event."),
                Err(error) => break error,
            };
            let frames = match pending.receipt.frames(&bytes) {
                Ok(frames) => frames,
                Err(error) => break error,
            };
            for frame in frames {
                let observed = pending.receipt.observe(&frame);
                match observed {
                    Ok(Some(message)) => {
                        let call = pending.call.as_ref().expect("nonterminal stream has an active call");
                        if let Err(error) = pending.store.append_detached_message(call, &message).await {
                            log_store(&error);
                            break 'events InferenceError::Storage;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => break 'events error,
                }
                if pending.receipt.is_terminal() {
                    if let Err(error) = pending.finish(false).await {
                        break 'events error;
                    }
                    yield Ok::<_, Infallible>(encode_frame(&frame));
                    return;
                }
                yield Ok::<_, Infallible>(encode_frame(&frame));
            }
        };
        let error = pending.failed(failure).await.err().unwrap_or(failure);
        yield Ok::<_, Infallible>(format!("event: error\ndata: {}\n\n",
            envelope(GatewayError::Inference(error).classification().1, &error.to_string())));
    };
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(SSE)),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            (
                header::HeaderName::from_static("x-accel-buffering"),
                HeaderValue::from_static("no"),
            ),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

struct PendingCall {
    tool_journal: Option<(sqlx::PgPool, Encryption, InferenceOrigin)>,
    store: InferenceStore,
    call: Option<DetachedCall>,
    receipt: Receipt,
    pricing: TokenPricing,
    started: Instant,
    deadline: Instant,
    next_keepalive: Instant,
    shutdown: CancellationToken,
    settlement_cancelled: Option<bool>,
}

impl PendingCall {
    async fn await_transport<T>(
        &mut self,
        future: impl Future<Output = Result<T, reqwest::Error>>,
    ) -> Result<T, InferenceError> {
        tokio::pin!(future);
        loop {
            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => return Err(InferenceError::Cancelled),
                _ = sleep_until(self.deadline) => return Err(InferenceError::Deadline),
                _ = sleep_until(self.next_keepalive) => {
                    let call = self.call.as_ref().ok_or(InferenceError::Storage)?;
                    self.store.renew_detached_call(call).await.map_err(|error| {
                        log_store(&error);
                        InferenceError::Storage
                    })?;
                    self.next_keepalive = Instant::now() + KEEPALIVE;
                }
                result = &mut future => {
                    return result.map_err(|error| if error.is_timeout() {
                        InferenceError::Deadline
                    } else {
                        InferenceError::Provider("The Claude upstream is unavailable.")
                    });
                }
            }
        }
    }

    async fn finish(&mut self, cancelled: bool) -> Result<(), InferenceError> {
        let call = self.call.as_ref().ok_or(InferenceError::Storage)?;
        if let Some((pool, key, origin)) = self.tool_journal.take()
            && self.receipt.result.success
            && !cancelled
            && self.receipt.finish_reason.as_deref() == Some("tool_use")
        {
            let messages = &self.receipt.result.messages;
            match origin {
                InferenceOrigin::Work { .. } => {
                    crate::app::mcp::native::console::work::attest(
                        &pool,
                        &key,
                        call.id(),
                        messages,
                    )
                    .await?;
                }
                InferenceOrigin::Deep { submission_id, .. } => {
                    crate::app::conversation::deep_tools::accounting::propose(
                        &pool,
                        &key,
                        call.id(),
                        submission_id,
                        messages,
                    )
                    .await?;
                }
                _ => return Err(InferenceError::Forbidden),
            }
        }
        self.settlement_cancelled = Some(cancelled);
        let result = &mut self.receipt.result;
        result.execution_time = self.started.elapsed().as_secs_f64();
        let accounting = accounting(self.pricing, result, self.receipt.finish_reason.clone());
        self.store
            .settle_detached_call(call, result, accounting, cancelled)
            .await
            .map_err(|error| {
                log_store(&error);
                InferenceError::Storage
            })?;
        self.call.take();
        Ok(())
    }

    async fn failed(&mut self, error: InferenceError) -> Result<(), InferenceError> {
        let cancelled = self.settlement_cancelled.unwrap_or_else(|| {
            self.receipt.preserve_partial();
            self.receipt.result.fail(error);
            error == InferenceError::Cancelled
        });
        self.finish(cancelled).await
    }
}

impl Drop for PendingCall {
    fn drop(&mut self) {
        let Some(call) = self.call.take() else { return };
        let store = self.store.clone();
        let cancelled = self.settlement_cancelled.unwrap_or_else(|| {
            self.receipt.preserve_partial();
            self.receipt.result.fail(InferenceError::Cancelled);
            true
        });
        let mut result = self.receipt.result.clone();
        result.execution_time = self.started.elapsed().as_secs_f64();
        let accounting = accounting(
            self.pricing,
            &mut result,
            self.receipt.finish_reason.clone(),
        );
        // HTTP disconnect can drop an unpolled reply. The terminal write owns
        // only its call, while expired permits recover after process death.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Err(error) = store
                    .settle_detached_call(&call, &result, accounting, cancelled)
                    .await
                {
                    if !matches!(error, StoreError::LostLease) {
                        log_store(&error);
                    }
                }
            });
        }
    }
}

fn accounting(
    pricing: TokenPricing,
    result: &mut AIResult,
    finish_reason: Option<String>,
) -> CallAccounting {
    let estimate = pricing.cost(&result.usage);
    result.usage.cost_quality = match (estimate, result.usage.token_quality) {
        (Some(_), UsageQuality::Exact | UsageQuality::Estimated) => UsageQuality::Estimated,
        (Some(_), UsageQuality::Partial) => UsageQuality::Partial,
        _ => UsageQuality::Unknown,
    };
    let cost = estimate.unwrap_or_default();
    result.cost = cost;
    result.usage.cost = cost;
    CallAccounting {
        cost,
        inference_cost: cost,
        cost_estimated: true,
        is_subscription: false,
        finish_reason,
        cost_evidence: Some(pricing.evidence(&result.usage)),
    }
}

enum GatewayError {
    Inference(InferenceError),
    RequestLimit,
    Capacity,
}

impl From<InferenceError> for GatewayError {
    fn from(error: InferenceError) -> Self {
        Self::Inference(error)
    }
}

impl From<StoreError> for GatewayError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Admission(
                AdmissionError::ProviderCapacity | AdmissionError::BudgetBusy,
            ) => Self::Capacity,
            StoreError::Admission(error) => Self::Inference(error.inference_error()),
            StoreError::LostLease | StoreError::NotFound => {
                Self::Inference(InferenceError::Forbidden)
            }
            error => {
                log_store(&error);
                Self::Inference(InferenceError::Storage)
            }
        }
    }
}

impl GatewayError {
    fn classification(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Inference(InferenceError::Forbidden) => {
                (StatusCode::FORBIDDEN, "permission_error")
            }
            Self::Inference(InferenceError::ModelNotFound) => {
                (StatusCode::NOT_FOUND, "not_found_error")
            }
            Self::Inference(InferenceError::InvalidRequest(_)) => {
                (StatusCode::BAD_REQUEST, "invalid_request_error")
            }
            Self::Inference(InferenceError::Deadline) => {
                (StatusCode::GATEWAY_TIMEOUT, "timeout_error")
            }
            Self::Inference(InferenceError::Cancelled | InferenceError::Unavailable(_)) => {
                (StatusCode::SERVICE_UNAVAILABLE, "overloaded_error")
            }
            Self::Inference(InferenceError::Storage) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "api_error")
            }
            Self::Inference(InferenceError::BudgetExhausted)
            | Self::Capacity
            | Self::RequestLimit => (StatusCode::TOO_MANY_REQUESTS, "rate_limit_error"),
            Self::Inference(_) => (StatusCode::BAD_GATEWAY, "api_error"),
        }
    }
}

impl IntoResponse for GatewayError {
    fn into_response(self) -> Response {
        let (status, kind) = self.classification();
        let detail = match self {
            Self::Inference(error) => error.to_string(),
            Self::RequestLimit => {
                "The embedded execution has reached its model request limit.".into()
            }
            Self::Capacity => "The admitted model currently has no available capacity.".into(),
        };
        let mut response = (status, Json(envelope(kind, &detail))).into_response();
        if matches!(
            status,
            StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
        ) {
            response
                .headers_mut()
                .insert("x-should-retry", HeaderValue::from_static("false"));
        }
        response
    }
}

fn envelope(kind: &str, message: &str) -> Value {
    json!({"type": "error", "error": {"type": kind, "message": message}})
}

fn log_store(error: &StoreError) {
    tracing::warn!(%error, "Embedded Claude call journal failed");
}
