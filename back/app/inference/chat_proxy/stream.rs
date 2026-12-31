mod messages;
pub(super) use messages::respond_messages;
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
};

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event, Sse},
    },
};
use chrono::Utc;
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use crate::{
    app::{
        inference::contracts::{AIMessage, AIResult, MessageType, StreamMode, Usage},
        inference::store::{
            EventData, InferenceAction, InferenceAuthority, InferenceEvent, InferenceStore,
            StoreError, stream,
        },
    },
    core::http::{ApiError, AppState},
};

const PAGE_SIZE: i64 = 128;

/// A separate task waits for successful creation before honoring a drop, even
/// if the client hung up while the creation transaction was committing.
struct Lifetime {
    _cancel_on_drop: DropGuard,
    finished: CancellationToken,
}

async fn launch(
    store: InferenceStore,
    id: Uuid,
    request: Value,
    authority: InferenceAuthority,
    shutdown: CancellationToken,
) -> Result<Lifetime, ApiError> {
    let gone = CancellationToken::new();
    let finished = CancellationToken::new();
    let lifetime = Lifetime {
        _cancel_on_drop: gone.clone().drop_guard(),
        finished: finished.clone(),
    };
    let (ready, receive) = oneshot::channel();
    tokio::spawn(async move {
        if gone.is_cancelled() || shutdown.is_cancelled() {
            return;
        }
        if let Err(error) = crate::app::inference::submission::submit_owned(
            &store, id, &request, &authority, false,
        )
        .await
        {
            #[cfg(test)]
            eprintln!("Chat request creation failed for {id}: {error}");
            let _ = ready.send(Err(error));
            return;
        }
        if ready.send(Ok(())).is_ok() {
            tokio::select! {
                biased;
                _ = finished.cancelled() => return,
                _ = gone.cancelled() => {},
                _ = shutdown.cancelled() => {},
            }
        }
        match store
            .command(id, InferenceAction::Stop, Uuid::new_v4(), None)
            .await
        {
            Ok(_) | Err(StoreError::Conflict(_)) | Err(StoreError::NotFound) => {}
            Err(_) => {
                tracing::warn!(inference_id = %id, "Could not cancel a disconnected Chat Completions request")
            }
        }
    });
    receive
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|_| ApiError::internal())?;
    Ok(lifetime)
}

async fn complete(
    state: AppState,
    id: Uuid,
    request: Value,
    authority: InferenceAuthority,
    unavailable: &'static str,
) -> Result<AIResult, ApiError> {
    let store = InferenceStore::new(state.pool);
    let lifetime = launch(store.clone(), id, request, authority, state.shutdown.clone()).await?;
    let reply = tokio::select! {
        biased;
        _ = state.shutdown.cancelled() => None,
        reply = store.wait_for_reply(id) => reply.ok().and_then(|(_, result)| result),
    };
    let result = reply.and_then(|result| serde_json::from_value(result).ok())
        .ok_or_else(|| ApiError::new(StatusCode::BAD_GATEWAY, unavailable))?;
    lifetime.finished.cancel();
    Ok(result)
}

struct Reader {
    store: InferenceStore,
    id: Uuid,
    attempt: Uuid,
    cursor: i32,
    batch: VecDeque<InferenceEvent>,
    controls: watch::Receiver<()>,
    changes: crate::app::inference::store::Changes,
    terminal: bool,
    shutdown: CancellationToken,
    parts: HashMap<String, String>,
}

enum Reply {
    Text { call: Uuid, delta: String },
    Terminal(Box<AIResult>),
}

