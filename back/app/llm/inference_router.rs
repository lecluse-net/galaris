use std::{io, time::Duration};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    middleware,
    response::{
        Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{
    model_admission::{prepare_direct_model, prepare_metered_model},
    profile_selection::resolve_standalone,
    store::{
        CommandReceipt, EventData, InferenceAction, InferenceAuthority, InferenceEvent,
        InferenceSnapshot, InferenceStore, StoreError,
    },
};
use crate::{
    app::harness::{
        contracts::{InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output},
        inference::InferenceFacade,
        structured_output::StructuredOutputSpec,
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

const NATIVE_REQUEST: &str = "galaris.rust-inference-request/v1";
const TEXT_REQUEST: &str = "galaris.text-inference-request/v1";
const STRUCTURED_REQUEST: &str = "galaris.structured-inference-request/v1";
const EVENT_PAGE_SIZE: i64 = 500;
const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Read the shared journal without creating, commanding or claiming an
/// inference. The producer may be a separate process during coexistence.
pub(crate) fn history_routes() -> Router<AppState> {
    Router::new()
        .route("/api/llm/openai/inferences/{id}", get(read))
        .route("/api/llm/openai/inferences/{id}/events", get(events))
}

/// Managed requests still belong to the issuing runtime during coexistence.
/// The direct worker cannot claim them, so reject before creating an operation.
pub(crate) fn pilot_protocol_routes() -> Router<AppState> {
    super::chat_proxy::routes()
        .merge(super::embedded_anthropic::routes())
        .route_layer(middleware::from_fn(
            |request: axum::extract::Request, next: middleware::Next| async move {
                let path = request.uri().path();
                if (request.headers().contains_key("x-galaris-run-context")
                    || request.headers().contains_key("x-galaris-deep-context"))
                    && !path.ends_with("/models")
                    && !path.ends_with("/count_tokens")
                {
                    use axum::response::IntoResponse;
                    return runtime_required(request.headers()).into_response();
                }
                next.run(request).await
            },
        ))
}

pub(crate) fn routes() -> Router<AppState> {
    lifecycle_routes::<false>().merge(super::chat_proxy::routes())
}

pub(crate) fn lifecycle_routes<const PILOT: bool>() -> Router<AppState> {
    history_routes()
        .route(
            "/api/llm/openai/inferences",
            post(create).layer(middleware::map_response(inference_retry_policy)),
        )
        .route("/api/llm/openai/inferences/{id}/commands", post(command::<PILOT>))
}

async fn inference_retry_policy(mut response: Response) -> Response {
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        response
            .headers_mut()
            .insert("x-should-retry", HeaderValue::from_static("false"));
    }
    response
}

#[derive(Default, Deserialize)]
struct CreateQuery {
    #[serde(default)]
    prepared: bool,
}

#[derive(Deserialize, Serialize)]
pub(super) struct InferenceInput {
    #[serde(skip_serializing)]
    schema_version: Option<String>,
    #[serde(skip_serializing)]
    llm_id: i32,
    #[serde(skip_serializing)]
    agent_id: Option<i32>,
    #[serde(skip_serializing)]
    prompt: String,
    #[serde(default, skip_serializing)]
    system_prompt: String,
    #[serde(default)]
    parameters: Map<String, Value>,
    #[serde(default = "request_limit")]
    request_limit: Option<u32>,
    #[serde(default = "enabled")]
    count_tokens_before_request: bool,
    #[serde(skip_serializing)]
    purpose: String,
    model_field: Option<String>,
    reasoning_effort: Option<ReasoningEffort>,
    correlation_ref: Option<String>,
    #[serde(skip_serializing)]
    deadline_seconds: Option<f64>,
    #[serde(default = "enabled")]
    allow_profile_fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<StructuredOutputSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_retries: Option<u32>,
    #[serde(flatten, skip_serializing)]
    extra: Map<String, Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ReasoningEffort {
    None,
    #[serde(alias = "minimal")]
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

fn enabled() -> bool {
    true
}

fn request_limit() -> Option<u32> {
    Some(3)
}

impl InferenceInput {
    pub(super) fn into_request(
        mut self,
        id: Uuid,
        headers: &HeaderMap,
    ) -> Result<(InferenceRequest, Value, Option<i32>), ApiError> {
        let is_set = |name| self.extra.get(name).is_some_and(|value| !value.is_null());
        if [
            "work_id",
            "work_attempt_id",
            // Obsolete caller-supplied authority is still rejected, never mapped.
            "task_id",
            "task_attempt_id",
            "agent_run_id",
            "conversation_round_id",
            "deep_session_id",
            "deep_submission_id",
            "process_run_id",
            "authority",
            "origin",
            "requester_user_id",
            "run_id",
        ]
        .into_iter()
        .any(is_set)
        {
            return Err(runtime_required(headers));
        }

        let output = match (self.schema_version.as_deref(), self.output.take()) {
            (None | Some(TEXT_REQUEST), None) => Output::Text,
            (None | Some(STRUCTURED_REQUEST), Some(spec)) => {
                spec.resolve()
                    .map_err(|error| map_admission_error(error, headers))?;
                self.output = Some(spec.clone());
                Output::Registered { spec }
            }
            _ => return Err(invalid_request(headers)),
        };

        if self.request_limit == Some(0) {
            return Err(invalid_request(headers));
        }
        self.correlation_ref = self.correlation_ref.filter(|value| !value.is_empty());
        if self
            .correlation_ref
            .as_ref()
            .is_some_and(|value| value.contains('\0') || value.chars().count() > 300)
        {
            return Err(invalid_request(headers));
        }

        let mut additional = self.parameters.clone();
        let default_temperature = (!additional.contains_key("temperature")
            && additional.get("top_p").is_none_or(Value::is_null))
        .then_some(0.0);
        let temperature = number(&mut additional, "temperature", headers)?.or(default_temperature);
        let top_p = number(&mut additional, "top_p", headers)?;
        let mut max_output_tokens = None;
        for key in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
            let Some(value) = additional.remove(key).filter(|value| !value.is_null()) else {
                continue;
            };
            let limit = value
                .as_u64()
                .filter(|value| *value > 0)
                .ok_or_else(|| invalid_request(headers))?;
            if max_output_tokens.is_some_and(|earlier| limit != earlier) {
                return Err(invalid_request(headers));
            }
            max_output_tokens = Some(limit);
        }
        if let Some(effort) = self.reasoning_effort.as_ref() {
            additional.insert("reasoning_effort".to_owned(), json!(effort));
        }
        let api = serde_json::to_value(&self).map_err(|_| ApiError::internal())?;
        let request = InferenceRequest {
            run_id: id,
            origin: InferenceOrigin::Standalone,
            llm_id: self.llm_id,
            prompt: self.prompt,
            system_prompt: self.system_prompt,
            history: Vec::new(),
            parameters: ModelParameters {
                temperature,
                max_output_tokens,
                top_p,
                additional,
            },
            output,
            deadline_seconds: self.deadline_seconds,
            purpose: self.purpose,
        };
        InferenceFacade::validate(&request).map_err(|_| invalid_request(headers))?;
        Ok((request, api, self.agent_id))
    }
}

fn number(
    parameters: &mut Map<String, Value>,
    name: &str,
    headers: &HeaderMap,
) -> Result<Option<f64>, ApiError> {
    parameters
        .remove(name)
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(|| invalid_request(headers))
        })
        .transpose()
}

fn invalid_request(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid inference request.",
                "Demande d’inférence invalide.",
                "推理请求无效。",
            ],
        ),
    )
}

