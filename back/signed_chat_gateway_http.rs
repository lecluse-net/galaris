//! Standalone OpenAI Chat Completions ingress for verified signed providers.

use std::{future::Future, pin::pin, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgConnection, PgPool, Postgres, Settings, Transaction, query_scalar};
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_llm::{
    provider_profile::{SignedChatProfile, validate_definition},
    standalone_signed_chat::{
        self as chat, Admission, Call, Input, InputFault, OpenProof, Progress, Selection,
        Settlement, Upstream,
    },
    standard_chat_profile::{DeepSeek, Fault},
};
use galaris_params::ParameterEncryption;
use galaris_plugin::{
    admin::{CatalogueRevocations, LockedInstallation},
    document_projection::HostPolicy,
    provider_projection,
};
use galaris_user::{access::lock_bound_credential, personal_tokens::label_for_bound_token};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncWriteExt, DuplexStream, duplex},
    sync::oneshot,
    time::{Instant, Interval, interval_at},
};
use tokio_util::io::ReaderStream;

use crate::responses_gateway_http::ClientBody;

const PRIVILEGE: &str = "LLM_API_ACCESS";
const KEEP: Duration = Duration::from_secs(5);
const SSE: &str = "text/event-stream; charset=utf-8";
const AUTHORITY_LOST: &str = "The signed Chat execution authority is no longer available.";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    settings: Settings,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(
    api: ApplicationReads,
    writer: PgPool,
    settings: Settings,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
    encryption: Option<Arc<ParameterEncryption>>,
) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/llm/openai/chat/completions",
                post(completions).fallback(reject_method),
            )
            .with_state(Context {
                api,
                writer,
                settings,
                policy,
                revocations,
                encryption,
            }),
    )
}

async fn selected(
    context: &Context,
    db: &mut PgConnection,
    code: &str,
) -> Result<Option<SignedChatProfile>, galaris_database::Error> {
    let found = provider_projection::resolve(
        db,
        &context.policy,
        &context.revocations,
        code,
        validate_definition,
    )
    .await?;
    found
        .map(|found| {
            SignedChatProfile::from_verified_source(
                &found.profile.code,
                &found.digest,
                &found.profile.label_en,
                &found.profile.source,
            )
            .map_err(|_| {
                galaris_database::Error::Protocol(
                    "Invalid verified signed Chat provider".to_owned(),
                )
            })
        })
        .transpose()
}