impl Reader {
    async fn next(&mut self) -> Result<Reply, ()> {
        loop {
            if self.controls.has_changed().unwrap_or(false) {
                self.batch.clear();
            }
            if let Some(event) = self.batch.pop_front() {
                self.cursor = event.sequence;
                match event.data {
                    EventData::Message { call_id, message } => {
                        let message: AIMessage = serde_json::from_value(message).map_err(|_| ())?;
                        if let Some(delta) = self.delta(message)? {
                            return Ok(Reply::Text {
                                call: call_id,
                                delta,
                            });
                        }
                    }
                    EventData::Result { result } => {
                        return Ok(Reply::Terminal(Box::new(
                            serde_json::from_value(result).map_err(|_| ())?,
                        )));
                    }
                }
                continue;
            }
            if self.terminal {
                return Err(());
            }
            self.controls = stream::controls(self.id, self.attempt);
            let slot = self.attempt;
            let mut data = stream::subscribe(self.id, slot);
            if stream::caught_up(self.id, slot, self.cursor) {
                tokio::select! {
                    _ = self.shutdown.cancelled() => return Err(()),
                    _ = stream::wait_for_change(&mut data, &mut self.controls, &mut self.changes) => {}
                }
            }
            let page = tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => return Err(()),
                page = self.store.read_events(self.id, self.attempt, self.cursor, PAGE_SIZE) => page,
            }.map_err(|_| ())?;
            // A disk page can stop at its byte limit before the event
            // limit. A short page does not mean the final event was read.
            self.terminal = page.state.is_terminal() && page.events.is_empty();
            self.batch = page.events.into();
            if self.batch.is_empty() && !self.terminal {
                tokio::select! {
                    biased;
                    _ = self.shutdown.cancelled() => return Err(()),
                    _ = stream::wait_for_change(&mut data, &mut self.controls, &mut self.changes) => {},
                }
            }
        }
    }

    fn delta(&mut self, message: AIMessage) -> Result<Option<String>, ()> {
        if message.message_type != MessageType::Text {
            // Reasoning is not assistant content. No provider tool invocation
            // or media object may be treated as text by this compatibility slice.
            return if message.tool_name.as_deref() == Some("thinking") {
                Ok(None)
            } else {
                Err(())
            };
        }
        let Some(part) = message.stream_id else {
            return Ok((!message.content.is_empty()).then_some(message.content));
        };
        let previous = self.parts.entry(part).or_default();
        let delta = match message.stream_mode {
            StreamMode::Delta => message.content,
            StreamMode::Snapshot => message
                .content
                .strip_prefix(previous.as_str())
                .ok_or(())?
                .to_owned(),
        };
        previous.push_str(&delta);
        Ok((!delta.is_empty()).then_some(delta))
    }
}

async fn open_reader(
    state: AppState,
    id: Uuid,
    request: Value,
    authority: InferenceAuthority,
) -> Result<(Reader, Lifetime), ApiError> {
    let store = InferenceStore::new(state.pool);
    let lifetime = launch(
        store.clone(),
        id,
        request,
        authority,
        state.shutdown.clone(),
    )
    .await?;
    let attempt = store.first_attempt_id(id).await.map_err(|_| ApiError::internal())?;
    Ok((
        Reader {
            id,
            store,
            attempt,
            cursor: 0,
            batch: VecDeque::new(),
            controls: stream::controls(id, attempt),
            changes: crate::app::inference::store::Changes::new(id),
            terminal: false,
            shutdown: state.shutdown,
            parts: HashMap::new(),
        },
        lifetime,
    ))
}

pub(super) async fn respond_native_responses(
    state: AppState,
    id: Uuid,
    request: Value,
    authority: InferenceAuthority,
    streaming: bool,
) -> Result<Response, ApiError> {
    if streaming {
        return respond_responses_sse(state, id, request, authority).await;
    }
    let mut result = complete(state, id, request, authority, "The Responses result is unavailable").await?;
    let call = call_id(&result);
    let mut response = if unsuccessful(&result) {
        if result.metadata.get("gateway_budget_exhausted") == Some(&Value::Bool(true)) {
            budget_unavailable()
        } else {
            let status = terminal_error_status(&result);
            (status, Json(provider_error(status))).into_response()
        }
    } else if let Some(document) = result.metadata.remove(super::NATIVE_RESPONSES_DOCUMENT) {
        Json(document).into_response()
    } else {
        (
            StatusCode::BAD_GATEWAY,
            Json(provider_error(StatusCode::BAD_GATEWAY)),
        )
            .into_response()
    };
    set_correlation(&mut response, id, call);
    Ok(response)
}

enum NativeReply {
    Frame { call: Uuid, value: Value },
    Terminal(Box<AIResult>),
}

struct NativeReader {
    store: InferenceStore,
    id: Uuid,
    attempt: Uuid,
    shutdown: CancellationToken,
    cursor: i32,
    batch: VecDeque<(i32, Uuid, Value)>,
    controls: watch::Receiver<()>,
    changes: crate::app::inference::store::Changes,
    terminal: Option<Value>,
    ended: bool,
}