pub(super) fn runtime_required(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Use the correlated runtime gateway for runtime work.",
                "Utilisez la passerelle du runtime pour les appels liés à une exécution.",
                "与执行关联的请求必须使用运行时网关。",
            ],
        ),
    )
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<CreateQuery>,
    Json(body): Json<InferenceInput>,
) -> Result<(StatusCode, Json<InferenceSnapshot>), ApiError> {
    require_llm_api(&state, &actor, &headers).await?;
    let id = Uuid::new_v4();
    let (mut request, mut api, agent_id) = body.into_request(id, &headers)?;
    if let Some(agent_id) = agent_id {
        require_agent(&state, &actor, &headers, agent_id).await?;
    }
    let pool = &state.pool;
    let encryption = state.encryption.as_deref();
    let selection = resolve_standalone(
        pool,
        agent_id,
        request.llm_id,
        api["model_field"].as_str(),
        &request.purpose,
        api["allow_profile_fallback"] == true,
    )
    .await?;
    if api["reasoning_effort"].is_null()
        && let Some(effort) = selection.reasoning_effort
    {
        let effort = Value::String(effort);
        api["reasoning_effort"] = effort.clone();
        request
            .parameters
            .additional
            .insert("reasoning_effort".into(), effort);
    }
    api["profile_fallback_resolved"] = json!(true);
    if let Some(fallback) = &selection.fallback {
        api["profile_fallback"] =
            json!({"profile_id": fallback.profile_id, "from_llm_id": null, "reason": null});
        api["profile_fallback_llm_id"] = json!(fallback.llm_id);
        api["profile_fallback_reasoning_effort"] = json!(fallback.reasoning_effort);
    }
    let mut subscription_fallback_prepared = false;
    let mut admitted_request = request.clone();
    let model = match prepare_direct_model(
        pool,
        encryption,
        request.llm_id,
        actor.user.id,
        !query.prepared,
    )
    .await
    {
        Err(InferenceError::SubscriptionDenied) => {
            let fallback = selection
                .fallback
                .as_ref()
                .ok_or_else(|| map_admission_error(InferenceError::SubscriptionDenied, &headers))?;
            let admitted = prepare_metered_model(
                pool,
                encryption,
                fallback.llm_id,
                actor.user.id,
                !query.prepared,
            )
            .await
            .map_err(|error| map_admission_error(error, &headers))?;
            fallback.apply_to(&mut admitted_request);
            api["llm_id"] = json!(fallback.llm_id);
            api["reasoning_effort"] = json!(fallback.reasoning_effort);
            api["profile_fallback"] = json!({
                "profile_id": fallback.profile_id,
                "from_llm_id": request.llm_id,
                "reason": InferenceError::SubscriptionDenied.to_string(),
            });
            api["profile_fallback_llm_id"] = Value::Null;
            api["profile_fallback_reasoning_effort"] = Value::Null;
            subscription_fallback_prepared = true;
            admitted
        }
        selected => selected.map_err(|error| map_admission_error(error, &headers))?,
    };
    model
        .driver
        .validate_request(&admitted_request)
        .map_err(|error| map_admission_error(error, &headers))?;

    let mut stored = stored_request(&request, api, agent_id)?;
    crate::app::agent::execution::bind_identity(pool, &actor, &mut stored)
        .await.map_err(|error| map_admission_error(error, &headers))?;
    let store = InferenceStore::new(state.pool);
    let authority = InferenceAuthority {
        requester_user_id: Some(actor.user.id),
        api_token_label: actor.api_token_label,
        authenticated_direct: true,
        profile_fallback: selection.fallback,
        subscription_fallback_prepared,
        ..Default::default()
    };
    let id = crate::app::agent::execution::submit_owned(&store, id, &stored, &authority, query.prepared)
        .await
        .map_err(|error| map_store_error(error, &headers))?;
    let snapshot = store
        .read(id)
        .await
        .map_err(|error| map_store_error(error, &headers))?;
    Ok((StatusCode::ACCEPTED, Json(public_snapshot(snapshot))))
}

