//! Write transactions for native Chat and the explicit Respond action.

use std::sync::Arc;

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{MethodRouter, get, post},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_chat::{
    standalone_draft::{self as draft, DraftFault},
    standalone_room_read::Caller,
    standalone_room_write::{self as chat, Rejection, SEND_PRIVILEGES, Submission},
};
use galaris_conversation::standalone_control::{self as control, Control};
use galaris_conversation::standalone_deep::{self as deep, Runtime as DeepRuntime, Stop as DeepStop};
use galaris_conversation::standalone_round::attachment::Resolver;
use galaris_database::{PgPool, Postgres, Settings, Transaction};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_storage::legacy_read::native_resource_id;
use galaris_user::access::AccessMethod;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const CONTROL_BODY_BYTES: usize = 4096;

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    settings: Settings,
    attachments: Option<Arc<dyn Resolver>>,
    deep: Option<DeepRuntime>,
}

/// This POST is composed with GET by the caller when a normal Chat worker is
/// mounted or in an exact isolated admission qualification snapshot.
pub fn admission_method(api: ApplicationReads, writer: PgPool, settings: Settings) -> MethodRouter {
    post(submit).with_state(Context { api, writer, settings, attachments: None, deep: None })
}

pub fn admission_method_with_attachments(
    api: ApplicationReads, writer: PgPool, settings: Settings, attachments: Arc<dyn Resolver>,
) -> MethodRouter {
    post(submit).with_state(Context { api, writer, settings, attachments: Some(attachments), deep: None })
}

pub fn admission_method_with_deep(
    api: ApplicationReads, writer: PgPool, settings: Settings,
    attachments: Arc<dyn Resolver>, deep: DeepRuntime,
) -> MethodRouter {
    post(submit).with_state(Context { api, writer, settings, attachments: Some(attachments), deep: Some(deep) })
}

pub fn deep_stop_router(api: ApplicationReads, writer: PgPool, settings: Settings, deep: DeepRuntime) -> Router {
    secure_routes(
        Router::new()
            .route("/api/chat/rooms/{room_id}/deep/{submission_id}/stop", post(stop_deep).fallback(reject_method))
            .with_state(Context { api, writer, settings, attachments: None, deep: Some(deep) }),
    )
}

/// Compose only with the native Response-only worker.
pub fn control_router(api: ApplicationReads, writer: PgPool, settings: Settings) -> Router {
    secure_routes(
        Router::new()
            .route("/api/chat/rooms/{room_id}/activity/{round_id}/control",
                post(respond).fallback(reject_method))
            .with_state(Context { api, writer, settings, attachments: None, deep: None }),
    )
}

pub fn draft_router(api: ApplicationReads, writer: PgPool, settings: Settings) -> Router {
    draft_routes(Context { api, writer, settings, attachments: None, deep: None })
}

pub fn draft_router_with_attachments(
    api: ApplicationReads, writer: PgPool, settings: Settings, attachments: Arc<dyn Resolver>,
) -> Router {
    draft_routes(Context { api, writer, settings, attachments: Some(attachments), deep: None })
}

fn draft_routes(context: Context) -> Router {
    secure_routes(
        Router::new()
            .route("/api/chat/rooms/{room_id}/draft",
                get(read_draft).head(reject_method).put(write_draft).fallback(reject_method))
            .with_state(context),
    )
}

fn message(status: StatusCode, detail: impl Into<String>) -> Response {
    (status, Json(json!({"detail": detail.into()}))).into_response()
}

fn internal() -> Response {
    message(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

fn invalid(field: &'static str, detail: &'static str) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{"loc":["body",field],"type":"value_error","msg":detail}]}))).into_response()
}

fn canonical(id: &str, field: &'static str) -> Result<String, Response> {
    native_resource_id(id).map_err(|_| invalid(field, "Input should be a valid UUID."))
}