impl NativeReader {
    async fn next(&mut self) -> Result<NativeReply, ()> {
        loop {
            // A stop can invalidate the unconsumed portion of a live page.
            // Restart from the last delivered frame, without polling per token.
            if !self.ended && self.controls.has_changed().unwrap_or(false) {
                self.batch.clear();
            }
            if let Some((cursor, call, value)) = self.batch.pop_front() {
                self.cursor = cursor;
                return Ok(NativeReply::Frame { call, value });
            }
            if self.ended {
                let result = self.terminal.take().ok_or(())?;
                return Ok(NativeReply::Terminal(Box::new(
                    serde_json::from_value(result).map_err(|_| ())?,
                )));
            }
            self.controls = stream::controls(self.id, self.attempt);
            let slot = InferenceStore::responses_stream_id(self.attempt);
            let mut data = stream::subscribe(self.id, slot);
            if stream::caught_up(self.id, slot, self.cursor) {
                tokio::select! {
                    _ = self.shutdown.cancelled() => return Err(()),
                    _ = stream::wait_for_change(&mut data, &mut self.controls, &mut self.changes) => {}
                }
            }
            let page = tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => return Err(()),
                page = self.store.read_native_responses_frames(self.id,self.attempt,self.cursor,PAGE_SIZE) => page,
            }.map_err(|_| ())?;
            self.batch = page.frames.into();
            self.terminal = page.terminal;
            self.ended = page.ended;
            if self.batch.is_empty() && !self.ended {
                tokio::select! {
                    biased;
                    _ = self.shutdown.cancelled() => return Err(()),
                    _ = stream::wait_for_change(&mut data, &mut self.controls, &mut self.changes) => {},
                }
            }
        }
    }
}

async fn respond_responses_sse(
    state: AppState,
    id: Uuid,
    request: Value,
    authority: InferenceAuthority,
) -> Result<Response, ApiError> {
    let store = InferenceStore::new(state.pool);
    let lifetime = launch(
        store.clone(),
        id,
        request,
        authority,
        state.shutdown.clone(),
    )
    .await?;
    let attempt = store.first_attempt_id(id).await.map_err(|_| ApiError::internal())?;
    let mut reader = NativeReader {
        store,
        id,
        attempt,
        shutdown: state.shutdown,
        cursor: 0,
        batch: VecDeque::new(),
        controls: stream::controls(id, attempt),
        changes: crate::app::inference::store::Changes::new(id),
        terminal: None,
        ended: false,
    };
    let (call, first) = match reader.next().await {
        Ok(NativeReply::Frame { call, value }) if value["type"] == "response.created" => {
            (call, value)
        }
        Ok(NativeReply::Terminal(result)) => {
            lifetime.finished.cancel();
            let mut response =
                if result.metadata.get("gateway_budget_exhausted") == Some(&Value::Bool(true)) {
                    budget_unavailable()
                } else {
                    let status = terminal_error_status(&result);
                    (status, Json(provider_error(status))).into_response()
                };
            set_correlation(&mut response, id, call_id(&result));
            return Ok(response);
        }
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "The Responses stream is unavailable",
            ));
        }
    };
    let provider_id = first["response"]["id"]
        .as_str()
        .ok_or_else(ApiError::internal)?
        .to_owned();
    let frames = async_stream::stream! {
        let lifetime = lifetime;
        yield Ok::<_,Infallible>(native_event("response.created", &first));
        loop {
            match reader.next().await {
                Ok(NativeReply::Frame {call:source,value}) if source == call => {
                    let Some(kind) = value["type"].as_str() else {
                        yield Ok(native_error(StatusCode::BAD_GATEWAY,&provider_id));
                        return;
                    };
                    yield Ok(native_event(kind,&value));
                }
                Ok(NativeReply::Terminal(result)) => {
                    lifetime.finished.cancel();
                    if !unsuccessful(&result) && call_id(&result) == Some(call)
                        && let Some(terminal) = result.metadata.get(super::NATIVE_RESPONSES_TERMINAL)
                        && terminal["response"]["id"].as_str() == Some(provider_id.as_str())
                        && let Some(kind @ ("response.completed" | "response.incomplete")) = terminal["type"].as_str()
                    {
                        yield Ok(native_event(kind,terminal));
                    } else {
                        yield Ok(native_error(terminal_error_status(&result),&provider_id));
                    }
                    return;
                }
                _ => {
                    yield Ok(native_error(StatusCode::BAD_GATEWAY,&provider_id));
                    return;
                }
            }
        }
    };
    let mut response = Sse::new(frames).into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    set_correlation(&mut response, id, Some(call));
    Ok(response)
}