pub(super) fn stored_request(
    request: &InferenceRequest,
    api: Value,
    agent_id: Option<i32>,
) -> Result<Value, ApiError> {
    let mut stored = serde_json::to_value(request).map_err(|_| ApiError::internal())?;
    stored["agent_id"] = json!(agent_id);
    stored["correlation_ref"] = api["correlation_ref"].clone();
    if let Some(effort) = request.parameters.additional.get("reasoning_effort") {
        stored["reasoning_effort"] = effort.clone();
    }
    stored["api_request"] = api;
    Ok(stored)
}

async fn read(
    State(state): State<AppState>,
    actor: Result<Actor, ApiError>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<InferenceSnapshot>, ApiError> {
    let actor = history_actor(actor, &headers)?;
    let (_, snapshot) = visible_inference(&state, &actor, &headers, id).await?;
    Ok(Json(public_snapshot(snapshot)))
}

#[derive(Deserialize)]
struct CommandInput {
    action: InferenceAction,
    command_id: Option<Uuid>,
    expected_revision: Option<i32>,
}

async fn command<const PILOT: bool>(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<CommandInput>,
) -> Result<Json<CommandReceipt>, ApiError> {
    let (store, snapshot) = visible_inference(&state, &actor, &headers, id).await?;
    if snapshot.request["schema_version"] == NATIVE_REQUEST
        && snapshot.request["origin"]["kind"] != "standalone"
    {
        return Err(runtime_required(&headers));
    }
    if body.expected_revision.is_some_and(|revision| revision < 1) {
        return Err(invalid_request(&headers));
    }
    // Agent-management access grants visibility. Start, resume and replay use
    // the original requester's credentials and budget, so they require that requester.
    if matches!(
        body.action,
        InferenceAction::Start | InferenceAction::Resume | InferenceAction::Replay
    ) && !store
        .can_access(id, Some(actor.user.id), Some(&[]))
        .await
        .map_err(|error| map_store_error(error, &headers))?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "The original requester is required to start this inference.",
                    "Seul le demandeur initial peut lancer cette inférence.",
                    "只有原始请求者可以启动此推理。",
                ],
            ),
        ));
    }
    if matches!(body.action, InferenceAction::Start | InferenceAction::Resume | InferenceAction::Replay)
        && let Some(agent) = snapshot.request["agent_id"].as_i64().and_then(|id| i32::try_from(id).ok())
    {
        require_agent(&state, &actor, &headers, agent).await?;
    }
    let controller = if PILOT {
        InferenceStore::for_pilot(state.pool.clone())
    } else {
        store
    };
    let receipt = controller
        .command_owned(
            id,
            body.action,
            body.command_id.unwrap_or_else(Uuid::new_v4),
            body.expected_revision,
            Some((actor.user.id, actor.role_id)),
        )
        .await
        .map_err(|error| map_store_error(error, &headers))?;
    Ok(Json(receipt))
}

