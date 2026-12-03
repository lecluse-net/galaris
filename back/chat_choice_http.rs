//! Compose Chat's real button endpoints with the owners of the proposed work.

#[path = "app/topic/approve_choice.rs"]
mod topic_acceptance;

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_chat::{
    standalone_choices::{self as choices, Fault, Preparation},
    standalone_room_read::{Caller, READ_PRIVILEGES},
};
use galaris_database::{PgConnection, PgPool, Settings};
use galaris_dream::topic_choice::{lock_message_proposal, proves_message_proposal};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_process::execution_human::{self, ApplyChoice, BinaryChoice, BinaryChoiceScope};
use galaris_storage::legacy_read::native_resource_id;
use serde::Deserialize;
use serde_json::json;

const SEND: &[&str] = &["CHAT_SEND"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    settings: Settings,
}

pub fn router(reader: PgPool, writer: PgPool, settings: Settings) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/chat/rooms/{room_id}/interactions/{interaction_id}",
                get(read).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/chat/rooms/{room_id}/interactions/{interaction_id}/answer",
                post(answer).fallback(reject_method),
            )
            .with_state(Context {
                api: ApplicationReads::new(reader),
                writer,
                settings,
            }),
    )
}

fn message(status: StatusCode, detail: impl Into<String>) -> Response {
    (status, Json(json!({"detail":detail.into()}))).into_response()
}

fn internal() -> Response {
    message(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

fn path_id(raw: &str, field: &str) -> Result<String, Response> {
    native_resource_id(raw).map_err(|_| (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({
        "detail":[{"loc":["path",field],"type":"uuid_parsing","msg":"Input should be a valid UUID","input":raw}],
    }))).into_response())
}

fn invalid_option() -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({
        "detail":[{"loc":["body","option_id"],"type":"value_error","msg":"A persisted option is required."}],
    }))).into_response()
}

async fn rejection(db: &mut PgConnection, actor: &AuthorizedRead, fault: Fault) -> Response {
    match fault {
        Fault::RoomDenied => match actor
            .message(db, "authorize_api.errors.assertion_denied")
            .await
        {
            Ok(detail) => message(StatusCode::FORBIDDEN, detail),
            Err(_) => internal(),
        },
        Fault::NotFound => message(StatusCode::NOT_FOUND, "Resource not found."),
        Fault::Disabled => message(StatusCode::SERVICE_UNAVAILABLE, "Chat is disabled."),
        Fault::Unavailable => message(StatusCode::CONFLICT, "The room agent is unavailable."),
        Fault::Unsupported => message(
            StatusCode::NOT_IMPLEMENTED,
            "This choice requires its original owner.",
        ),
        Fault::UnknownOption => message(StatusCode::CONFLICT, "Unknown interaction option."),
        Fault::Stale => message(StatusCode::CONFLICT, "This choice is no longer pending."),
        Fault::Conflict => message(
            StatusCode::CONFLICT,
            "This choice was already captured with another option.",
        ),
    }
}