fn native_event(kind: &str, value: &Value) -> Event {
    Event::default().event(kind).data(value.to_string())
}

fn native_error(status: StatusCode, provider_id: &str) -> Event {
    let error = provider_error(status);
    native_event(
        "error",
        &json!({"type":"error", "response_id":provider_id,
        "code":error["error"]["code"], "message":error["error"]["message"], "param":null}),
    )
}

struct Wire {
    inference: Uuid,
    completion: String,
    model: String,
    created: i64,
}

pub(super) async fn respond(
    state: AppState,
    id: Uuid,
    model: String,
    request: Value,
    authority: InferenceAuthority,
    streaming: bool,
    include_usage: bool,
) -> Result<Response, ApiError> {
    let wire = Wire {
        inference: id,
        completion: format!("chatcmpl-{}", id.simple()),
        model,
        created: Utc::now().timestamp(),
    };
    if !streaming {
        let result = complete(state, id, request, authority, "The inference stream is unavailable").await?;
        return Ok(wire.response(&result));
    }
    let (mut reader, lifetime) = open_reader(state, id, request, authority).await?;
    let first = reader.next().await.map_err(|()| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "The inference stream is unavailable",
        )
    })?;
    let call = match &first {
        Reply::Text { call, .. } => Some(*call),
        Reply::Terminal(result) => call_id(result),
    };
    if let Reply::Terminal(result) = &first
        && unsuccessful(result)
    {
        lifetime.finished.cancel();
        return Ok(wire.response(result));
    }

    let frames = async_stream::stream! {
        let lifetime = lifetime;
        let mut first = Some(first);
        let mut emitted = String::new();
        yield Ok::<_, Infallible>(frame(wire.chunk(json!({"role":"assistant"}), None)));
        loop {
            let next = if let Some(reply) = first.take() { Ok(reply) } else { reader.next().await };
            match next {
                Ok(Reply::Text { call: physical, delta }) if Some(physical) == call => {
                    emitted.push_str(&delta);
                    yield Ok(frame(wire.chunk(json!({"content":delta}), None)));
                }
                Ok(Reply::Terminal(result)) => {
                    lifetime.finished.cancel();
                    if unsuccessful(&result) {
                        yield Ok(frame(provider_error(terminal_error_status(&result))));
                        return;
                    }
                    let Some(tail) = result.result.strip_prefix(emitted.as_str()) else {
                        yield Ok(frame(provider_error(StatusCode::BAD_GATEWAY)));
                        return;
                    };
                    if !tail.is_empty() {
                        yield Ok(frame(wire.chunk(json!({"content": tail}), None)));
                    }
                    if finish_reason(&result) == "tool_calls" {
                        let calls=super::client_tools::proposals(&result,true);
                        yield Ok(frame(wire.chunk(json!({"tool_calls":calls}),None)));
                    }
                    yield Ok(frame(wire.chunk(json!({}), Some(finish_reason(&result)))));
                    if include_usage { yield Ok(frame(wire.usage_chunk(result.usage))); }
                    yield Ok(Event::default().data("[DONE]"));
                    return;
                }
                Ok(Reply::Text { .. }) | Err(()) => {
                    yield Ok(frame(provider_error(StatusCode::BAD_GATEWAY)));
                    return;
                }
            }
        }
    };
    let mut response = Sse::new(frames).into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    set_correlation(&mut response, id, call);
    Ok(response)
}

fn frame(value: Value) -> Event {
    Event::default().data(value.to_string())
}

fn unsuccessful(result: &AIResult) -> bool {
    !result.success
        || result.messages.iter().any(|message| {
            message.message_type == MessageType::Tool
                && message.tool_name.as_deref() != Some("thinking")
                && !(finish_reason(result) == "tool_calls" && message.tool_arguments.is_some())
        })
}

fn terminal_error_status(result: &AIResult) -> StatusCode {
    result
        .metadata
        .get("gateway_status")
        .and_then(Value::as_u64)
        .and_then(|code| u16::try_from(code).ok())
        .and_then(|code| StatusCode::from_u16(code).ok())
        .filter(|status| status.is_client_error() || status.is_server_error())
        .unwrap_or(StatusCode::BAD_GATEWAY)
}