async fn completions(State(context): State<Context>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let headers = parts.headers;
    let preliminary = match context.api.authorize(&headers, &[PRIVILEGE]).await {
        Ok(identity) => identity,
        Err(response) => return challenge(response),
    };
    if headers
        .keys()
        .any(|name| name.as_str().starts_with("x-galaris-"))
    {
        return detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Runtime routing overrides are not available for this Chat request.",
        );
    }
    let Ok(bytes) = to_bytes(body, chat::HTTP_BODY_LIMIT).await else {
        return detail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "The Chat input exceeds the supported size.",
        );
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Chat JSON.");
    };
    // The effort selects an input grammar, not an upstream account. A
    // provider is chosen only by the explicitly requested model's DB row.
    let direct = body.get("reasoning_effort").is_some();
    let input = if direct {
        match DeepSeek::parse_input(body) {
            Ok(input) => input,
            Err(_) => return unsupported(),
        }
    } else {
        match Input::parse(body) {
            Ok(input) => input,
            Err(InputFault::Invalid(message)) => {
                return detail(StatusCode::UNPROCESSABLE_ENTITY, message);
            }
            Err(InputFault::Unsupported) => return unsupported(),
        }
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    if !direct && LockedInstallation::acquire(&mut tx).await.is_err() {
        return internal();
    }
    let user = preliminary.user_id;
    let Ok(granted) = lock_effective_privilege(&mut tx, user, preliminary.role_id, PRIVILEGE).await
    else {
        return internal();
    };
    let caller = match context
        .api
        .authorize_context_on(&mut tx, &headers, &[PRIVILEGE])
        .await
    {
        Ok(caller) => caller,
        Err(response) => return challenge(response),
    };
    if !granted || caller.identity != preliminary {
        return detail(StatusCode::FORBIDDEN, "LLM_API_ACCESS is required.");
    }
    match lock_bound_credential(&mut tx, user, caller.identity.bound_credential()).await {
        Ok(true) => (),
        Ok(false) => return challenge(detail(StatusCode::UNAUTHORIZED, "Invalid LLM token.")),
        Err(_) => return internal(),
    }
    let Ok(label) = label_for_bound_token(&mut tx, user, caller.identity.bound_credential()).await
    else {
        return internal();
    };
    let configured = match chat::model(&mut tx, &input).await {
        Ok(Selection::Configured(model)) => model,
        Ok(Selection::Missing) => {
            return detail(StatusCode::NOT_FOUND, "Language model not found.");
        }
        Ok(Selection::Unavailable) => return unavailable(),
        Ok(Selection::Unsupported) => return unsupported(),
        Err(_) => return internal(),
    };
    let model = match (direct, configured.catalog_code() == "deepseek") {
        (true, true) => match configured.bind_deepseek() {
            Ok(bound) => bound,
            Err(Fault::InvalidEndpoint) => return unavailable(),
            Err(_) => return unsupported(),
        },
        (false, false) => {
            let profile = match selected(&context, &mut tx, configured.catalog_code()).await {
                Ok(Some(profile)) => profile,
                Ok(None) => return unavailable(),
                Err(_) => return internal(),
            };
            let Some(bound) = configured.bind(&profile) else {
                return unavailable();
            };
            bound
        }
        _ => return unsupported(),
    };
    let key = match model.encrypted_key() {
        None => None,
        Some(encrypted) => match context
            .encryption
            .as_ref()
            .and_then(|encryption| encryption.decrypt_credential(encrypted).ok())
        {
            Some(clear) => Some(clear),
            None => return unavailable(),
        },
    };
    let Ok(minutes) = query_scalar::<_, String>("SELECT value FROM public.params WHERE name='LLM_CALL_TIMEOUT_MINUTES' AND value IS NOT NULL")
        .fetch_optional(&mut *tx).await else { return internal() };
    let timeout = Duration::from_secs(
        60 * minutes
            .as_deref()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| (1..=1440).contains(value))
            .unwrap_or(30),
    );
    let call =
        match chat::reserve(&mut tx, input, model, key.as_deref(), user, label, timeout).await {
            Ok(Admission::Open(call)) => call,
            Ok(Admission::Denied(receipt)) => return rejected(receipt),
            Ok(Admission::CredentialUnavailable) => return unavailable(),
            Err(_) => return internal(),
        };
    let (send_head, receive_head) = oneshot::channel();
    let (alive, closed) = oneshot::channel();
    let (reader, output) = duplex(64 * 1024);
    let ids = (call.inference_id().to_owned(), call.call_id().to_owned());
    tokio::spawn(deliver(context, tx, call, send_head, closed, output));
    let mut response = match receive_head.await {
        Ok(Head::Stream) => Response::builder()
            .header(header::CONTENT_TYPE, SSE)
            .body(Body::from_stream(ReaderStream::new(ClientBody::new(
                reader, alive,
            ))))
            .unwrap_or_else(|_| internal()),
        Ok(Head::Json(value)) => Json(value).into_response(),
        Ok(Head::Rejected(status, retry_after)) => {
            let mut response = detail(status, "The signed Chat provider rejected the request.");
            if let Some(value) = retry_after.and_then(|retry| HeaderValue::from_str(&retry).ok()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            response
        }
        Ok(Head::Failed(message)) => detail(StatusCode::BAD_GATEWAY, message),
        Err(_) => return internal(),
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    if let (Ok(inference), Ok(call)) =
        (HeaderValue::from_str(&ids.0), HeaderValue::from_str(&ids.1))
    {
        headers.insert("x-galaris-inference-id", inference);
        headers.insert("x-galaris-llm-call-id", call);
    }
    response
}

fn detail(status: StatusCode, text: &str) -> Response {
    (status, Json(json!({"detail":text}))).into_response()
}

fn internal() -> Response {
    detail(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The native signed Chat gateway is unavailable.",
    )
}

fn unavailable() -> Response {
    detail(StatusCode::BAD_GATEWAY, "The Chat provider is unavailable.")
}

fn unsupported() -> Response {
    detail(
        StatusCode::NOT_IMPLEMENTED,
        "Native Chat supports signed provider text completion and direct DeepSeek text streaming with explicit reasoning_effort=none.",
    )
}

fn challenge(mut response: Response) -> Response {
    if response.status() == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

fn rejected(mut receipt: Value) -> Response {
    match receipt["state"].as_str() {
        Some("provider_unavailable") => unavailable(),
        Some("lost_lease") => internal(),
        Some("saturated") => (
            StatusCode::TOO_MANY_REQUESTS,
            [("x-should-retry", "false")],
            Json(json!({"detail":"The signed Chat provider is currently at capacity."})),
        )
            .into_response(),
        _ => {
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

enum Head {
    Stream,
    Json(Value),
    Rejected(StatusCode, Option<String>),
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
    work: impl Future<Output = T>,
) -> Result<T, End> {
    let mut work = pin!(work);
    loop {
        tokio::select! {
            biased;
            _ = &mut *closed => return Err(End::Client),
            value = &mut work => return Ok(value),
            _ = heartbeat.tick() => {
                let Ok(mut tx) = context.writer.begin().await else { return Err(End::Lease) };
                if !matches!(call.renew(&mut tx).await, Ok(true)) || tx.commit().await.is_err() { return Err(End::Lease) }
            }
        }
    }
}

struct Delivery {
    context: Context,
    call: Box<Call>,
    closed: oneshot::Receiver<()>,
    heartbeat: Interval,
    started: Instant,
}

impl Delivery {
    async fn save(
        &self,
        mut progress: Progress,
        request_id: Option<String>,
        terminal: Settlement,
    ) -> bool {
        let Ok(mut tx) = self.context.writer.begin().await else {
            return false;
        };
        progress.set_elapsed(self.started.elapsed().as_secs_f64());
        self.call
            .settle(
                &mut tx,
                &self.context.settings,
                progress,
                request_id,
                terminal,
            )
            .await
            .is_ok()
            && tx.commit().await.is_ok()
    }

    async fn early(&self, head: oneshot::Sender<Head>, end: End, request_id: Option<String>) {
        let terminal = match end {
            End::Client => Settlement::Stopped,
            End::Lease => Settlement::Failed(AUTHORITY_LOST),
        };
        self.save(Progress::default(), request_id, terminal).await;
        if matches!(end, End::Lease) {
            let _ = head.send(Head::Failed(AUTHORITY_LOST));
        }
    }
}

async fn deliver(
    context: Context,
    tx: Transaction<'static, Postgres>,
    call: Box<Call>,
    head: oneshot::Sender<Head>,
    closed: oneshot::Receiver<()>,
    mut output: DuplexStream,
) {
    if head.is_closed() || tx.commit().await.is_err() {
        return;
    }
    let started = Instant::now();
    let mut delivery = Delivery {
        context,
        call,
        closed,
        heartbeat: interval_at(started + KEEP, KEEP),
        started,
    };
    let verified = live(
        &delivery.context,
        &delivery.call,
        &mut delivery.closed,
        &mut delivery.heartbeat,
        async {
            // The archive projection reads both the active receipt and the
            // archive. Withdrawal must not interleave these two reads.
            let mut tx = delivery.context.writer.begin().await?;
            let proof = if delivery.call.is_deepseek() {
                OpenProof::DeepSeek(delivery.call.verify_deepseek(&mut tx).await?)
            } else {
                let mut registry = LockedInstallation::acquire(&mut tx).await.map_err(|_| {
                    galaris_database::Error::Protocol(
                        "Unable to lock the signed provider registry".to_owned(),
                    )
                })?;
                OpenProof::Signed(
                    selected(
                        &delivery.context,
                        registry.connection(),
                        delivery.call.profile_code(),
                    )
                    .await?,
                )
            };
            tx.commit().await?;
            Ok::<_, galaris_database::Error>(proof)
        },
    )
    .await;
    let proof = match verified {
        Ok(Ok(proof)) => proof,
        Ok(Err(_)) => {
            let message = "Unable to verify the selected Chat provider.";
            delivery
                .save(Progress::default(), None, Settlement::Failed(message))
                .await;
            let _ = head.send(Head::Failed(message));
            return;
        }
        Err(end) => {
            delivery.early(head, end, None).await;
            return;
        }
    };
    let opened = delivery.call.open(proof);
    let upstream = match live(
        &delivery.context,
        &delivery.call,
        &mut delivery.closed,
        &mut delivery.heartbeat,
        opened,
    )
    .await
    {
        Ok(Ok(upstream)) => upstream,
        Ok(Err(message)) => {
            let saved = delivery
                .save(Progress::default(), None, Settlement::Failed(message))
                .await;
            let _ = head.send(Head::Failed(if saved {
                message
            } else {
                "Unable to persist the signed Chat failure."
            }));
            return;
        }
        Err(end) => {
            delivery.early(head, end, None).await;
            return;
        }
    };
    match upstream {
        Upstream::Rejected {
            status,
            retry_after,
        } => {
            let status = StatusCode::from_u16(status)
                .ok()
                .filter(|s| s.is_client_error() || s.is_server_error())
                .unwrap_or(StatusCode::BAD_GATEWAY);
            let outcome = async {
                let mut tx = delivery.context.writer.begin().await?;
                let mut headers = json!({"content-type":"application/json"});
                if let Some(value) = &retry_after {
                    headers["retry-after"] = json!(value);
                }
                delivery
                    .call
                    .headers(&mut tx, status.as_u16(), headers, false)
                    .await?;
                let mut progress = Progress::default();
                progress.set_elapsed(delivery.started.elapsed().as_secs_f64());
                delivery
                    .call
                    .settle(
                        &mut tx,
                        &delivery.context.settings,
                        progress,
                        None,
                        Settlement::Failed("The signed Chat provider rejected the request."),
                    )
                    .await?;
                tx.commit().await
            }
            .await;
            let _ = head.send(if outcome.is_ok() {
                Head::Rejected(status, retry_after)
            } else {
                Head::Failed("Unable to persist the signed Chat rejection.")
            });
        }
        Upstream::Json(upstream) => {
            let request_id = upstream.request_id.clone();
            let reply = match live(
                &delivery.context,
                &delivery.call,
                &mut delivery.closed,
                &mut delivery.heartbeat,
                delivery.call.read_json(upstream),
            )
            .await
            {
                Ok(Ok(reply)) => reply,
                Ok(Err(message)) => {
                    let saved = delivery
                        .save(Progress::default(), request_id, Settlement::Failed(message))
                        .await;
                    let _ = head.send(Head::Failed(if saved {
                        message
                    } else {
                        "Unable to persist the signed Chat failure."
                    }));
                    return;
                }
                Err(end) => {
                    delivery.early(head, end, request_id).await;
                    return;
                }
            };
            let outcome = async {
                let mut tx = delivery.context.writer.begin().await?;
                delivery
                    .call
                    .headers(
                        &mut tx,
                        200,
                        json!({"content-type":"application/json"}),
                        false,
                    )
                    .await?;
                let mut progress = Progress::default();
                delivery
                    .call
                    .publish_json(&mut tx, &reply, &mut progress)
                    .await?;
                progress.set_elapsed(delivery.started.elapsed().as_secs_f64());
                delivery
                    .call
                    .settle(
                        &mut tx,
                        &delivery.context.settings,
                        progress,
                        request_id,
                        Settlement::Complete(reply.receipt),
                    )
                    .await?;
                tx.commit().await?;
                Ok::<_, galaris_database::Error>(reply.body)
            }
            .await;
            let _ = head.send(match outcome {
                Ok(body) => Head::Json(body),
                Err(_) => Head::Failed("Unable to persist the signed Chat result."),
            });
        }
        Upstream::Stream(mut upstream) => {
            let request_id = upstream.request_id.clone();
            let saved = async {
                let mut tx = delivery.context.writer.begin().await?;
                delivery
                    .call
                    .headers(
                        &mut tx,
                        200,
                        json!({"content-type":SSE,"cache-control":"no-cache"}),
                        true,
                    )
                    .await?;
                tx.commit().await
            }
            .await;
            if saved.is_err() {
                drop(upstream);
                let message = "Unable to persist signed Chat headers.";
                delivery
                    .save(Progress::default(), request_id, Settlement::Failed(message))
                    .await;
                let _ = head.send(Head::Failed(message));
                return;
            }
            if head.send(Head::Stream).is_err() {
                drop(upstream);
                delivery
                    .save(Progress::default(), request_id, Settlement::Stopped)
                    .await;
                return;
            }
            let mut progress = Progress::default();
            let mut decoder = delivery.call.decoder();
            let mut final_wire = Vec::new();
            let terminal = 'stream: loop {
                let chunk = match live(
                    &delivery.context,
                    &delivery.call,
                    &mut delivery.closed,
                    &mut delivery.heartbeat,
                    upstream.chunk(),
                )
                .await
                {
                    Ok(Ok(Some(chunk))) => chunk,
                    Ok(Ok(None)) => {
                        break Settlement::Failed(
                            "The signed Chat stream ended without a terminal receipt.",
                        );
                    }
                    Ok(Err(message)) => break Settlement::Failed(message),
                    Err(End::Client) => break Settlement::Stopped,
                    Err(End::Lease) => break Settlement::Failed(AUTHORITY_LOST),
                };
                let (mut frames, decoded) = decoder.push(&chunk);
                if decoded.is_ok()
                    && let Some(receipt) = frames.last_mut().and_then(|frame| frame.terminal.take())
                {
                    final_wire = frames;
                    break Settlement::Complete(receipt);
                }
                for frame in frames {
                    if frame.terminal.is_some() {
                        break 'stream Settlement::Failed(
                            "Conflicting signed Chat terminal evidence.",
                        );
                    }
                    let saved = async {
                        let mut tx = delivery.context.writer.begin().await?;
                        delivery
                            .call
                            .publish(&mut tx, &frame, &mut progress)
                            .await?;
                        tx.commit().await
                    }
                    .await;
                    if saved.is_err() {
                        break 'stream Settlement::Failed(
                            "Unable to persist signed Chat progress.",
                        );
                    }
                    match live(
                        &delivery.context,
                        &delivery.call,
                        &mut delivery.closed,
                        &mut delivery.heartbeat,
                        output.write_all(&frame.wire),
                    )
                    .await
                    {
                        Ok(Ok(())) => (),
                        Err(End::Lease) => break 'stream Settlement::Failed(AUTHORITY_LOST),
                        Ok(Err(_)) | Err(End::Client) => break 'stream Settlement::Stopped,
                    }
                }
                if let Err(message) = decoded {
                    break Settlement::Failed(message);
                }
            };
            drop(upstream);
            let failed = matches!(terminal, Settlement::Failed(_));
            let committed = async {
                let mut tx = delivery.context.writer.begin().await?;
                for frame in &final_wire {
                    delivery.call.publish(&mut tx, frame, &mut progress).await?;
                }
                progress.set_elapsed(delivery.started.elapsed().as_secs_f64());
                delivery
                    .call
                    .settle(
                        &mut tx,
                        &delivery.context.settings,
                        progress,
                        request_id,
                        terminal,
                    )
                    .await?;
                tx.commit().await
            }
            .await;
            if committed.is_ok() {
                let _ = tokio::time::timeout(KEEP, async {
                    if failed {
                        output.write_all(b"data: {\"error\":{\"code\":\"stream_incomplete\",\"message\":\"The signed Chat stream did not complete.\"}}\n\n").await?;
                    }
                    for frame in final_wire { output.write_all(&frame.wire).await?; }
                    Ok::<_, std::io::Error>(())
                }).await;
            }
        }
    }
}
