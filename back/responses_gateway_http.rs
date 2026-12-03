//! Standalone public human provider gateway. The client owns the live transport
//! through the request handler and, for streams, the response body.

use std::{
    future::Future,
    io,
    pin::{Pin, pin},
    sync::Arc,
    task::{Context as PollContext, Poll},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgPool, Postgres, Settings, Transaction, query_scalar};
use galaris_http::{
    ApplicationReads, AuthorizedRead, deployment_encryption, reject_method, secure_routes,
};
use galaris_llm::{
    standalone_gateway_responses::{
        self as gateway, Admission, Call, Input, InputFault, Progress, Route, Selection,
        Settlement, Upstream,
    },
    standalone_profile_gateway::catalog,
};
use galaris_params::ParameterEncryption;
use galaris_user::{
    access::{BoundCredential, lock_bound_credential},
    personal_tokens::label_for_bound_token,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWriteExt, DuplexStream, ReadBuf, duplex},
    sync::oneshot,
    time::{Instant, Interval, interval_at},
};
use tokio_util::io::ReaderStream;

#[path = "anthropic_gateway_http.rs"]
mod anthropic_gateway_http;

const ACCESS: &[&str] = &["LLM_API_ACCESS"];
const LIMIT: usize = 64 * 1024;
const KEEP: Duration = Duration::from_secs(5);
const STREAM_TYPE: &str = "text/event-stream; charset=utf-8";
const JSON_TYPE: &str = "application/json";

#[derive(Clone)]
struct Context {
    auth: ApplicationReads,
    writer: PgPool,
    settings: Settings,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(reader: PgPool, writer: PgPool, settings: Settings) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/llm/openai/responses",
                post(responses).fallback(reject_method),
            )
            .route(
                "/api/profile/openai/responses",
                post(profile_responses).fallback(reject_method),
            )
            .route(
                "/api/profile/models",
                get(profile_models)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/profile/openai/models",
                get(openai_profile_models)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/llm/openai/inferences/{inference_id}",
                get(read).head(reject_method).fallback(reject_method),
            )
            .merge(anthropic_gateway_http::routes())
            .with_state(Context {
                auth: ApplicationReads::new(reader),
                writer,
                settings,
                encryption: deployment_encryption(),
            }),
    )
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn internal() -> Response {
    detail(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The native Responses gateway is unavailable.",
    )
}

fn unsupported() -> Response {
    detail(
        StatusCode::NOT_IMPLEMENTED,
        "This native Responses profile accepts streamed text history and one caller-owned serial function without stored history.",
    )
}

fn unsupported_wire(route: Route) -> Response {
    if route.is_anthropic() {
        detail(
            StatusCode::NOT_IMPLEMENTED,
            "Native Anthropic Messages supports direct Sonnet text and one client-owned serial tool without extended thinking.",
        )
    } else {
        unsupported()
    }
}

fn denial(mut response: Response) -> Response {
    if response.status() == StatusCode::UNAUTHORIZED {
        // The gateway's historical wire challenge is Bearer even for API tokens.
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer"),
        );
    }
    response
}

async fn responses(State(context): State<Context>, request: Request) -> Response {
    execute(context, request, Route::Concrete).await
}

async fn profile_responses(State(context): State<Context>, request: Request) -> Response {
    execute(context, request, Route::Profile).await
}

async fn profile_models(State(context): State<Context>, headers: HeaderMap) -> Response {
    profile_catalog(context, &headers, true).await
}

async fn openai_profile_models(State(context): State<Context>, headers: HeaderMap) -> Response {
    profile_catalog(context, &headers, false).await
}

async fn profile_catalog(context: Context, headers: &HeaderMap, decisions: bool) -> Response {
    denial(
        context
            .auth
            .authorized(headers, ACCESS, move |db| Box::pin(catalog(db, decisions)))
            .await,
    )
}

async fn profile_error(
    tx: &mut Transaction<'_, Postgres>,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
    selector: &str,
) -> Response {
    match caller.message(tx, key).await {
        Ok(template) => detail(status, &template.replace("${model}", selector)),
        Err(_) => internal(),
    }
}

