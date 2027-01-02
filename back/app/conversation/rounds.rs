//! Management operations over canonical conversation rounds. All commands pin
//! the grant and the complete room ownership chain until the change commits.
use crate::core::authorize::ActorGrants as _;
use axum::{
    Json, Router,
    extract::{
        Path, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{inference::contracts::InferenceError, conversation::execution_port::work},
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

mod active;
mod delivery;
mod sources;
pub(crate) use sources::{
    apply_live_topic, interrupt_voice_rounds, lock_voice_rounds,
    memory_scope, message_rounds, move_topic_items, reassign_retired_topic, replace_contact_reference,
    round_requester, round_sources, subscribe_to_process, voice_rounds, work_rounds,
};

/// A delayed display request belongs to its original human and room. A
/// later input takes precedence even before it acquires a successor round.
pub(crate) async fn current_for_display(
    tx: &mut Transaction<'_, Postgres>,
    round: Uuid,
    room: Uuid,
    user: i32,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM public.conversation_rounds next
            WHERE next.room_id=r.room_id AND next.created_at>r.created_at)
            AND NOT EXISTS(SELECT FROM public.conversation_round_messages input
              JOIN public.messenger_messages m ON m.id=input.message_id
              JOIN public.messenger_messages n ON n.messenger_room_id=m.messenger_room_id
                AND n.direction='inbound' AND n.deleted_at IS NULL AND n.journal_position>m.journal_position
              WHERE input.round_id=r.id AND input.role='input'
                AND NOT EXISTS(SELECT FROM public.conversation_round_messages same WHERE same.round_id=r.id AND same.message_id=n.id))
         FROM public.conversation_rounds r WHERE r.id=$1 AND r.room_id=$2 AND r.requester_user_id=$3 FOR SHARE OF r",
    )
    .bind(round)
    .bind(room)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/conversations/rounds/{round_id}",
            get(read).delete(remove),
        )
        .route("/api/conversations/rounds/{round_id}/topic", put(assign))
        .route("/api/conversations/rounds/{round_id}/dataset", get(dataset))
        .route(
            "/api/conversations/rounds/{round_id}/delivery-resolution",
            post(delivery::resolve),
        )
        .route(
            "/api/conversations/agents/{agent_id}/active-work",
            get(active::list),
        )
}

type Tx = Transaction<'static, Postgres>;

pub(crate) static LOCK_TOPIC: crate::core::events::Request<
    for<'a> fn((&'a mut Tx, Uuid)) -> crate::core::events::Reply<'a, Result<bool, sqlx::Error>>,
> = crate::core::events::Request::new("conversation.lock_topic");
type RoundPath = Result<Path<Uuid>, PathRejection>;
const READ: &[&str] = &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL"];

/// Read access and the optional management extension must describe the
/// same active role. The extension cannot grant read access on its own.
pub(super) async fn read_scope(
    db: &mut PgConnection,
    actor: &Actor,
) -> Result<Option<bool>, sqlx::Error> {
    let grants = authorize::granted_codes_in(
        db, actor, &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL", "AGENT_MANAGE_ALL"],
    ).await?;
    Ok(READ.iter().any(|code| grants.contains(*code)).then(|| grants.contains("AGENT_MANAGE_ALL")))
}

fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Conversation round not found.",
                "Tour de conversation introuvable.",
                "未找到会话轮次。",
            ],
        ),
    )
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid conversation request.",
                "Requête de conversation invalide.",
                "会话请求无效。",
            ],
        ),
    )
}

async fn access(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    path: RoundPath,
    write: bool,
) -> Result<(Tx, Uuid, Option<i32>), ApiError> {
    let mut tx = if write {
        state.pool.begin().await?
    } else {
        state
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .await?
    };
    let global = if write {
        actor
            .lock_grants(&mut tx, headers, &["CONVERSATION_CONTROL"], &["AGENT_MANAGE_ALL"])
            .await?
            .contains("AGENT_MANAGE_ALL")
    } else {
        read_scope(&mut tx, actor).await?
            .ok_or_else(|| authorize::missing_privileges(headers, READ))?
    };
    let Path(id) = path.map_err(|_| invalid(headers))?;
    Ok((tx, id, (!global).then_some(actor.user.id)))
}

async fn target(
    tx: &mut Tx,
    id: Uuid,
    owner: Option<i32>,
    headers: &HeaderMap,
    lock: bool,
) -> Result<Option<Uuid>, ApiError> {
    let mut sql = String::from(
        "SELECT r.topic_id FROM public.conversation_rounds r
        JOIN public.messenger_rooms m ON m.id=r.room_id
        JOIN public.connections c ON c.id=m.connection_id JOIN public.agents a ON a.id=c.agent_id
        WHERE r.id=$1 AND r.voice_session_id IS NULL AND m.deleted_at IS NULL AND a.deleted_at IS NULL
          AND ($2::integer IS NULL OR a.user_id=$2)",
    );
    if lock {
        sql.push_str(" FOR SHARE OF a,c,m FOR UPDATE OF r");
    }
    sqlx::query_scalar::<_, Option<Uuid>>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(owner)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| missing(headers))
}