#[derive(Default, Deserialize)]
struct EventsQuery {
    attempt_id: Option<Uuid>,
    #[serde(default)]
    after_sequence: i32,
}

#[derive(Serialize)]
struct PublicEvent<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    producer: Option<crate::app::harness::events::Producer>,
    inference_id: Uuid,
    attempt_id: Uuid,
    sequence: i32,
    kind: &'static str,
    call_id: Option<Uuid>,
    message: Option<&'a Value>,
    result: Option<&'a Value>,
}

impl<'a> From<&'a InferenceEvent> for PublicEvent<'a> {
    fn from(event: &'a InferenceEvent) -> Self {
        let (kind, call_id, message, result) = match &event.data {
            EventData::Message { call_id, message } => {
                ("message", Some(*call_id), Some(message), None)
            }
            EventData::Result { result } => ("result", None, None, Some(result)),
        };
        Self {
            producer: event.producer,
            inference_id: event.inference_id,
            attempt_id: event.attempt_id,
            sequence: event.sequence,
            kind,
            call_id,
            message,
            result,
        }
    }
}

async fn events(
    State(state): State<AppState>,
    actor: Result<Actor, ApiError>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<EventsQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, io::Error>>>, ApiError> {
    let actor = history_actor(actor, &headers)?;
    let (store, snapshot) = visible_inference(&state, &actor, &headers, id).await?;
    if query.after_sequence < 0 {
        return Err(invalid_request(&headers));
    }
    let attempt = match query.attempt_id {
        Some(attempt_id) => snapshot
            .attempts
            .iter()
            .find(|attempt| attempt.id == attempt_id),
        None => snapshot.attempts.last(),
    }
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                [
                    "Inference attempt not found.",
                    "Tentative d’inférence introuvable.",
                    "找不到推理尝试。",
                ],
            ),
        )
    })?;
    let attempt_id = attempt.id;
    // Detect an expired cursor while the HTTP status can still be changed.
    let mut controls = super::store::stream::controls(id, attempt_id);
    let first = store
        .read_events(id, attempt_id, query.after_sequence, EVENT_PAGE_SIZE)
        .await
        .map_err(|error| map_store_error(error, &headers))?;
    let shutdown = state.shutdown.clone();
    let stream = async_stream::try_stream! {
        let mut cursor = query.after_sequence;
        let mut first = Some(first);
        loop {
            let batch = if let Some(page) = first.take() {
                page
            } else {
                controls = super::store::stream::controls(id, attempt_id);
                let page = tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return,
                    batch = store.read_events(id, attempt_id, cursor, EVENT_PAGE_SIZE) => batch,
                };
                match page {
                    Ok(page) => page,
                    Err(StoreError::Conflict("cursor_expired")) => {
                        yield Event::default().event("error").data(r#"{"code":"cursor_expired"}"#);
                        return;
                    }
                    Err(_) => Err(io::Error::other("Could not read the inference event journal"))?,
                }
            };
            let terminal = batch.state.is_terminal();
            let empty = batch.events.is_empty();
            // A stream can outlive the session or the role that opened it.
            // Revalidate after an idle period, before publishing a new page;
            // never hold a transaction while waiting for the producer.
            if !empty && authorize_history(&state, &actor, &headers, id).await.is_err() {
                return;
            }
            for event in &batch.events {
                if !terminal && controls.has_changed().unwrap_or(false) {
                    break;
                }
                let event = PublicEvent::from(event);
                let terminal = event.result.is_some();
                cursor = event.sequence;
                let frame = Event::default()
                    .id(cursor.to_string())
                    .event(event.kind)
                    .json_data(event)
                    .map_err(io::Error::other)?;
                yield frame;
                if terminal {
                    return;
                }
            }
            if empty {
                if terminal {
                    return;
                }
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return,
                    _ = tokio::time::sleep(EVENT_POLL_INTERVAL) => {}
                }
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

pub(super) async fn require_llm_api(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    authorize::require_any(&state.pool, actor, headers, &["LLM_API_ACCESS"]).await
}

async fn require_agent(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent_id: i32,
) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    let visible = super::profile_selection::lock_direct_agent(
        &mut tx, actor.user.id, actor.role_id, agent_id,
    ).await?;
    tx.commit().await?;
    if visible {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            ["Agent not found.", "Agent introuvable.", "找不到代理。"],
        ),
    ))
}

