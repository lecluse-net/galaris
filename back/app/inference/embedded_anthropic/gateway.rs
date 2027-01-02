use crate::app::inference::rig::ModelDriver;
use crate::app::inference::work_calls::WorkCalls;
use crate::modules::Turns;
use crate::inference_bindings::Bindings;
use crate::app::inference::tool_adapter::ToolAdapter;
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
use futures_util::{StreamExt, stream::BoxStream};
use serde_json::{Map, Value, json};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::{
    app::{
        inference::contracts::{AIResult, InferenceError, InferenceOrigin, UsageQuality},
        inference::{
            context_warning::{ContextWarning, content, json_tokens},
            embedded_limit::{self, LimitError},
            worker::{arbitration::Ticket, call_timeout_minutes},
            model_admission::{
                AdmissionError, AdmittedModel, TokenPricing, admit_model, anthropic_still_saturated,
            },
            store::{
                CallAccounting, CallAdmission, DetachedCall, InferenceAuthority, InferenceStore,
                GatewayFallback, StoreError, check_gateway_attempt,
            },
        },
    },
    core::{
        http::AppState,
        crypto::Encryption,
    },
};

use super::{
    EmbeddedAuthority, EmbeddedOrigin, translated,
    wire::{Receipt, count_body_for_grant, encode_frame, journal_request, provider_body_for_grant},
};

const KEEPALIVE: Duration = Duration::from_secs(30);
const SSE: &str = "text/event-stream";
const CALL_PRIORITY: i32 = 2;

use crate::app::inference::chat_proxy::anthropic;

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

// Scoped to a single Work HTTP request, including awaits and queue retries.
// Only server-defined stages and an authenticated Work ID may reach the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WorkDiagnostic {
    pub(super) work: Option<uuid::Uuid>,
    pub(super) stage: &'static str,
}

tokio::task_local! {
    static DIAGNOSTIC: std::cell::Cell<WorkDiagnostic>;
}

pub(super) fn stage(stage: &'static str) {
    let _ = DIAGNOSTIC.try_with(|current| {
        current.set(WorkDiagnostic { stage, ..current.get() });
    });
}

pub(super) fn authenticated(scope: super::Scope) {
    if let super::Scope::Work(id) = scope {
        let _ = DIAGNOSTIC.try_with(|current| {
            current.set(WorkDiagnostic { work: Some(id), stage: "work_authorization" });
        });
    }
}

pub(super) async fn diagnose(
    request: impl Future<Output = Response>,
    report: impl FnOnce(WorkDiagnostic),
) -> Response {
    let initial = WorkDiagnostic { work: None, stage: "authentication" };
    DIAGNOSTIC.scope(std::cell::Cell::new(initial), async {
        let response = request.await;
        if response.status() == StatusCode::FORBIDDEN {
            report(DIAGNOSTIC.with(std::cell::Cell::get));
        }
        response
    }).await
}