async fn payload<D: DeserializeOwned>(
    ctx: &Context,
    req: Request,
    limit: usize,
) -> Result<(HeaderMap, D), Response> {
    ctx.api.authorize(req.headers(), SEND_PRIVILEGES).await?;
    let (parts, body) = req.into_parts();
    let body = to_bytes(body, limit).await.map_err(|_|
        message(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"))?;
    let parsed = serde_json::from_slice(&body).map_err(|_| invalid("payload", "Invalid Chat request body."))?;
    Ok((parts.headers, parsed))
}

async fn authorized_tx<'a>(
    ctx: &'a Context,
    headers: &HeaderMap,
) -> Result<(Transaction<'a, Postgres>, AuthorizedRead), Response> {
    let mut tx = ctx.writer.begin().await.map_err(|_| internal())?;
    let mut caller = ctx.api.authorize_context_on(&mut tx, headers, SEND_PRIVILEGES).await?;
    let (user, role) = (caller.identity.user_id, caller.identity.role_id);
    if !lock_effective_privilege(&mut tx, user, role, SEND_PRIVILEGES[0]).await.map_err(|_| internal())? {
        return Err(message(StatusCode::FORBIDDEN, "CHAT_SEND is required."));
    }
    if caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL")
        && !lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL").await.map_err(|_| internal())?
    {
        caller.codes.retain(|code| code != "AGENT_MANAGE_ALL");
    }
    Ok((tx, caller))
}

fn actor(caller: &AuthorizedRead) -> Caller<'_> {
    Caller { user: caller.identity.user_id, codes: &caller.codes }
}

fn family(caller: &AuthorizedRead) -> &str {
    match &caller.identity.method {
        AccessMethod::BrowserJwt { session_family } => session_family.as_deref().unwrap_or(""),
        AccessMethod::PersonalToken => "",
    }
}

async fn reject(tx: &mut Transaction<'_, Postgres>, caller: &AuthorizedRead, fault: Rejection) -> Response {
    match fault {
        Rejection::Denied => match caller.message(tx, "authorize_api.errors.assertion_denied").await {
            Ok(detail) => message(StatusCode::FORBIDDEN, detail),
            Err(_) => internal(),
        },
        Rejection::ChatDisabled => message(StatusCode::SERVICE_UNAVAILABLE, "Chat is disabled."),
        Rejection::AgentUnavailable => message(StatusCode::CONFLICT, "The room agent is unavailable."),
        Rejection::Invalid(detail) => message(StatusCode::UNPROCESSABLE_ENTITY, detail),
        Rejection::IdConflict => message(StatusCode::CONFLICT, "The incoming message ID is unavailable in this conversation."),
        Rejection::Unsupported => message(StatusCode::NOT_IMPLEMENTED, "This message requires the complete Chat admission path."),
        Rejection::DraftUnavailable => message(StatusCode::NOT_IMPLEMENTED, "This draft requires attachment support."),
        Rejection::Busy => message(StatusCode::CONFLICT, "This conversation already has a response in progress."),
        Rejection::ModeChanged(deep_enabled) => (StatusCode::CONFLICT, Json(json!({"detail":{
            "code":"chat_mode_changed",
            "deep_enabled": deep_enabled,
            "message":"The conversation mode changed before the message was sent.",
        }}))).into_response(),
    }
}