async fn detail(
    mut tx: Tx,
    id: Uuid,
    owner: Option<i32>,
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (agent, mut body): (i32, Value) = sqlx::query_as(include_str!("rounds/detail.sql"))
        .bind(id)
        .bind(owner)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing(headers))?;
    super::execution::projection::hydrate(&mut tx, id, &mut body["execution_result"]).await?;
    if let Some(error) = body["last_error"].as_str() {
        body["last_error"] = Value::String(super::execution::round_error(
            body["language"].as_str().unwrap_or_default(), &body["execution_result"], error,
        ));
    }
    super::activity::receipts::attach(&mut tx, id, &mut body["execution_result"]).await?;
    let calls = crate::app::inference::store::conversation_calls(&mut tx, id, agent).await?;
    let (timing, startup) = work::round_timings(&mut tx, id, agent, &calls).await?;
    body["execution_timing"] = timing;
    body["work_startup_timings"] = Value::Array(startup);
    if let Some(inputs) = body["rendered_input"].as_array_mut() {
        for input in inputs {
            attach_uris(input);
        }
    }
    tx.commit().await?;
    Ok(Json(body))
}

fn attach_uris(input: &mut Value) {
    use std::fmt::Write;
    let service = input["service_code"].as_str().unwrap_or("").trim();
    let room = input["room_external_id"].as_str().unwrap_or("").trim();
    if room.is_empty()
        || !service.starts_with(|c: char| c.is_ascii_lowercase())
        || !service
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"+.-".contains(&c))
        || matches!(
            service,
            "console" | "document" | "galaris" | "memory" | "messenger" | "resource" | "workspace"
        )
    {
        return;
    }
    let mut prefix = format!("{service}://");
    for byte in room.bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(&byte) {
            prefix.push(char::from(byte));
        } else {
            write!(prefix, "%{byte:02X}").expect("writing to a String is infallible");
        }
    }
    if let Some(files) = input["attachments"].as_array_mut() {
        for file in files {
            if let Some(id) = file["id"].as_str() {
                file["uri"] = Value::String(format!("{prefix}/{id}"));
            }
        }
    }
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: RoundPath,
) -> Result<Json<Value>, ApiError> {
    let (tx, id, owner) = access(&state, &actor, &headers, path, false).await?;
    detail(tx, id, owner, &headers).await
}

async fn dataset(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: RoundPath,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, id, owner) = access(&state, &actor, &headers, path, false).await?;
    target(&mut tx, id, owner, &headers, false).await?;
    let body = super::inspection::export_round(&mut tx, owner, None, id)
        .await
        .map_err(|err| match err {
            InferenceError::Forbidden => ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                localized(
                    &headers,
                    [
                        "Round export too large.",
                        "Export du tour trop volumineux.",
                        "会话导出过大。",
                    ],
                ),
            ),
            _ => ApiError::internal(),
        })?;
    tx.commit().await?;
    Ok(Json(body))
}

#[derive(Deserialize)]
struct TopicUpdate {
    topic_id: Option<Uuid>,
}

async fn assign(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: RoundPath,
    body: Result<Json<TopicUpdate>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, id, owner) = access(&state, &actor, &headers, path, true).await?;
    let Json(update) = body.map_err(|_| invalid(&headers))?;
    assign_topic(&mut tx, id, owner, &headers, update.topic_id).await?;
    detail(tx, id, owner, &headers).await
}

async fn assign_topic(
    tx: &mut Tx,
    id: Uuid,
    owner: Option<i32>,
    headers: &HeaderMap,
    topic_id: Option<Uuid>,
) -> Result<(), ApiError> {
    if let Some(topic) = topic_id {
        // Check the caller's scope before disclosing whether a topic exists.
        // Lock the topic before the round, as in bulk reclassification.
        target(tx, id, owner, headers, false).await?;
        #[cfg(test)]
        crate::bind_domain_adapters();
        if !LOCK_TOPIC.emit((&mut *tx, topic)).await.map_err(|_| ApiError::internal())?? {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                localized(headers, ["Topic not found.", "Sujet introuvable.", "未找到主题。"]),
            ));
        }
    }
    if target(tx, id, owner, headers, true).await? != topic_id {
        sqlx::query("UPDATE public.conversation_rounds SET topic_id=$2 WHERE id=$1")
            .bind(id)
            .bind(topic_id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: RoundPath,
) -> Result<StatusCode, ApiError> {
    let (mut tx, id, owner) = access(&state, &actor, &headers, path, true).await?;
    target(&mut tx, id, owner, &headers, true).await?;
    delete_round_in(&mut tx, id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Caller holds the round lock. Deleting its durable lease stops further
/// publication by workers, including workers in the coexisting Python service.
pub(crate) async fn delete_round_in(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    crate::app::inference::store::retire_conversation_calls(db, id).await?;
    sqlx::query("DELETE FROM public.conversation_rounds WHERE id=$1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}