pub(super) fn invalid_token(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        localized(
            headers,
            [
                "Invalid or missing LLM token",
                "Jeton LLM absent ou invalide",
                "Invalid or missing LLM token",
            ],
        ),
    )
}

fn history_actor(actor: Result<Actor, ApiError>, headers: &HeaderMap) -> Result<Actor, ApiError> {
    if headers.contains_key("x-galaris-run-context") {
        return Err(runtime_required(headers));
    }
    actor.map_err(|err| {
        if err.status() == StatusCode::UNAUTHORIZED {
            invalid_token(headers)
        } else {
            err
        }
    })
}

async fn authorize_history(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<InferenceStore, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor
        .lock_grant(&mut tx, headers, &["LLM_API_ACCESS"])
        .await?;
    let agent_ids =
        if authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?
        {
            None
        } else {
            Some(
                sqlx::query_scalar::<_, i32>(
                    "SELECT id FROM agents WHERE user_id = $1 AND deleted_at IS NULL",
                )
                .bind(actor.user.id)
                .fetch_all(&mut *tx)
                .await?,
            )
        };
    tx.commit().await?;
    let store = InferenceStore::new(state.pool.clone());
    let visible = store
        .can_access(id, Some(actor.user.id), agent_ids.as_deref())
        .await
        .map_err(|error| map_store_error(error, headers))?;
    if !visible {
        return Err(not_found(headers));
    }
    Ok(store)
}