async fn execute(context: Context, request: Request, route: Route) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let preliminary = match context.auth.authorize(&headers, ACCESS).await {
        Ok(identity) => identity,
        Err(error) => return denial(error),
    };
    if route.is_anthropic() {
        if headers.contains_key("anthropic-beta") || headers.contains_key("x-api-key") {
            return unsupported_wire(route);
        }
        if headers
            .get("anthropic-version")
            .is_some_and(|version| version != gateway::MESSAGES_API_VERSION)
        {
            return detail(
                StatusCode::BAD_REQUEST,
                "Unsupported Anthropic API version.",
            );
        }
    }
    if headers
        .keys()
        .any(|name| name.as_str().starts_with("x-galaris-"))
    {
        return if route.is_profile() || route.is_anthropic() {
            detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Runtime routing overrides are not available for this profile request.",
            )
        } else {
            unsupported()
        };
    }
    let body = match to_bytes(body, LIMIT).await {
        Ok(body) => body,
        Err(_) => {
            return detail(
                StatusCode::PAYLOAD_TOO_LARGE,
                "The Responses input exceeds the supported size.",
            );
        }
    };
    let body: Value = match serde_json::from_slice(&body) {
        Ok(body) => body,
        Err(_) => return detail(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Responses JSON."),
    };
    let parsed = if route.is_anthropic() {
        Input::parse_anthropic(body)
    } else {
        Input::parse(body)
    };
    let input = match parsed {
        Ok(input) => input,
        Err(InputFault::Unsupported) => return unsupported_wire(route),
        Err(InputFault::Invalid(message)) => {
            return detail(StatusCode::UNPROCESSABLE_ENTITY, message);
        }
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    let user = preliminary.user_id;
    let Ok(granted) = lock_effective_privilege(&mut tx, user, preliminary.role_id, ACCESS[0]).await
    else {
        return internal();
    };
    let caller = match context
        .auth
        .authorize_context_on(&mut tx, &headers, ACCESS)
        .await
    {
        Ok(caller) => caller,
        Err(error) => return denial(error),
    };
    let identity = &caller.identity;
    if !granted || *identity != preliminary {
        return detail(StatusCode::FORBIDDEN, "LLM_API_ACCESS is required.");
    }
    match lock_bound_credential(&mut tx, user, identity.bound_credential()).await {
        Ok(true) => {}
        Ok(false) => return denial(detail(StatusCode::UNAUTHORIZED, "Invalid LLM token.")),
        Err(_) => return internal(),
    }
    let token_id = match identity.bound_credential() {
        BoundCredential::PersonalToken { token_id } => Some(*token_id),
        _ => None,
    };
    if input.needs_personal_token() && token_id.is_none() {
        return detail(
            StatusCode::FORBIDDEN,
            "Caller functions require a personal API token.",
        );
    }
    let label = match label_for_bound_token(&mut tx, user, identity.bound_credential()).await {
        Ok(label) => label,
        Err(_) => return internal(),
    };
    let model = match gateway::model(&mut tx, &input, route).await {
        Ok(Selection::Direct(model)) => model,
        Ok(Selection::InvalidProfile) => {
            return profile_error(
                &mut tx,
                &caller,
                StatusCode::UNPROCESSABLE_ENTITY,
                "llm_api.errors.profile_selector_invalid",
                input.selector(),
            )
            .await;
        }
        Ok(Selection::Missing) if route.is_profile() => {
            return profile_error(
                &mut tx,
                &caller,
                StatusCode::NOT_FOUND,
                "llm_api.errors.profile_selector_unavailable",
                input.selector(),
            )
            .await;
        }
        Ok(Selection::Missing) => {
            return detail(StatusCode::NOT_FOUND, "Language model not found.");
        }
        Ok(Selection::Unsupported) => return unsupported_wire(route),
        Ok(Selection::Unavailable) => {
            return detail(
                StatusCode::BAD_GATEWAY,
                "The Responses provider is unavailable.",
            );
        }
        Err(_) => return internal(),
    };
    let Some(key) = context
        .encryption
        .as_ref()
        .and_then(|encryption| encryption.decrypt_credential(&model.encrypted_key).ok())
        .filter(|key| !key.trim().is_empty())
    else {
        return detail(
            StatusCode::BAD_GATEWAY,
            "The Responses provider is not configured.",
        );
    };
    let Ok(minutes) = query_scalar::<_, String>("SELECT value FROM public.params WHERE name='LLM_CALL_TIMEOUT_MINUTES' AND value IS NOT NULL")
        .fetch_optional(&mut *tx).await else { return internal() };
    let timeout = Duration::from_secs(
        60 * minutes
            .as_deref()
            .and_then(|n| n.parse::<u64>().ok())
            .filter(|n| (1..=1440).contains(n))
            .unwrap_or(30),
    );
    let call =
        match gateway::reserve(&mut tx, input, model, &key, user, label, token_id, timeout).await {
            Ok(Admission::Open(call)) => call,
            Ok(Admission::Denied(receipt)) => return rejected(receipt),
            Ok(Admission::MissingTranscript) => {
                return detail(StatusCode::NOT_FOUND, "Function call receipt not found.");
            }
            Ok(Admission::UsedTranscript) => {
                return detail(
                    StatusCode::CONFLICT,
                    "The function call receipt already has a continuation.",
                );
            }
            Err(_) => return internal(),
        };
    let (head, ready) = oneshot::channel();
    let (alive, closed) = oneshot::channel();
    let (reader, writer) = duplex(64 * 1024);
    let call_id = call.call_id().to_owned();
    let inference_id = call.inference_id().to_owned();
    // The background runner owns commit and cleanup, but may send only while
    // this handler/body holds the client-side end. No detached replay exists.
    tokio::spawn(deliver(context, tx, call, head, closed, writer));
    let (status, content_type, body) = match ready.await {
        Ok(Head::Stream) => (
            StatusCode::OK,
            STREAM_TYPE,
            Body::from_stream(ReaderStream::new(ClientBody {
                reader,
                _alive: alive,
            })),
        ),
        Ok(Head::Json(body)) => (
            StatusCode::OK,
            JSON_TYPE,
            Json(body).into_response().into_body(),
        ),
        Ok(Head::Rejected(code, body)) => (
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
            JSON_TYPE,
            Json(body).into_response().into_body(),
        ),
        Ok(Head::Failed(message)) => (
            StatusCode::BAD_GATEWAY,
            JSON_TYPE,
            Json(json!({"detail":message})).into_response().into_body(),
        ),
        Err(_) => return internal(),
    };
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .header("x-galaris-inference-id", inference_id)
        .header("x-galaris-llm-call-id", call_id)
        .body(body)
        .unwrap_or_else(|_| internal())
}

fn rejected(mut receipt: Value) -> Response {
    match receipt["state"].as_str() {
        Some("provider_unavailable") => detail(
            StatusCode::BAD_GATEWAY,
            "The Responses provider is unavailable.",
        ),
        Some("lost_lease") => internal(),
        Some("saturated") => (
            StatusCode::TOO_MANY_REQUESTS,
            [("x-should-retry", "false")],
            Json(json!({"detail":"The Responses provider is currently at capacity."})),
        )
            .into_response(),
        _ => {
            // Return the common budget owner's refusal (including the blocked
            // period and credit details) without starting an inference.
            if let Some(fields) = receipt.as_object_mut() {
                fields.remove("state");
            }
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("x-should-retry", "false")],
                Json(json!({"detail":receipt})),
            )
                .into_response()
        }
    }
}