async fn read(
    State(ctx): State<Context>,
    headers: HeaderMap,
    Path((room, id)): Path<(String, String)>,
) -> Response {
    let response = ctx
        .api
        .authorized_response(&headers, READ_PRIVILEGES, move |db, actor| {
            Box::pin(async move {
                let room = match path_id(&room, "room_id") {
                    Ok(value) => value,
                    Err(error) => return Ok(error),
                };
                let id = match path_id(&id, "interaction_id") {
                    Ok(value) => value,
                    Err(error) => return Ok(error),
                };
                let caller = Caller {
                    user: actor.identity.user_id,
                    codes: &actor.codes,
                };
                let choice = match choices::read(db, caller, &room, &id).await? {
                    Ok(choice) => choice,
                    Err(fault) => return Ok(rejection(db, &actor, fault).await),
                };
                let allowed = if let Some(binary) = &choice.binary {
                    execution_human::can_answer_binary_choice(
                        db,
                        BinaryChoiceScope {
                            run_id: &binary.run,
                            attempt_id: &binary.attempt,
                            room_id: &binary.room,
                            agent_id: binary.agent,
                            assigned_user_id: binary.user,
                            question_id: None,
                        },
                    )
                    .await?
                } else if let Some(topic) = &choice.topic {
                    proves_message_proposal(db, &topic.room, &topic.choice, topic.agent, topic.user)
                        .await?
                } else {
                    false
                };
                Ok(Json(choice.projection(allowed)).into_response())
            })
        })
        .await;
    no_store(response)
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

#[derive(Deserialize)]
struct Answer {
    option_id: String,
}

async fn answer(
    State(ctx): State<Context>,
    Path((room, id)): Path<(String, String)>,
    request: Request,
) -> Response {
    let outcome = apply(&ctx, room, id, request).await;
    no_store(outcome.unwrap_or_else(|response| response))
}

async fn apply(
    ctx: &Context,
    room: String,
    id: String,
    request: Request,
) -> Result<Response, Response> {
    ctx.api.authorize(request.headers(), SEND).await?;
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, 16_384)
        .await
        .map_err(|_| message(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"))?;
    let input: Answer = serde_json::from_slice(&body).map_err(|_| invalid_option())?;
    if input.option_id.is_empty() || input.option_id.chars().count() > 500 {
        return Err(invalid_option());
    }
    let room = path_id(&room, "room_id")?;
    let id = path_id(&id, "interaction_id")?;
    let mut tx = ctx.writer.begin().await.map_err(|_| internal())?;
    let mut actor = ctx
        .api
        .authorize_context_on(&mut tx, &parts.headers, SEND)
        .await?;
    let (user, role) = (actor.identity.user_id, actor.identity.role_id);
    if !lock_effective_privilege(&mut tx, user, role, SEND[0])
        .await
        .map_err(|_| internal())?
    {
        return Err(message(StatusCode::FORBIDDEN, "CHAT_SEND is required."));
    }
    if actor.codes.iter().any(|code| code == "AGENT_MANAGE_ALL")
        && !lock_effective_privilege(&mut tx, user, role, "AGENT_MANAGE_ALL")
            .await
            .map_err(|_| internal())?
    {
        actor.codes.retain(|code| code != "AGENT_MANAGE_ALL");
    }
    let caller = Caller {
        user,
        codes: &actor.codes,
    };
    let prepared = match choices::prepare(&mut tx, caller, &room, &id, &input.option_id)
        .await
        .map_err(|_| internal())?
    {
        Ok(prepared) => prepared,
        Err(fault) => return Err(rejection(&mut tx, &actor, fault).await),
    };
    let snapshot = match prepared {
        Preparation::Replay(snapshot) => snapshot,
        Preparation::AnswerTopic(answer) => {
            let topic = &answer.scope;
            if answer.needs_creation() {
                let Some(proposal) = lock_message_proposal(
                    &mut tx,
                    &topic.room,
                    &topic.choice,
                    topic.agent,
                    topic.user,
                )
                .await
                .map_err(|_| internal())?
                else {
                    return Err(rejection(&mut tx, &actor, Fault::Unsupported).await);
                };
                topic_acceptance::apply(&mut tx, &ctx.settings, &proposal)
                    .await
                    .map_err(|_| internal())?;
            } else if !proves_message_proposal(
                &mut tx,
                &topic.room,
                &topic.choice,
                topic.agent,
                topic.user,
            )
            .await
            .map_err(|_| internal())?
            {
                return Err(rejection(&mut tx, &actor, Fault::Unsupported).await);
            }
            answer
                .publish_after_owner_proven(&mut tx, &ctx.settings)
                .await
                .map_err(|_| internal())?
        }
        Preparation::Pending(answer) => {
            let binary = &answer.binary;
            match execution_human::accept_binary_choice(
                &mut tx,
                BinaryChoice {
                    run_id: &binary.run,
                    attempt_id: &binary.attempt,
                    room_id: &binary.room,
                    agent_id: binary.agent,
                    assigned_user_id: binary.user,
                    question_id: None,
                    decision: answer.decision,
                },
            )
            .await
            .map_err(|_| internal())?
            {
                ApplyChoice::Applied => answer
                    .publish_after_owner_applied(&mut tx, &ctx.settings)
                    .await
                    .map_err(|_| internal())?,
                ApplyChoice::Replay | ApplyChoice::Conflict => {
                    return Err(rejection(&mut tx, &actor, Fault::Conflict).await);
                }
                ApplyChoice::Forbidden => {
                    return Err(rejection(&mut tx, &actor, Fault::RoomDenied).await);
                }
                ApplyChoice::Stopped => return Err(rejection(&mut tx, &actor, Fault::Stale).await),
            }
        }
    };
    tx.commit().await.map_err(|_| internal())?;
    Ok(Json(snapshot).into_response())
}