async fn visible_inference(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<(InferenceStore, InferenceSnapshot), ApiError> {
    require_llm_api(state, actor, headers).await?;
    let store = authorize_history(state, actor, headers, id).await?;
    let snapshot = store
        .read(id)
        .await
        .map_err(|error| map_store_error(error, headers))?;
    if snapshot.request["schema_version"] == NATIVE_REQUEST
        && (!snapshot.request["api_request"].is_object()
            // A domain's retry policy can use api_request too. Only an HTTP
            // admission may publish a new run through this compatibility API.
            || snapshot.request.get("run_file").is_some()
                && snapshot.request["execution"]["origin"] != "api"
            || snapshot.request["private_contact_capture"] == true
            || super::document_summary::is_private_request(&snapshot.request))
    {
        return Err(not_found(headers));
    }
    Ok((store, snapshot))
}

fn public_snapshot(mut snapshot: InferenceSnapshot) -> InferenceSnapshot {
    // The historical gateway retained its original public envelope, including
    // the empty purpose. The non-empty execution purpose is internal only.
    if snapshot.request["frozen_public_protocol"]==true {
        snapshot.request=snapshot.request["api_request"].take();
        return snapshot;
    }
    if snapshot.request["schema_version"] == NATIVE_REQUEST
        && let Some(request) = snapshot.request.get_mut("api_request")
    {
        let mut public = std::mem::take(request);
        for field in [
            "agent_id",
            "llm_id",
            "prompt",
            "system_prompt",
            "purpose",
            "deadline_seconds",
        ] {
            if field == "llm_id" && public.get(field).is_some() {
                continue;
            }
            public[field] = std::mem::take(&mut snapshot.request[field]);
        }
        if !super::chat_proxy::is_protocol_request(&public) {
            public["schema_version"] = json!(if public.get("output").is_some() {
                STRUCTURED_REQUEST
            } else {
                TEXT_REQUEST
            });
        }
        for field in [
            "work_id",
            "agent_run_id",
            "conversation_round_id",
            "process_run_id",
            "profile_fallback",
            "profile_fallback_llm_id",
            "profile_fallback_reasoning_effort",
        ] {
            if public.get(field).is_none() {
                public[field] = Value::Null;
            }
        }
        if public.get("profile_fallback_resolved").is_none() {
            public["profile_fallback_resolved"] = json!(
                public["allow_profile_fallback"] == false
                    || public["agent_id"].is_null()
                    || public["purpose"]
                        .as_str()
                        .is_some_and(|purpose| purpose.starts_with("lab."))
            );
        }
        snapshot.request = public;
    }
    snapshot
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Inference not found.",
                "Inférence introuvable.",
                "找不到推理。",
            ],
        ),
    )
}

pub(super) fn map_admission_error(error: InferenceError, headers: &HeaderMap) -> ApiError {
    match error {
        InferenceError::InvalidRequest(_) => invalid_request(headers),
        InferenceError::Forbidden
        | InferenceError::ModelNotFound
        | InferenceError::SubscriptionDenied => ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Model not found.", "Modèle introuvable.", "找不到模型。"],
            ),
        ),
        InferenceError::BudgetExhausted => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            localized(
                headers,
                [
                    "The inference budget is exhausted.",
                    "Le budget d’inférence est épuisé.",
                    "推理预算已耗尽。",
                ],
            ),
        ),
        InferenceError::Unavailable(_) => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            localized(
                headers,
                [
                    "The inference model is unavailable.",
                    "Le modèle d’inférence est indisponible.",
                    "推理模型不可用。",
                ],
            ),
        ),
        _ => ApiError::internal(),
    }
}

pub(super) fn map_store_error(error: StoreError, headers: &HeaderMap) -> ApiError {
    match error {
        StoreError::NotFound => not_found(headers),
        StoreError::InvalidRequest(_) => invalid_request(headers),
        StoreError::Conflict(_) | StoreError::LostLease => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "The inference state has changed.",
                    "L’état de l’inférence a changé.",
                    "推理状态已更改。",
                ],
            ),
        ),
        StoreError::Database(error) => error.into(),
        StoreError::Admission(error) => map_admission_error(error.inference_error(), headers),
    }
}

#[cfg(test)]
pub(crate) mod ownership_tests;

#[cfg(test)]
mod tests {
    use axum::response::IntoResponse;

    use super::*;

    #[test]
    fn token_parameter_aliases_have_one_meaning_and_keep_the_public_request() {
        let body: InferenceInput = serde_json::from_value(json!({
            "llm_id": 1,
            "prompt": "Synthetic prompt",
            "purpose": "test.parity",
            "deadline_seconds": 0.125,
            "reasoning_effort": "minimal",
            "correlation_ref": "synthetic-parity-trace",
            "parameters": {"max_tokens": 64, "max_completion_tokens": 64, "temperature": 0.2},
        }))
        .unwrap();
        let id = Uuid::new_v4();
        let (request, api_request, _) = body
            .into_request(id, &HeaderMap::new())
            .unwrap_or_else(|_| panic!("Valid inference request rejected"));
        assert_eq!(request.parameters.max_output_tokens, Some(64));
        assert_eq!(request.parameters.temperature, Some(0.2));
        assert_eq!(request.parameters.additional["reasoning_effort"], "low");
        assert_eq!(request.deadline_seconds, Some(0.125));

        let mut stored = stored_request(&request, api_request, None)
            .unwrap_or_else(|_| panic!("Could not persist the inference request"));
        stored["schema_version"] = json!(NATIVE_REQUEST);
        assert_eq!(stored["correlation_ref"], "synthetic-parity-trace");
        assert_eq!(stored["reasoning_effort"], "low");
        let snapshot = public_snapshot(InferenceSnapshot {
            id,
            replay_of_id: None,
            status: super::super::store::InferenceState::Queued,
            request: stored,
            attempts: Vec::new(),
            cost: 0.0,
            revision: 1,
            deadline_at: None,
        });
        assert_eq!(snapshot.request["schema_version"], TEXT_REQUEST);
        assert_eq!(snapshot.request["prompt"], "Synthetic prompt");
        assert_eq!(snapshot.request["parameters"]["max_tokens"], 64);
        assert_eq!(snapshot.request["profile_fallback_resolved"], true);
        assert_eq!(
            snapshot.request["correlation_ref"],
            "synthetic-parity-trace"
        );
        assert!(snapshot.request.get("origin").is_none());
    }

