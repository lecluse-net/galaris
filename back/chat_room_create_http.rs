//! POST side of the standalone Chat room collection.

use axum::{body::to_bytes, extract::{Request, State}, http::StatusCode,
    response::{IntoResponse, Json, Response}, routing::{MethodRouter, post}};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_chat::{standalone_room_create::{self as creation, ContextChecks, Input, Rejection, Scope},
    standalone_room_read::Caller};
use galaris_database::{Error, PgPool, Settings};
use galaris_http::ApplicationReads;
use galaris_storage::legacy_read::native_resource_id;
use serde_json::json;

#[derive(Clone)]
struct Context { api: ApplicationReads, writer: PgPool, settings: Settings, checks: ContextChecks }

/// Compose into the existing collection MethodRouter before installing its
/// method fallback and security layer. GET stays owned by the read handler.
pub fn method(api: ApplicationReads, writer: PgPool, settings: Settings, checks: ContextChecks) -> MethodRouter {
    post(create_room).with_state(Context { api, writer, settings, checks })
}

fn response(status: StatusCode, detail: &'static str) -> Response {
    (status, Json(json!({"detail":detail}))).into_response()
}

fn invalid(field: &'static str, detail: &'static str) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{"loc":["body",field],"type":"value_error","msg":detail}]}))).into_response()
}

fn internal(context: &Context, error: Error) -> Response {
    eprintln!("Native Chat room creation failed: {}", context.settings.diagnostic(&error));
    response(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

fn rejected(fault: Rejection) -> Response {
    match fault {
        Rejection::Disabled => response(StatusCode::SERVICE_UNAVAILABLE, "Chat is disabled."),
        Rejection::Missing => response(StatusCode::NOT_FOUND, "Resource not found."),
        Rejection::MissingDocument => response(StatusCode::NOT_FOUND, "Document not found."),
        Rejection::MissingTopic => response(StatusCode::UNPROCESSABLE_ENTITY, "Topic not found."),
        Rejection::TopicDenied => response(StatusCode::FORBIDDEN, "Forbidden"),
        Rejection::DocumentDenied => response(StatusCode::FORBIDDEN, "Document access denied."),
        Rejection::AgentDocumentDenied => response(StatusCode::FORBIDDEN, "The conversation agent cannot read this document."),
    }
}

async fn create_room(State(context): State<Context>, req: Request) -> Response {
    if let Err(denial) = context.api.authorize(req.headers(), creation::MANAGE).await { return denial; }
    let (parts, body) = req.into_parts();
    let bytes = match to_bytes(body, 16 * 1024).await {
        Ok(body) => body,
        Err(_) => return response(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"),
    };
    let mut input: Input = match serde_json::from_slice(&bytes) {
        Ok(input) => input,
        Err(_) => return invalid("payload", "Invalid Chat room request body."),
    };
    if input.agent_id <= 0 { return invalid("agent_id", "Input should be greater than 0."); }
    if let Some(label) = input.label.as_mut() {
        let trimmed = label.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch));
        if trimmed.is_empty() || trimmed.chars().count() > 500 || trimmed.contains('\0') {
            return invalid("label", "Room labels must contain from 1 to 500 characters.");
        }
        *label = trimmed.to_owned();
    }
    for (field, id) in [("document_id", &mut input.document_id), ("topic_id", &mut input.topic_id)] {
        if let Some(id) = id {
            *id = match native_resource_id(id) {
                Ok(id) => id,
                Err(_) => return invalid(field, "Input should be a valid UUID."),
            };
        }
    }
    let mut tx = match context.writer.begin().await { Ok(tx) => tx, Err(error) => return internal(&context, error) };
    if input.document_id.is_some()
        && let Err(error) = (context.checks.lock_document)(&mut tx).await
    {
        return internal(&context, error);
    }
    let mut caller = match context.api.authorize_context_on(&mut tx, &parts.headers, creation::MANAGE).await {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    let (user, role) = (caller.identity.user_id, caller.identity.role_id);
    let result = async {
        if !lock_effective_privilege(&mut tx, user, role, creation::MANAGE[0]).await? {
            return Ok(Err(response(StatusCode::FORBIDDEN, "Forbidden")));
        }
        let manages_all = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL")
            && lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL").await?;
        if !manages_all { caller.codes.retain(|code| code != "AGENT_MANAGE_ALL"); }
        let mut may_access_document = false;
        if input.document_id.is_some() {
            for privilege in creation::DOCUMENT_PRIVILEGES {
                if caller.codes.iter().any(|code| code.as_str() == *privilege)
                    && lock_effective_privilege(&mut tx, user, role, privilege).await?
                {
                    may_access_document = true;
                    break;
                }
            }
        }
        let may_edit_topic = input.topic_id.is_some() && caller.codes.iter().any(|code| code == creation::TOPIC_EDIT)
            && lock_effective_privilege(&mut tx, user, role, creation::TOPIC_EDIT).await?;
        let scope = Scope { caller:Caller {user, codes:&caller.codes}, manages_all, may_edit_topic, may_access_document };
        Ok::<_, Error>(creation::create(&mut tx, scope, &input, context.checks).await?.map_err(rejected))
    }.await;
    let room = match result {
        Ok(Ok(room)) => room,
        Ok(Err(error)) => return error,
        Err(error) => return internal(&context, error),
    };
    match tx.commit().await {
        Ok(()) => (StatusCode::CREATED, Json(room)).into_response(),
        Err(error) => internal(&context, error),
    }
}
