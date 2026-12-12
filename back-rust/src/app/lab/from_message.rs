//! Import the exact two-party exchange shown in the Lab preview as a draft.
//! No model call or inferred answer is part of this operation.

use super::{
    datasets::{self, cases::Case},
    mcp::topic_range,
    sources::{self, MessageRange},
};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/evaluation/topic-classification/datasets/{id}/cases/from-message-range",
        post(import),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    agent_id: i32,
    connection_id: i32,
    user_id: String,
    date_from: DateTime<FixedOffset>,
    date_to: DateTime<FixedOffset>,
    name: Option<String>,
    confirmation_token: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid message range")
}

async fn import(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(dataset): Path<Uuid>,
    body: Result<Json<Import>, JsonRejection>,
) -> Result<(StatusCode, Json<Case>), ApiError> {
    let Json(input) = body.map_err(|_| invalid())?;
    if input
        .name
        .as_ref()
        .is_some_and(|s| s.chars().count() > 400 || s.contains('\0'))
        || input
            .confirmation_token
            .as_ref()
            .is_some_and(|s| s.chars().count() != 64 || s.contains('\0'))
    {
        return Err(invalid());
    }
    let range = MessageRange {
        agent_id: input.agent_id,
        connection_id: input.connection_id,
        user_id: input.user_id,
        date_from: input.date_from,
        date_to: input.date_to,
    };
    range.validate()?;
    let mut tx = datasets::access(&state, &actor, &headers, "topic_classification", true).await?;
    let parameters: Value = sqlx::query_scalar(
        "SELECT parameters FROM lab_evaluation_datasets WHERE id=$1
           AND mechanism='topic_classification' AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(dataset)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| datasets::missing_dataset(&headers))?;
    // TopicParameters has no fields and the journal contains no model prompt,
    // so there are no parameter differences to confirm for this source.
    if parameters != json!({}) {
        return Err(invalid());
    }
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let label: String = sqlx::query_scalar(
        "SELECT trim(concat_ws(' ', first_name, last_name)) FROM agents
         WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(range.agent_id)
    .bind(actor.user.id)
    .bind(global)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Agent not found"))?;
    sqlx::query("SELECT id FROM connections WHERE id=$1 AND agent_id=$2 FOR SHARE")
        .bind(range.connection_id)
        .bind(range.agent_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| datasets::cases::missing(&headers))?;
    let preview = sources::topic_messages(&mut tx, &range, &headers).await?;
    let messages = preview["messages"]
        .as_array()
        .ok_or_else(ApiError::internal)?;
    if messages.is_empty() || preview["truncated"] == true {
        let detail = if messages.is_empty() {
            [
                "No message matches this AI, person and time range",
                "Aucun message ne correspond à cette IA, cette personne et cette période",
                "未找到与此智能体、人员和时间范围匹配的消息",
            ]
        } else {
            [
                "This selection exceeds 500 messages; reduce the range before importing",
                "Cette sélection dépasse 500 messages ; réduisez la période avant l’import",
                "选择超过 500 条消息，请缩小时间范围后再导入",
            ]
        };
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(&headers, detail),
        ));
    }
    if messages.iter().any(|entry| {
        entry["message"]["text"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
    }) {
        return Err(invalid());
    }
    let name = match input.name.filter(|s| !s.is_empty()) {
        Some(name) => name.trim().to_owned(),
        None => format!(
            "{} · {} · {} → {}",
            label,
            range.user_id,
            range.date_from.date_naive(),
            range.date_to.date_naive()
        )
        .chars()
        .take(400)
        .collect(),
    };
    let mut filter = json!(range);
    filter["confirmation_token"] = json!(input.confirmation_token);
    let (data, expected, capture) =
        topic_range::case_data(&preview, filter).map_err(|_| invalid())?;
    let case = sqlx::query_as::<_, Case>(
        "INSERT INTO lab_evaluation_cases(id,dataset_id,name,enabled,readiness,input_data,
             expected_output,reference,source_capture,created_by,updated_by)
         VALUES(gen_random_uuid(),$1,$2,true,'draft',$3,$4,
             '{\"source_kind\":\"messenger_message_range\"}',$5,$6,$6) RETURNING *",
    )
    .bind(dataset)
    .bind(name)
    .bind(data)
    .bind(expected)
    .bind(capture)
    .bind(actor.user.id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(case)))
}
