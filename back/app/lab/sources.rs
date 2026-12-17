//! Candidate selection reads the journal and completed work in the live manager scope.
//! LLM-backed mechanisms require separate input and output validation.
pub(super) mod calls;

use super::{
    privileges::read_privileges,
    work::{Filters, candidate_filters, read_scope},
};
use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Extension, Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

const TOPIC: &str = "topic_classification";

pub(super) fn routes() -> Router<AppState> {
    let mut router = Router::new()
        .route(
            "/api/evaluation/topic-classification/message-preview",
            get(preview),
        )
        .route(
            "/api/evaluation/topic-classification/message-agents",
            get(agents),
        )
        .route(
            "/api/evaluation/topic-classification/message-people",
            get(people),
        );
    for mechanism in [
        TOPIC,
        "memory_extraction",
        "work_analysis",
        "planner",
        "outcome_reflection",
        "goal_tracking",
        "work_executor",
        "conversation_executor",
        "voice_executor",
    ] {
        router = router.route(
            &format!("/api/evaluation/{mechanism}/candidates"),
            get(candidates).layer(Extension(mechanism)),
        );
    }
    router
}

#[derive(Serialize, FromRow)]
struct Candidate {
    source_id: Uuid,
    source_kind: String,
    call_id: Option<Uuid>,
    work_id: Option<Uuid>,
    label: String,
    model: String,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
    input_preview: String,
}

async fn candidates(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(mechanism): Extension<&'static str>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Vec<Candidate>>, ApiError> {
    let (limit, pattern) = candidate_filters(query)?;
    let codes = read_privileges(mechanism).expect("known mechanism");
    let (mut tx, owner) = read_scope(&state, &actor, &headers, &codes).await?;
    let rows = match mechanism {
        TOPIC | "memory_extraction" => {
            let sql = if mechanism == TOPIC {
                include_str!("topic_candidates.sql")
            } else {
                include_str!("memory_candidates.sql")
            };
            let mut rows = sqlx::query_as::<_, Candidate>(sql)
                .bind(owner)
                .bind(pattern)
                .bind(limit)
                .fetch_all(&mut *tx)
                .await?;
            for row in &mut rows {
                row.input_preview = input_preview(&row.input_preview);
            }
            rows
        }
        // Work analysis does not import historical sources.
        "work_analysis" => Vec::new(),
        _ => calls::read(&mut tx, mechanism, owner, &pattern, limit).await?,
    };
    tx.commit().await?;
    Ok(Json(rows))
}

fn input_preview(prompt: &str) -> String {
    prompt
        .split_whitespace()
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
        .take(300)
        .collect()
}

#[derive(FromRow, Serialize)]
struct Agent {
    id: i32,
    label: String,
    message_count: i64,
}

async fn agents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Agent>>, ApiError> {
    let codes = read_privileges(TOPIC).expect("known mechanism");
    let (mut tx, owner) = read_scope(&state, &actor, &headers, &codes).await?;
    let rows = sqlx::query_as(
        "SELECT a.id, coalesce(nullif(trim(concat(a.first_name,' ',a.last_name)),''),'IA '||a.id) AS label,
                count(*) AS message_count
           FROM agents a JOIN connections c ON c.agent_id=a.id
           JOIN messenger_messages m ON m.connection_id=c.id
          WHERE a.deleted_at IS NULL AND ($1::int IS NULL OR a.user_id=$1)
            AND m.deleted_at IS NULL AND trim(m.text)<>''
          GROUP BY a.id ORDER BY a.first_name,a.last_name,a.id",
    )
    .bind(owner)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct AgentQuery {
    agent_id: i32,
}

#[derive(FromRow, Serialize)]
struct Person {
    connection_id: i32,
    user_id: String,
    label: String,
    platform: String,
    message_count: i64,
}

async fn people(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<AgentQuery>, QueryRejection>,
) -> Result<Json<Vec<Person>>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent identifier");
    let Query(AgentQuery { agent_id }) = query.map_err(|_| invalid())?;
    if agent_id < 1 {
        return Err(invalid());
    }
    let mut tx = topic_scope(&state, &actor, &headers, agent_id).await?;
    let rows = sqlx::query_as(
        "SELECT m.connection_id,m.user_id,m.user_id AS label,m.platform,count(*) AS message_count
           FROM messenger_messages m JOIN connections c ON c.id=m.connection_id
          WHERE c.agent_id=$1 AND m.direction='inbound' AND m.user_id IS NOT NULL
            AND m.deleted_at IS NULL AND trim(m.text)<>''
          GROUP BY m.connection_id,m.user_id,m.platform
          ORDER BY m.platform,m.user_id LIMIT 500",
    )
    .bind(agent_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

async fn topic_scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent_id: i32,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, ApiError> {
    let codes = read_privileges(TOPIC).expect("known mechanism");
    let (mut tx, owner) = read_scope(state, actor, headers, &codes).await?;
    if let Some(owner) = owner {
        let visible: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL)",
        )
        .bind(agent_id)
        .bind(owner)
        .fetch_one(&mut *tx)
        .await?;
        if !visible {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "Agent not found"));
        }
    }
    Ok(tx)
}