pub(crate) struct ClientBody {
    reader: DuplexStream,
    _alive: oneshot::Sender<()>,
}

impl ClientBody {
    pub(crate) fn new(reader: DuplexStream, alive: oneshot::Sender<()>) -> Self {
        Self { reader, _alive: alive }
    }
}

impl AsyncRead for ClientBody {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut PollContext<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.reader).poll_read(cx, output)
    }
}

enum Head {
    Stream,
    Json(Value),
    Rejected(u16, Value),
    Failed(&'static str),
}
enum End {
    Client,
    Lease,
}

async fn live<T>(
    context: &Context,
    call: &Call,
    closed: &mut oneshot::Receiver<()>,
    heartbeat: &mut Interval,
    future: impl Future<Output = T>,
) -> Result<T, End> {
    let mut future = pin!(future);
    loop {
        tokio::select! {
            biased;
            _ = &mut *closed => return Err(End::Client),
            answer = &mut future => return Ok(answer),
            _ = heartbeat.tick() => {
                let Ok(mut tx) = context.writer.begin().await else { return Err(End::Lease) };
                if !matches!(call.renew(&mut tx).await, Ok(true)) || tx.commit().await.is_err() { return Err(End::Lease); }
            }
        }
    }
}

async fn deliver(
    context: Context,
    tx: Transaction<'static, Postgres>,
    mut call: Box<Call>,
    head: oneshot::Sender<Head>,
    mut closed: oneshot::Receiver<()>,
    mut output: DuplexStream,
) {
    if head.is_closed() {
        return;
    }
    if tx.commit().await.is_err() {
        return;
    }
    let started = Instant::now();
    let mut progress = Progress::default();
    let mut heartbeat = interval_at(started + KEEP, KEEP);
    let opened = call.open();
    let mut upstream = match live(&context, &call, &mut closed, &mut heartbeat, opened).await {
        Ok(Ok(Upstream::Stream(stream))) => stream,
        Ok(Ok(Upstream::AnthropicJson(upstream))) => {
            deliver_anthropic_json(
                &context,
                &call,
                head,
                &mut closed,
                &mut heartbeat,
                started,
                upstream,
            )
            .await;
            return;
        }
        Ok(Ok(Upstream::HttpError {
            code,
            body,
            retry_after,
        })) => {
            let mut headers = json!({"x-galaris-llm-call-id":call.call_id()});
            if let Some(retry_after) = retry_after {
                headers["retry-after"] = json!(retry_after);
            }
            let outcome = async {
                let mut tx = context.writer.begin().await?;
                call.headers(&mut tx, code, headers, false).await?;
                call.publish_body(&mut tx, &body, None).await?;
                progress.set_elapsed(started.elapsed().as_secs_f64());
                call.settle(
                    &mut tx,
                    &context.settings,
                    progress,
                    None,
                    Settlement::Failed("The Responses provider rejected the request.", None),
                )
                .await?;
                tx.commit().await
            }
            .await;
            let _ = head.send(if outcome.is_ok() {
                Head::Rejected(code, body)
            } else {
                Head::Failed("Unable to persist the Responses rejection.")
            });
            return;
        }
        Ok(Err(message)) => {
            let saved = finish(
                &context,
                &call,
                progress,
                started,
                None,
                Settlement::Failed(message, None),
            )
            .await;
            let _ = head.send(Head::Failed(if saved {
                message
            } else {
                "Unable to persist the Responses failure."
            }));
            return;
        }
        Err(End::Client) => {
            finish(
                &context,
                &call,
                progress,
                started,
                None,
                Settlement::Stopped,
            )
            .await;
            return;
        }
        Err(End::Lease) => {
            finish(
                &context,
                &call,
                progress,
                started,
                None,
                Settlement::Stopped,
            )
            .await;
            let _ = head.send(Head::Failed(
                "The Responses execution authority is no longer available.",
            ));
            return;
        }
    };
    let request_id = upstream.request_id.clone();
    let opened = async {
        let mut tx = context.writer.begin().await?;
        call.headers(
            &mut tx,
            200,
            json!({"content-type":STREAM_TYPE,"cache-control":"no-cache",
            "x-accel-buffering":"no","x-galaris-llm-call-id":call.call_id()}),
            true,
        )
        .await?;
        tx.commit().await
    }
    .await;
    if opened.is_err() {
        drop(upstream);
        finish(
            &context,
            &call,
            progress,
            started,
            request_id,
            Settlement::Failed("Unable to persist Responses headers.", None),
        )
        .await;
        let _ = head.send(Head::Failed("Unable to persist Responses headers."));
        return;
    }
    if head.send(Head::Stream).is_err() {
        drop(upstream);
        finish(
            &context,
            &call,
            progress,
            started,
            request_id,
            Settlement::Stopped,
        )
        .await;
        return;
    }

    let mut decoder = call.decoder();
    let mut final_wire = Vec::new();
    let settlement = 'stream: loop {
        let current = match live(
            &context,
            &call,
            &mut closed,
            &mut heartbeat,
            upstream.chunk(),
        )
        .await
        {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => {
                break Settlement::Failed(
                    "The Responses stream ended without a terminal receipt.",
                    None,
                );
            }
            Ok(Err(message)) => break Settlement::Failed(message, None),
            Err(_) => break Settlement::Stopped,
        };
        let (mut frames, decoding) = decoder.push(&current);
        if decoding.is_ok()
            && let Some((success, terminal)) =
                frames.last_mut().and_then(|frame| frame.terminal.take())
        {
            // A client that stops reading while this complete batch is buffered
            // must not erase the terminal receipt we already decoded.
            final_wire = frames;
            break if success {
                Settlement::Complete(terminal)
            } else {
                Settlement::Failed(
                    "The Responses provider ended with an error.",
                    Some(terminal),
                )
            };
        }
        for frame in frames {
            if frame.terminal.is_some() {
                break 'stream Settlement::Failed("Conflicting terminal Responses evidence.", None);
            }
            let persisted = async {
                let mut tx = context.writer.begin().await?;
                call.publish(&mut tx, &frame, &mut progress).await?;
                tx.commit().await
            }
            .await;
            if persisted.is_err() {
                break 'stream Settlement::Failed("Unable to persist Responses progress.", None);
            }
            if !matches!(
                live(
                    &context,
                    &call,
                    &mut closed,
                    &mut heartbeat,
                    output.write_all(&frame.wire)
                )
                .await,
                Ok(Ok(()))
            ) {
                break 'stream Settlement::Stopped;
            }
        }
        if let Err(message) = decoding {
            break Settlement::Failed(message, None);
        }
    };
    // The actual upstream is closed before a stop is acknowledged. A complete
    // provider receipt is durable before the terminal frame leaves the socket.
    drop(upstream);
    let failed = matches!(settlement, Settlement::Failed(_, _));
    let mut progress = progress;
    progress.set_elapsed(started.elapsed().as_secs_f64());
    let committed = async {
        let mut tx = context.writer.begin().await?;
        for frame in &final_wire {
            call.publish(&mut tx, frame, &mut progress).await?;
        }
        call.settle(&mut tx, &context.settings, progress, request_id, settlement)
            .await?;
        tx.commit().await
    }
    .await;
    if committed.is_ok() {
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            if failed && final_wire.is_empty() {
                let error: &[u8] = if call.is_anthropic() { anthropic_gateway_http::STREAM_ERROR } else {
                    b"event: error\ndata: {\"type\":\"error\",\"code\":\"response_incomplete\",\"message\":\"The Responses stream did not complete.\"}\n\n"
                };
                output.write_all(error).await?;
            }
            for frame in final_wire { output.write_all(&frame.wire).await?; }
            Ok::<(), io::Error>(())
        }).await;
    }
}