async fn dispatch(State(state): State<AppState>, request: Request) -> Response {
    let path = request.uri().path();
    let profile = path.starts_with("/api/profile/");
    let models_route = path.ends_with("/models");
    let count = path.ends_with("/count_tokens");
    let token = anthropic::token(request.headers()).unwrap_or_default();
    if token.starts_with(super::WORK_TOKEN) || token.starts_with(super::DEEP_TOKEN) {
        let work = token.starts_with(super::WORK_TOKEN);
        let handle = async move {
            if profile {
                stage("profile_route");
                return anthropic::error(StatusCode::FORBIDDEN);
            }
            if models_route {
                return models.call(request, state).await;
            }
            if count {
                return count_tokens.call(request, state).await;
            }
            messages.call(request, state).await
        };
        if !work {
            return handle.await;
        }
        let route = if count {
            "count_tokens"
        } else if models_route {
            "models"
        } else {
            "messages"
        };
        return diagnose(handle, |diagnostic| {
            tracing::warn!(
                route, stage = diagnostic.stage,
                work_id = diagnostic.work.as_ref().map(tracing::field::display),
                status = 403, "Claude Agent Work gateway denied request"
            );
        }).await;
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
    authenticated(origin.scope);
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
    authenticated(origin.scope);

    // Load provider configuration without retaining a domain row lock or a
    // second checkout from the SQL pool. Recheck the origin for the physical call.
    let (mut authority, mut model, removed) =
        resolve_model(&state, &origin, encryption, &mut body, false).await?;

    stage("request_body");
    let (mut body, mut tools) = provider_body_for_grant(
        body,
        &model.model_name,
        authority.reasoning_effort.as_deref(),
        origin.directory_access(),
        origin.image_stamp(),
    )?;
    remove_denied_tools(&mut body, &mut tools, &removed);
    deep_inventory(&mut body, &tools, &authority)?;
    if let InferenceOrigin::Deep { submission_id, .. } = authority.origin {
        let declared = body.get("tools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let skill_count = declared.iter().filter_map(|tool| tool["name"].as_str())
            .filter(|name| name.starts_with("mcp__galaris__skill_") && name.ends_with("_read_file")).count();
        tracing::info!(%submission_id, tool_count = declared.len(), skill_count, "Deep provider catalogue");
    }
    let mut fallback = None;
    while !model.native_messages() {
        stage("provider_translation");
        let input = translated::prepare(&body, &model, &authority)?;
        let (id, mut pending) = admit_generation(state.clone(), origin.clone(), authority.clone(), &model,
            body.clone(), tools.clone(), fallback.as_ref()).await?;
        let call = pending.call.as_ref().ok_or(InferenceError::Storage)?.id();
        let cancel = pending.shutdown.child_token();
        let mut diagnostics = Map::new();
        let store = pending.store.clone();
        let response = pending.await_transport(async {
            Ok(translated::stream(input, &model, call, cancel, &mut diagnostics, &store).await)
        }).await;
        pending.receipt.result.metadata.extend(diagnostics);
        let upstream = match response {
            Ok(Ok(stream)) => stream,
            Err(error) => {
                pending.failed(error).await?;
                return Err(error.into());
            }
            Ok(Err(reason)) => {
                let error = InferenceError::Provider("The model provider rejected the request.");
                pending.failed(error).await?;
                drop(pending);
                if fallback.is_some() || !matches!(origin.scope, super::Scope::Work(_)) {
                    return Err(error.into());
                }
                stage("fallback_model");
                let backup = sqlx::query_scalar::<_, Option<sqlx::types::Json<crate::app::llm::profile_selection::FallbackModel>>>(
                    "SELECT i.request->'gateway_fallback' FROM llm_inference_attempts a
                     JOIN llm_inferences i ON i.id=a.inference_id WHERE a.id=$1 AND a.status='running'")
                    .bind(origin.claims.inference_attempt).fetch_optional(&state.pool).await
                    .map_err(StoreError::from)?.flatten().ok_or(error)?.0;
                model = admit_model(&state.pool, Some(encryption), backup.llm_id, authority.requester_user_id).await?;
                authority.model_id = backup.llm_id;
                authority.model_code = model.model_code.clone();
                authority.reasoning_effort = backup.reasoning_effort.clone();
                body.insert("model".into(), json!(model.model_name));
                body.remove("output_config");
                if let Some(effort) = &backup.reasoning_effort {
                    body.insert("output_config".into(), json!({"effort":effort}));
                }
                fallback = Some(GatewayFallback { primary: call, model: backup, reason });
                continue;
            }
        };
        let mut response = stream_reply(upstream, pending);
        response.headers_mut().insert("x-galaris-llm-call-id",
            HeaderValue::from_str(&id).map_err(|_| InferenceError::Storage)?);
        return Ok(response);
    }
    stage("provider_request");
    let wire = serde_json::to_vec(&body)
        .map_err(|_| InferenceError::InvalidRequest("Invalid Claude Messages request."))?;
    let request = model
        .anthropic_request(false)?
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, SSE)
        .body(wire);
    let request = with_sdk_betas(request, &headers).map_err(InferenceError::from)?;
    let (call_id, mut pending) =
        admit_generation(state, origin, authority, &model, body, tools, fallback.as_ref()).await?;
    let upstream = pending.await_transport(async { request.send().await.map_err(transport_error) }).await;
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
            if wire.status().is_client_error() || wire.status().is_server_error() {
                pending.receipt.result.metadata.insert(
                    "provider_http_status".into(), json!(wire.status().as_u16()),
                );
            }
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
    let chunks = futures_util::stream::try_unfold(upstream, |mut reply| async move {
        Ok(reply.chunk().await.map_err(transport_error)?.map(|bytes| (bytes.to_vec(), reply)))
    });
    let mut response = stream_reply(Box::pin(chunks), pending);
    response.headers_mut().insert(
        "x-galaris-llm-call-id",
        HeaderValue::from_str(&call_id).map_err(|_| InferenceError::Storage)?,
    );
    Ok(response)
}

async fn admit_generation(
    state: AppState,
    origin: EmbeddedOrigin,
    authority: EmbeddedAuthority,
    model: &AdmittedModel,
    mut body: Map<String, Value>,
    tools: super::Tools,
    fallback: Option<&GatewayFallback>,
) -> Result<(String, PendingCall), GatewayError> {
    let encryption = state.encryption.as_deref().ok_or(InferenceError::Forbidden)?;
    let timeout = Duration::from_secs(
        u64::from(call_timeout_minutes(&state.pool).await.map_err(StoreError::from)?) * 60,
    );

    let store = InferenceStore::new(state.pool.clone());
    let (journal, result) = journal_request(&body, &authority);
    // The local SDK must not resend a model request after a server crash.
    // Wait only before physical admission, while an earlier owner may still
    // hold the provider's last permit. A refusal by any other guard is final.
    let ticket = Ticket::embedded(authority.requester_user_id, authority.run_id, model.provider_id);
    let mut control = match authority.origin {
        InferenceOrigin::Work { work_id, .. } => Some((crate::app::inference::source_requests::sources().work_control)(&state.pool, work_id)),
        _ => None,
    };
    let queue_deadline = Instant::now() + timeout;
    let mut waited = false;
    let mut retry_work_tools = false;
    let (call, live, pricing) = loop {
        stage("queue_authorization");
        if state.shutdown.is_cancelled() {
            return Err(InferenceError::Cancelled.into());
        }
        if Instant::now() >= queue_deadline {
            return Err(GatewayError::Capacity);
        }
        if !ticket.try_turn() {
            waited = true;
            tokio::select! {
                biased;
                _ = state.shutdown.cancelled() => return Err(InferenceError::Cancelled.into()),
                _ = sleep_until(queue_deadline) => return Err(GatewayError::Capacity),
                _ = async { if let Some(work) = &mut control { work.changed().await } }, if control.is_some() => {
                    let mut tx = state.pool.begin().await.map_err(StoreError::from)?;
                    let live = origin.authorize(&mut tx, encryption).await?;
                    if live.requester_user_id != authority.requester_user_id {
                        return Err(InferenceError::Forbidden.into());
                    }
                    tx.commit().await.map_err(StoreError::from)?;
                }
                _ = ticket.wake() => {}
            }
            continue;
        }
        let mut transaction = state.pool.begin().await.map_err(StoreError::from)?;
        // After a locked refusal, a release for another priority or a recovery
        // wake may still leave this class full. Only defer on this hint. Any
        // chance of dispatch requires the complete grant and history again.
        let still_full = retry_work_tools
            && anthropic_still_saturated(
                &mut transaction,
                model.provider_id,
                authority.model_id,
                CALL_PRIORITY,
                authority.requester_user_id,
            )
            .await?;
        let live = if still_full {
            let live = origin.authorize(&mut transaction, encryption).await?;
            if live.requester_user_id != authority.requester_user_id {
                return Err(InferenceError::Forbidden.into());
            }
            live
        } else {
            origin
                .authorize_provider_io(
                    &mut transaction,
                    encryption,
                    authority.requester_user_id,
                    tools.clone(),
                    &body,
                )
                .await?
        };
        // A verified alternate completes the request already counted for the primary.
        if fallback.is_none() {
            stage("request_allowance");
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
        }
        stage("call_admission");
        let (call_scope, admission) = call_admission(model, &authority);
        if still_full {
            let _ = check_gateway_attempt(
                &mut transaction,
                origin.claims.inference_attempt,
                live.requester_user_id,
                &admission,
                &journal["origin"],
                fallback,
            )
            .await?;
            live.ensure_unexpired(&mut transaction).await?;
            transaction.rollback().await.map_err(StoreError::from)?;
            ticket.defer(true);
            continue;
        }
        model.lock_signed_registry(&mut transaction).await.map_err(StoreError::from)?;
        let call = match store
            .start_gateway_call_in(
                &mut transaction,
                &call_scope,
                &journal,
                &admission,
                origin.claims.inference_attempt,
                fallback,
            )
            .await
        {
            Ok(call) => call,
            Err(StoreError::Admission(AdmissionError::ProviderCapacity)) => {
                transaction.rollback().await.map_err(StoreError::from)?;
                ticket.defer(true);
                waited = true;
                retry_work_tools = origin.claims.work_tools.is_some();
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        stage("model_recheck");
        model.recheck_signed(&mut transaction).await?;
        let pricing = if waited {
            model.queued_gateway_pricing(
                &mut transaction,
                encryption,
                authority.model_id,
                authority.requester_user_id,
            ).await?
        } else {
            model.pricing
        };
        origin
            .authorize_provider_io(
                &mut transaction,
                encryption,
                authority.requester_user_id,
                tools.clone(),
                &body,
            )
            .await?;
        if state.shutdown.is_cancelled() {
            return Err(InferenceError::Cancelled.into());
        }
        transaction.commit().await.map_err(StoreError::from)?;
        ticket.admitted();
        break (call, live, pricing);
    };
    drop(control);

    let call_id = call.id();
    let mut pending = PendingCall {
        _ticket: ticket,
        store,
        call: Some(call),
        // Only retain the declarations rebuilt by resolve_model and the
        // directory policy. The original SDK declarations are untrusted.
        declarations: body.remove("tools"),
        tool_journal: tools
            .requires_binding()
            .then(|| (state.pool.clone(), encryption.clone(), live.origin)),
        receipt: Receipt::new(result, tools),
        pricing,
        started: Instant::now(),
        deadline: Instant::now() + timeout,
        next_keepalive: Instant::now() + KEEPALIVE,
        shutdown: state.shutdown,
        settlement_cancelled: None,
    };
    pending.receipt.result.usage.requests = 1;
    // Keep the settlement guard alive across the optional journal write.
    if model.native_messages() {
        let warning = ContextWarning::check(model.driver.context_window(), || {
            let instructions = body.get("system").map_or(0, |system| 4 + content(system));
            let messages = body.get("messages").and_then(Value::as_array).into_iter().flatten()
                .map(|message| 4 + content(&message["content"])).sum::<u64>();
            3 + instructions + messages + pending.declarations.as_ref().map_or(0, json_tokens)
        });
        pending.store.warn_context(call_id, authority.model_id, warning).await;
    }
    Ok((call_id.to_string(), pending))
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
    authenticated(origin.scope);
    let (authority, model, removed) =
        resolve_model(&state, &origin, encryption, &mut body, true).await?;
    stage("request_body");
    let (mut body, mut tools) = count_body_for_grant(
        body,
        &model.model_name,
        authority.reasoning_effort.as_deref(),
        origin.directory_access(),
        origin.image_stamp(),
    )?;
    remove_denied_tools(&mut body, &mut tools, &removed);
    deep_inventory(&mut body, &tools, &authority)?;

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
    stage("count_admission");
    let (_, admission) = call_admission(&model, &live);
    let _ = check_gateway_attempt(
        &mut transaction,
        origin.claims.inference_attempt,
        live.requester_user_id,
        &admission,
        &json!(live.origin),
        None,
    )
    .await?;
    transaction.commit().await.map_err(StoreError::from)?;

    stage("count_request");
    if !model.native_messages() {
        stage("count_translation");
        let (_, api) = translated::translate(body)?;
        return Ok(Json(json!({"input_tokens":api.estimated_tokens})));
    }
    let wire = serde_json::to_vec(&body)
        .map_err(|_| InferenceError::InvalidRequest("Invalid Claude token count request."))?;
    let request = with_sdk_betas(model.anthropic_request(true)?
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json").body(wire), &headers).map_err(InferenceError::from)?;
    let count = async move {
        let failed = || InferenceError::Provider("The Claude upstream token count is unavailable.");
        let mut reply = request.send().await.map_err(|_| failed())?;
        if !reply.status().is_success() {
            return Err(failed());
        }
        let mut content = Vec::new();
        while let Some(bytes) = reply.chunk().await.map_err(|_| failed())? {
            content.try_reserve(bytes.len()).map_err(|_| failed())?;
            content.extend_from_slice(&bytes);
        }
        let result: Value = serde_json::from_slice(&content).map_err(|_| failed())?;
        result["input_tokens"].as_u64().ok_or_else(failed)
    };
    let input_tokens = tokio::select! {
        _ = state.shutdown.cancelled() => return Err(InferenceError::Cancelled.into()),
        result = count => result?,
    };
    Ok(Json(json!({"input_tokens": input_tokens})))
}

use crate::app::inference::provider_wire::messages::with_sdk_betas;

/// Validate the full signed SDK catalogue first. A permanently denied tool
/// may still occur in history, but must be absent from the provider request
/// and from the set of names accepted in the next provider response.
fn remove_denied_tools(
    body: &mut Map<String, Value>,
    tools: &mut super::Tools,
    removed: &[String],
) {
    if removed.is_empty() {
        return;
    }
    if let super::Tools::Work {
        names, advertised, ..
    } = tools
    {
        let names = std::sync::Arc::make_mut(names);
        for name in removed {
            names.remove(name);
        }
        if names.is_empty() {
            *advertised = false;
            body.remove("tools");
            body.remove("tool_choice");
        } else if let Some(items) = body.get_mut("tools").and_then(Value::as_array_mut) {
            items.retain(|entry| {
                entry["name"]
                    .as_str()
                    .and_then(|name| name.strip_prefix("mcp__galaris__"))
                    .is_some_and(|name| names.contains(name))
            });
        }
    }
}

// A retained transcript can describe an older, smaller catalogue. Rebuild
// this instruction from the validated names on each physical request.
fn deep_inventory(
    body: &mut Map<String, Value>,
    tools: &super::Tools,
    authority: &EmbeddedAuthority,
) -> Result<(), InferenceError> {
    let super::Tools::Work { advertised: true, names, .. } = tools else { return Ok(()) };
    if !matches!(authority.origin, InferenceOrigin::Deep { .. }) { return Ok(()); }
    let inventory = names.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
    let mut instruction = format!(
        "\n\nGalaris tools available for this turn ({}) — {inventory}. \
         Use the current tool declarations even if earlier messages describe different capabilities. \
         Some actions require approval. Report an action as complete only after its tool confirms it.",
        names.len()
    );
    if names.iter().any(|name| name.starts_with("skill_") && name.ends_with("_read_file")) {
        instruction.push_str(" Each skill_*_read_file tool above is an available Galaris skill. Call it with {} to list files or with path SKILL.md to read its guide.");
    }
    if names.contains("services_list") {
        instruction.push_str(" For questions about available services or tools, call services_list for the current inventory.");
    }
    if names.contains("mcp_list_tools") {
        instruction.push_str(" Use mcp_list_tools for each connected MCP service to discover its individual tools and schemas, then mcp_call_tool to invoke one.");
    }
    match body.entry("system").or_insert_with(|| json!([])) {
        Value::Array(blocks) => blocks.push(json!({"type":"text","text":instruction})),
        Value::String(system) => system.push_str(&instruction),
        _ => return Err(InferenceError::Forbidden),
    }
    Ok(())
}

async fn resolve_model(
    state: &AppState,
    origin: &EmbeddedOrigin,
    encryption: &Encryption,
    body: &mut Map<String, Value>,
    count_only: bool,
) -> Result<(EmbeddedAuthority, AdmittedModel, Vec<String>), GatewayError> {
    let mut removed = Vec::new();
    let mut transaction = state.pool.begin().await.map_err(StoreError::from)?;
    let authority = origin.authorize(&mut transaction, encryption).await?;
    if let Some(grant) = origin.claims.work_tools {
        let context = origin.tool_context(authority.requester_user_id, encryption)?;
        // CLI declarations are untrusted, including on the token counting route.
        stage("tool_catalogue");
        let definitions = Box::pin(Bindings::recheck(grant,&mut transaction, &context, encryption)).await?;
        if matches!(origin.scope, super::Scope::Work(_)) {
            stage("tool_result_format");
            super::wire::normalize_results(body)?;
            stage("receipt_restoration");
            Box::pin(Bindings::restore(grant,&mut transaction, &context, encryption,
                origin.claims.restored_tools, body, &definitions)).await?;
        }
        stage("tool_declarations");
        for entry in body.get_mut("tools").and_then(Value::as_array_mut).into_iter().flatten() {
            let name = entry["name"].as_str().and_then(|s| s.strip_prefix("mcp__galaris__"))
                .ok_or(InferenceError::Forbidden)?;
            let Some(tool) = definitions.iter().map(Bindings::declaration).find(|d| d.0 == name) else {
                removed.push(name.to_owned());
                continue;
            };
            entry["description"] = json!(tool.1);
            entry["input_schema"] = tool.2.clone();
        }
    }
    stage("model_lineage");
    let gateway = if let Some(inference_attempt) = origin.claims.inference_attempt
        && let Some(requester) = authority.requester_user_id
        && crate::app::inference::model_admission::gateway_codex(
            &mut transaction, inference_attempt, requester, &authority,
        ).await?
    {
        let work_attempt = if let super::Scope::Work(work) = origin.scope {
            Turns::check_model_lineage(&mut transaction, work, requester).await?;
            Some(origin.claims.attempt_id)
        } else {
            None
        };
        Some(super::GatewaySource { requester, scope: origin.scope, work_attempt, model: authority.model_id,
            agent: authority.agent_id, run: authority.run_id, inference_attempt })
    } else { None };
    transaction.commit().await.map_err(StoreError::from)?;
    stage("model_admission");
    let model = if count_only {
        crate::app::inference::model_admission::admit_model_for_count(
            &state.pool, Some(encryption), &authority, gateway,
        )
        .await?
    } else if let Some(source) = gateway {
        use crate::app::inference::model_admission::{admit_work_model, WorkSource};
        admit_work_model(&state.pool, Some(encryption), authority.model_id,
            &WorkSource::Gateway(source), None).await?
    } else {
        admit_model(
            &state.pool,
            Some(encryption),
            authority.model_id,
            authority.requester_user_id,
        )
        .await?
    };
    stage("model_identity");
    if model.model_code != authority.model_code {
        return Err(InferenceError::Forbidden.into());
    }
    Ok((authority, model, removed))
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
            priority: CALL_PRIORITY,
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
            codex: model.codex.as_ref(),
        },
    )
}

fn transport_error(error: reqwest::Error) -> InferenceError {
    if error.is_timeout() { InferenceError::Deadline }
    else { InferenceError::Provider("The Claude upstream is unavailable.") }
}

fn stream_reply(mut upstream: BoxStream<'static, Result<Vec<u8>, InferenceError>>, mut pending: PendingCall) -> Response {
    let stream = async_stream::stream! {
        // The SDK may invoke a tool as soon as its block closes. Hold that
        // boundary and the ordered trailer until the call and its proposal
        // are durable. Earlier text still streams as it arrives.
        let mut trailer = String::new();
        let failure = 'events: loop {
            let bytes = match pending.await_transport(async { upstream.next().await.transpose() }).await {
                Ok(Some(bytes)) => bytes,
                Ok(None) => break InferenceError::Protocol("The Claude upstream closed before its final event."),
                Err(error) => break error,
            };
            for frame in pending.receipt.frames(&bytes) {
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
                    if !trailer.is_empty() {
                        yield Ok::<_, Infallible>(std::mem::take(&mut trailer));
                    }
                    yield Ok::<_, Infallible>(encode_frame(&frame));
                    return;
                }
                if pending.tool_journal.is_some() && pending.receipt.result.usage.tool_calls > 0 {
                    trailer.push_str(&encode_frame(&frame));
                } else {
                    yield Ok::<_, Infallible>(encode_frame(&frame));
                }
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
    _ticket: Ticket,
    declarations: Option<Value>,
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
        future: impl Future<Output = Result<T, InferenceError>>,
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
                result = &mut future => return result,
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
            let declarations = self.declarations.as_ref()
                .and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
            match origin {
                InferenceOrigin::Work { .. } => {
                    Bindings::attest(
                        &pool,
                        &key,
                        call.id(),
                        messages,
                        declarations,
                    )
                    .await?;
                }
                InferenceOrigin::Deep { submission_id, .. } => {
                    crate::app::inference::round_requests::propose(
                        &pool,
                        &key,
                        call.id(),
                        submission_id,
                        messages,
                        declarations,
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
    let inference_cost = estimate.unwrap_or_default();
    let cost = pricing.charge(inference_cost);
    if pricing.is_subscription {
        result.usage.cost_quality = UsageQuality::Exact;
    }
    result.cost = cost;
    result.usage.cost = cost;
    CallAccounting {
        upstream_request_id: None,
        cost,
        inference_cost,
        cost_estimated: true,
        is_subscription: pricing.is_subscription,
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