fn call_id(result: &AIResult) -> Option<Uuid> {
    result
        .metadata
        .get("llm_call_ids")?
        .get(0)?
        .as_str()?
        .parse()
        .ok()
}

fn finish_reason(result: &AIResult) -> &str {
    match result.metadata.get("finish_reason").and_then(Value::as_str) {
        Some("length" | "max_tokens" | "max_output_tokens" | "max_completion_tokens") => "length",
        Some("tool_calls") => "tool_calls",
        Some("content_filter" | "safety") => "content_filter",
        _ => "stop",
    }
}

fn usage(usage: Usage) -> Value {
    let mut value = json!({
        "prompt_tokens": usage.input_tokens, "completion_tokens": usage.output_tokens,
        "total_tokens": usage.input_tokens.saturating_add(usage.output_tokens),
    });
    if usage.cache_read_tokens > 0 || usage.cache_write_tokens > 0 {
        value["prompt_tokens_details"] = json!({"cached_tokens":usage.cache_read_tokens});
        if usage.cache_write_tokens > 0 {
            value["prompt_tokens_details"]["cache_write_tokens"] = json!(usage.cache_write_tokens);
        }
    }
    if usage.reasoning_tokens > 0 {
        value["completion_tokens_details"] = json!({"reasoning_tokens":usage.reasoning_tokens});
    }
    value
}

fn provider_error(status: StatusCode) -> Value {
    // Transport errors may contain secrets (headers, URLs or an echoed prompt).
    // Only its status crosses the compatibility boundary.
    let message = match status {
        StatusCode::TOO_MANY_REQUESTS => "The inference is rate limited",
        StatusCode::GATEWAY_TIMEOUT => "The inference timed out",
        _ => "The inference did not complete successfully",
    };
    json!({"error":{"message":message,"type":"provider_error","code":status.as_u16()}})
}

pub(super) fn budget_unavailable() -> Response {
    let mut response = ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "The available inference budget is exhausted.",
    )
    .into_response();
    response
        .headers_mut()
        .insert("x-should-retry", HeaderValue::from_static("false"));
    response
}

fn set_correlation(response: &mut Response, id: Uuid, call: Option<Uuid>) {
    fn uuid_header(id: Uuid) -> HeaderValue {
        HeaderValue::from_str(&id.to_string()).expect("UUID is a header-safe ASCII value")
    }
    response
        .headers_mut()
        .insert("x-galaris-inference-id", uuid_header(id));
    if let Some(call) = call {
        response
            .headers_mut()
            .insert("x-galaris-llm-call-id", uuid_header(call));
    }
}

impl Wire {
    fn response(&self, result: &AIResult) -> Response {
        let mut response = if !unsuccessful(result) {
            Json(self.completion(result)).into_response()
        } else if result.metadata.get("gateway_budget_exhausted") == Some(&Value::Bool(true)) {
            budget_unavailable()
        } else {
            let status = terminal_error_status(result);
            (status, Json(provider_error(status))).into_response()
        };
        self.set_headers(&mut response, call_id(result));
        response
    }

    fn set_headers(&self, response: &mut Response, call: Option<Uuid>) {
        set_correlation(response, self.inference, call);
    }

    fn completion(&self, result: &AIResult) -> Value {
        let mut message = json!({"role":"assistant","content":result.result});
        if finish_reason(result) == "tool_calls" {
            message["tool_calls"] = json!(super::client_tools::proposals(result, false));
            if result.result.is_empty() {
                message["content"] = Value::Null;
            }
        }
        json!({
            "id": self.completion, "object":"chat.completion", "created":self.created, "model":self.model,
            "choices":[{"index":0,"message":message,"finish_reason":finish_reason(result)}],
            "usage":usage(result.usage),
        })
    }

    fn chunk(&self, delta: Value, reason: Option<&str>) -> Value {
        json!({
            "id":self.completion,"object":"chat.completion.chunk","created":self.created,"model":self.model,
            "choices":[{"index":0,"delta":delta,"finish_reason":reason}],
        })
    }

    fn usage_chunk(&self, meter: Usage) -> Value {
        json!({
            "id":self.completion,"object":"chat.completion.chunk","created":self.created,"model":self.model,
            "choices":[],"usage":usage(meter),
        })
    }
}