async fn deliver_anthropic_json(
    context: &Context,
    call: &Call,
    head: oneshot::Sender<Head>,
    closed: &mut oneshot::Receiver<()>,
    heartbeat: &mut Interval,
    started: Instant,
    upstream: gateway::ProviderStream,
) {
    let request_id = upstream.request_id.clone();
    let mut progress = Progress::default();
    // The future owns the upstream, so the cancellation branch drops the
    // actual HTTP body before releasing the permit and recording the stop.
    let receipt = live(
        context,
        call,
        closed,
        heartbeat,
        call.read_anthropic_json(upstream),
    )
    .await;
    match receipt {
        Ok(Ok((body, text, receipt))) => {
            progress.set_elapsed(started.elapsed().as_secs_f64());
            let committed = async {
                let mut tx = context.writer.begin().await?;
                call.headers(
                    &mut tx,
                    200,
                    json!({"content-type":JSON_TYPE,"cache-control":"no-cache",
                        "x-accel-buffering":"no","x-galaris-llm-call-id":call.call_id()}),
                    false,
                )
                .await?;
                call.publish_body(&mut tx, &body, Some((&text, &mut progress)))
                    .await?;
                call.settle(
                    &mut tx,
                    &context.settings,
                    progress,
                    request_id,
                    Settlement::Complete(receipt),
                )
                .await?;
                tx.commit().await
            }
            .await;
            // JSON headers and body leave together, only after the terminal
            // physical receipt and two corresponding wire events are durable.
            let _ = head.send(if committed.is_ok() {
                Head::Json(body)
            } else {
                Head::Failed("Unable to persist the Anthropic Messages response.")
            });
        }
        Ok(Err(message)) => {
            let saved = finish(
                context,
                call,
                progress,
                started,
                request_id,
                Settlement::Failed(message, None),
            )
            .await;
            let _ = head.send(Head::Failed(if saved {
                message
            } else {
                "Unable to persist the Anthropic Messages failure."
            }));
        }
        Err(end) => {
            finish(
                context,
                call,
                progress,
                started,
                request_id,
                Settlement::Stopped,
            )
            .await;
            if matches!(end, End::Lease) {
                let _ = head.send(Head::Failed(
                    "The Anthropic Messages execution authority is no longer available.",
                ));
            }
        }
    }
}

async fn finish(
    context: &Context,
    call: &Call,
    mut progress: Progress,
    started: Instant,
    request_id: Option<String>,
    settlement: Settlement,
) -> bool {
    progress.set_elapsed(started.elapsed().as_secs_f64());
    let Ok(mut tx) = context.writer.begin().await else {
        return false;
    };
    if call
        .settle(&mut tx, &context.settings, progress, request_id, settlement)
        .await
        .is_err()
    {
        return false;
    }
    tx.commit().await.is_ok()
}

async fn read(
    State(context): State<Context>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Response {
    let response = context
        .auth
        .authorized_response(&headers, ACCESS, move |db, caller| {
            Box::pin(async move {
                let Some(id) = galaris_task::recent_read::uuid(&raw) else {
                    return Ok(detail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Invalid inference identifier.",
                    ));
                };
                let global = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
                Ok(
                    match gateway::read(db, &id, caller.identity.user_id, global).await? {
                        Some(status) => Json(status).into_response(),
                        None => detail(StatusCode::NOT_FOUND, "Inference not found."),
                    },
                )
            })
        })
        .await;
    denial(response)
}