#[derive(Deserialize, Serialize)]
pub(super) struct MessageRange {
    pub agent_id: i32,
    pub connection_id: i32,
    pub user_id: String,
    pub date_from: DateTime<chrono::FixedOffset>,
    pub date_to: DateTime<chrono::FixedOffset>,
}

impl MessageRange {
    pub(super) fn validate(&self) -> Result<(), ApiError> {
        if self.agent_id < 1
            || self.connection_id < 1
            || self.date_to < self.date_from
            || !(1..=512).contains(&self.user_id.chars().count())
            || self.user_id.contains('\0')
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid message range",
            ));
        }
        Ok(())
    }
}

#[derive(FromRow)]
struct Message {
    id: Uuid,
    messenger_user_id: Option<Uuid>,
    messenger_room_id: Option<Uuid>,
    outbound: bool,
    text: String,
    created_at: DateTime<Utc>,
    detected_topic: Option<String>,
    total: i64,
}

async fn preview(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<MessageRange>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid message range");
    let Query(range) = query.map_err(|_| invalid())?;
    range.validate()?;
    let mut tx = topic_scope(&state, &actor, &headers, range.agent_id).await?;
    let data = topic_messages(&mut tx, &range, &headers).await?;
    tx.commit().await?;
    Ok(Json(data))
}

pub(super) async fn topic_messages(
    tx: &mut sqlx::PgConnection,
    range: &MessageRange,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let linked: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM connections WHERE id=$1 AND agent_id=$2)")
            .bind(range.connection_id)
            .bind(range.agent_id)
            .fetch_one(&mut *tx)
            .await?;
    if !linked {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                [
                    "This evaluation case does not exist",
                    "Ce cas d’évaluation n’existe pas",
                    "此评估用例不存在",
                ],
            ),
        ));
    }
    let rows = sqlx::query_as::<_, Message>(include_str!("topic_preview.sql"))
        .bind(range.connection_id)
        .bind(&range.user_id)
        .bind(range.date_from)
        .bind(range.date_to)
        .bind(range.agent_id)
        .fetch_all(&mut *tx)
        .await?;
    let total = rows.first().map_or(0, |row| row.total);
    let mut messages = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        let role = if row.outbound { "assistant" } else { "human" };
        // Whitelist canonical fields and replace remote identities before disclosure.
        let mut message = super::datasets::preview::empty_message();
        message["messenger_message_id"] = json!(row.id);
        message["external_message_id"] = json!(format!("message-{}", index + 1));
        message["platform"] = json!("lab");
        message["sender_id"] = json!(row.messenger_user_id);
        message["sender_external_id"] = json!(role);
        message["sender_agent_id"] = json!(row.outbound.then_some(range.agent_id));
        message["sender_is_ai"] = json!(row.outbound);
        message["room_id"] = json!(row.messenger_room_id);
        message["room_external_id"] = json!("exchange");
        message["text"] = Value::String(row.text);
        message["timestamp"] = json!(row.created_at.timestamp());
        messages.push(json!({
            "journal_message_id":row.id, "message":message, "role":role,
            "occurred_at":row.created_at, "detected_topic":row.detected_topic
        }));
    }
    Ok(json!({
        "agent_id":range.agent_id, "connection_id":range.connection_id, "user_id":range.user_id,
        "date_from":range.date_from, "date_to":range.date_to, "total_count":total,
        "truncated":total > messages.len() as i64, "messages":messages
    }))
}