    #[test]
    fn explicit_runtime_authority_and_conflicting_limits_are_refused() {
        for (fields, expected) in [
            (json!({"work_id": Uuid::new_v4()}), StatusCode::FORBIDDEN),
            (
                json!({"parameters": {"max_tokens": 64, "max_completion_tokens": 32}}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let mut input =
                json!({"llm_id": 1, "prompt": "Synthetic prompt", "purpose": "test.parity"});
            input
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let body: InferenceInput = serde_json::from_value(input).unwrap();
            let error = body
                .into_request(Uuid::new_v4(), &HeaderMap::new())
                .unwrap_err();
            assert_eq!(error.into_response().status(), expected);
        }
    }

    #[test]
    fn default_temperature_respects_explicit_sampling_controls() {
        for (parameters, expected) in [
            (json!({}), Some(0.0)),
            (json!({"temperature": null}), None),
            (json!({"top_p": 0.9}), None),
        ] {
            let body: InferenceInput = serde_json::from_value(json!({
                "llm_id": 1,
                "prompt": "Synthetic prompt",
                "purpose": "test.parity",
                "parameters": parameters,
            }))
            .unwrap();
            let (request, api, _) = body
                .into_request(Uuid::new_v4(), &HeaderMap::new())
                .unwrap_or_else(|_| panic!("Valid default sampling controls were rejected"));
            assert_eq!(request.parameters.temperature, expected);
            assert_eq!(api["parameters"], parameters);
        }
    }

    #[test]
    fn structured_admission_requires_the_registered_schema_and_preserves_retry_policy() {
        let mut input = json!({
            "schema_version": STRUCTURED_REQUEST,
            "llm_id": 1,
            "prompt": "Synthetic condition",
            "purpose": "test.parity",
            "output_retries": 0,
            "output": {
                "contract": "galaris.process.binary-answer/v1",
                "json_schema": {
                    "additionalProperties": false,
                    "properties": {"decision": {"title": "Decision", "type": "boolean"}},
                    "required": ["decision"],
                    "title": "BinaryAnswer",
                    "type": "object",
                },
            },
        });
        let headers = HeaderMap::new();
        let make_request = |input| {
            let body: InferenceInput = serde_json::from_value(input).unwrap();
            body.into_request(Uuid::new_v4(), &headers)
        };
        let (request, api, _) = make_request(input.clone())
            .unwrap_or_else(|_| panic!("Registered structured request rejected"));
        let Output::ToolJson { name, schema } = InferenceFacade::request_for_driver(&request)
            .unwrap()
            .output
        else {
            panic!("Structured request did not use an output tool");
        };
        assert_eq!(name, "final_result");
        assert_eq!(schema["properties"]["decision"], json!({"type": "boolean"}));
        assert_eq!(api["output"]["json_schema"], input["output"]["json_schema"]);

        input["output_retries"] = json!(1);
        let (_, api, _) = make_request(input.clone())
            .unwrap_or_else(|_| panic!("Explicit retry limit is supported"));
        assert_eq!(api["output_retries"], 1);
        input.as_object_mut().unwrap().remove("output_retries");
        let (_, api, _) = make_request(input.clone())
            .unwrap_or_else(|_| panic!("Default retry limit is supported"));
        assert!(api.get("output_retries").is_none());
        input["output"]["json_schema"]["properties"]["decision"]["type"] = json!("string");
        assert!(make_request(input).is_err());
    }
}
