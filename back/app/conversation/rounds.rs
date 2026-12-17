//! Management operations over canonical conversation rounds. All commands pin
//! the grant and the complete room ownership chain until the change commits.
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
    app::{harness::contracts::InferenceError, topic, work},
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

mod active;
mod delivery;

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
type RoundPath = Result<Path<Uuid>, PathRejection>;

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
            .lock_grant(&mut tx, headers, &["CONVERSATION_CONTROL"])
            .await?;
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?
    } else {
        let grants = &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL"];
        if !authorize::check_any_in(&mut *tx, actor, grants).await? {
            return Err(authorize::missing_privileges(headers, grants));
        }
        authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?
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
) -> Result<(), ApiError> {
    let mut sql = String::from(
        "SELECT r.id FROM public.conversation_rounds r
        JOIN public.messenger_rooms m ON m.id=r.room_id
        JOIN public.connections c ON c.id=m.connection_id JOIN public.agents a ON a.id=c.agent_id
        WHERE r.id=$1 AND r.voice_session_id IS NULL AND m.deleted_at IS NULL AND a.deleted_at IS NULL
          AND ($2::integer IS NULL OR a.user_id=$2)",
    );
    if lock {
        sql.push_str(" FOR SHARE OF a,c,m FOR UPDATE OF r");
    }
    sqlx::query_scalar::<_, Uuid>(&sql)
        .bind(id)
        .bind(owner)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| missing(headers))?;
    Ok(())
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
    let calls:Vec<Uuid>=sqlx::query_scalar("SELECT id FROM public.llm_calls WHERE conversation_round_id=$1 AND agent_id=$2 AND work_id IS NULL")
        .bind(id).bind(agent).fetch_all(&mut *tx).await?;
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
    if let Some(topic) = update.topic_id {
        target(&mut tx, id, owner, &headers, false).await?;
        if !topic::lock_existing(&mut tx, topic).await? {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    &headers,
                    ["Topic not found.", "Sujet introuvable.", "未找到主题。"],
                ),
            ));
        }
    }
    target(&mut tx, id, owner, &headers, true).await?;
    if sqlx::query("UPDATE public.conversation_rounds SET topic_id=$2 WHERE id=$1 AND voice_session_id IS NULL")
        .bind(id).bind(update.topic_id).execute(&mut *tx).await?.rows_affected()==0 {
        return Err(missing(&headers));
    }
    detail(tx, id, owner, &headers).await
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
    sqlx::query("UPDATE public.llm_calls SET status='cancelled', completed_at=statement_timestamp(),
        duration=greatest(0,extract(epoch FROM statement_timestamp()-started_at)),
        error=coalesce(nullif(error,''),'LLM trace stopped because its conversation round was deleted.')
        WHERE conversation_round_id=$1 AND status='running'").bind(id).execute(&mut *db).await?;
    sqlx::query(
        "UPDATE public.llm_calls SET conversation_round_id=NULL WHERE conversation_round_id=$1",
    )
    .bind(id)
    .execute(&mut *db)
    .await?;
    sqlx::query("DELETE FROM public.conversation_rounds WHERE id=$1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}