async fn submit(State(ctx): State<Context>, Path(raw): Path<String>, req: Request) -> Response {
    let (headers, mut input): (_, Submission) = match payload(&ctx, req, MAX_BODY_BYTES).await {
        Ok(parts) => parts,
        Err(response) => return response,
    };
    let ids = (|| {
        let room = canonical(&raw, "room_id")?;
        input.client_message_id = canonical(&input.client_message_id, "client_message_id")?;
        input.reply_to_message_id = input.reply_to_message_id.as_deref()
            .map(|raw| canonical(raw, "reply_to_message_id")).transpose()?;
        Ok(room)
    })();
    let room = match ids {
        Ok(room) => room,
        Err(response) => return response,
    };
    let (mut tx, caller) = match authorized_tx(&ctx, &headers).await {
        Ok(values) => values,
        Err(response) => return response,
    };
    let result = match (ctx.attachments.as_deref(), ctx.deep.as_ref()) {
        (Some(resolver), Some(deep)) => chat::submit_with_deep(
            &mut tx, &ctx.settings, actor(&caller), family(&caller), &room, input, caller.identity.role_id, resolver, deep,
        ).await,
        (Some(resolver), None) => chat::submit_with_attachments(
            &mut tx, &ctx.settings, actor(&caller), family(&caller), &room, input, caller.identity.role_id, resolver,
        ).await,
        (None, _) => chat::submit(&mut tx, &ctx.settings, actor(&caller), family(&caller), &room, input).await,
    };
    match result {
        Ok(Ok(receipt)) => match tx.commit().await {
            Ok(()) => (StatusCode::CREATED, Json(receipt)).into_response(),
            Err(_) => internal(),
        },
        Ok(Err(fault)) => reject(&mut tx, &caller, fault).await,
        Err(_) => internal(),
    }
}

async fn stop_deep(
    State(ctx): State<Context>, Path((room, submission)): Path<(String, String)>, headers: HeaderMap,
) -> Response {
    if let Err(response) = ctx.api.authorize(&headers, SEND_PRIVILEGES).await {
        return response;
    }
    let (room, submission) = match (|| Ok((canonical(&room, "room_id")?, canonical(&submission, "submission_id")?)))() {
        Ok(ids) => ids,
        Err(response) => return response,
    };
    let (mut tx, caller) = match authorized_tx(&ctx, &headers).await {
        Ok(values) => values,
        Err(response) => return response,
    };
    let target = match chat::lock_deep_stop_owner(&mut tx, &actor(&caller), &room).await {
        Ok(Ok(target)) => target,
        Ok(Err(fault)) => return reject(&mut tx, &caller, fault).await,
        Err(_) => return internal(),
    };
    match deep::stop(&mut tx, &target, &submission).await {
        Ok(DeepStop::Accepted) => match tx.commit().await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(_) => internal(),
        },
        Ok(DeepStop::Missing) => message(StatusCode::NOT_FOUND, "Resource not found."),
        Ok(DeepStop::Unsupported) => message(StatusCode::NOT_IMPLEMENTED, "This submission requires the complete Deep worker."),
        Err(_) => internal(),
    }
}

async fn draft_result(
    tx: Transaction<'_, Postgres>,
    result: Result<Result<draft::Snapshot, DraftFault>, galaris_database::Error>,
) -> Response {
    match result {
        Ok(Ok(snapshot)) => match tx.commit().await {
            Ok(()) => Json(snapshot).into_response(),
            Err(_) => internal(),
        },
        Ok(Err(DraftFault::Invalid)) => invalid("content", "Draft values exceed their allowed bounds."),
        Ok(Err(DraftFault::Conflict)) =>
            message(StatusCode::CONFLICT, "Draft changed in another session; the local draft was preserved."),
        Ok(Err(DraftFault::AssetsUnsupported)) =>
            message(StatusCode::NOT_IMPLEMENTED, "This draft requires attachment support."),
        Err(_) => internal(),
    }
}

async fn draft_request<'a>(
    ctx: &'a Context, headers: &HeaderMap, room: &str,
) -> Result<(Transaction<'a, Postgres>, AuthorizedRead), Response> {
    let (mut tx, caller) = authorized_tx(ctx, headers).await?;
    let access = chat::authorize_draft(&mut tx, &actor(&caller), room).await.map_err(|_| internal())?;
    if let Err(fault) = access {
        return Err(reject(&mut tx, &caller, fault).await);
    }
    Ok((tx, caller))
}

async fn read_draft(
    State(ctx): State<Context>, Path(raw): Path<String>, headers: HeaderMap,
) -> Response {
    if let Err(response) = ctx.api.authorize(&headers, SEND_PRIVILEGES).await {
        return response;
    }
    let room = match canonical(&raw, "room_id") {
        Ok(room) => room,
        Err(response) => return response,
    };
    let (mut tx, caller) = match draft_request(&ctx, &headers, &room).await {
        Ok(values) => values,
        Err(response) => return response,
    };
    let scope = draft::Scope { user: caller.identity.user_id, room: &room, family: family(&caller) };
    let result = draft::read(&mut tx, scope).await;
    draft_result(tx, result).await
}

async fn write_draft(State(ctx): State<Context>, Path(raw): Path<String>, req: Request) -> Response {
    let (headers, mut input): (_, draft::Write) = match payload(&ctx, req, MAX_BODY_BYTES).await {
        Ok(parts) => parts,
        Err(response) => return response,
    };
    let room = match (|| {
        let room = canonical(&raw, "room_id")?;
        input.mutation_key = canonical(&input.mutation_key, "mutation_key")?;
        if let Some(content) = &mut input.content {
            content.client_message_id = canonical(&content.client_message_id, "client_message_id")?;
            content.topic_id = content.topic_id.as_deref().map(|value| canonical(value, "topic_id")).transpose()?;
            content.reply_to_message_id = content.reply_to_message_id.as_deref()
                .map(|value| canonical(value, "reply_to_message_id")).transpose()?;
        }
        Ok(room)
    })() {
        Ok(room) => room,
        Err(response) => return response,
    };
    let (mut tx, caller) = match draft_request(&ctx, &headers, &room).await {
        Ok(values) => values,
        Err(response) => return response,
    };
    let scope = draft::Scope { user: caller.identity.user_id, room: &room, family: family(&caller) };
    let result = if ctx.attachments.is_some() {
        draft::write_with_attachments(&mut tx, scope, input).await
    } else {
        draft::write(&mut tx, scope, input).await
    };
    draft_result(tx, result).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    action: String,
    expected_attempt: i32,
}

async fn respond(State(ctx): State<Context>, Path((room, round)): Path<(String, String)>, req: Request) -> Response {
    let (headers, command): (_, Command) = match payload(&ctx, req, CONTROL_BODY_BYTES).await {
        Ok(parts) => parts,
        Err(response) => return response,
    };
    if command.expected_attempt < 0 {
        return invalid("expected_attempt", "Input should be greater than or equal to 0.");
    }
    let (room, round) = match (|| Ok((canonical(&room, "room_id")?, canonical(&round, "round_id")?)))() {
        Ok(ids) => ids,
        Err(response) => return response,
    };
    let (mut tx, caller) = match authorized_tx(&ctx, &headers).await {
        Ok(values) => values,
        Err(response) => return response,
    };
    if let Err(fault) = match chat::lock_owner(&mut tx, &actor(&caller), &room).await {
        Ok(result) => result,
        Err(_) => return internal(),
    } {
        return reject(&mut tx, &caller, fault).await;
    }
    if command.action != "respond" {
        return if matches!(command.action.as_str(), "pause" | "stop" | "resume" | "restart") {
            message(StatusCode::NOT_IMPLEMENTED, "This control requires the complete Chat worker.")
        } else {
            invalid("action", "Unknown conversation action.")
        };
    }
    match control::respond(&mut tx, &room, &round, caller.identity.user_id, caller.identity.role_id, command.expected_attempt).await {
        Ok(Control::Accepted(state)) => match tx.commit().await {
            Ok(()) => Json(state).into_response(),
            Err(_) => internal(),
        },
        Ok(Control::Missing) => message(StatusCode::NOT_FOUND, "Resource not found."),
        Ok(Control::Conflict(key)) => match caller.message(&mut tx, key).await {
            Ok(detail) => message(StatusCode::CONFLICT, detail),
            Err(_) => internal(),
        },
        Ok(Control::Unsupported) => (StatusCode::CONFLICT, Json(json!({"detail": {
            "code": "standalone_respond_unsupported",
            "message": "The standalone worker cannot safely respond to this round.",
        }}))).into_response(),
        Err(_) => internal(),
    }
}
