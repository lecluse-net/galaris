//! Administration of the canonical Voice and Messenger journal.

use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use chrono::{Datelike, NaiveDate};
use serde::Deserialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::llm::store::StoreError,
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

use super::{deletion as removal, hangup, history_notice::ACCESS as HISTORY};

mod export;
pub(crate) use export::inspect_turn;
mod read;
mod topic_assignment;

#[cfg(test)]
mod tests;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/voice/conversations", get(conversations))
        .route(
            "/api/voice/conversations/{conversation_id}",
            get(conversation),
        )
        .route(
            "/api/voice/conversations/turns/{turn_id}",
            get(turn).delete(delete_turn),
        )
        .route(
            "/api/voice/conversations/turns/{turn_id}/force-hangup",
            post(force_hangup),
        )
        .route(
            "/api/voice/conversations/turns/{turn_id}/dataset",
            get(dataset),
        )
        .route(
            "/api/voice/conversations/turns/{turn_id}/topic",
            put(update_topic),
        )
        .route(
            "/api/voice/conversations/turns/{turn_id}/deletion",
            get(deletion),
        )
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Status {
    Active,
    Completed,
    Cancelled,
    Error,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Completed => "COMPLETED",
            Self::Cancelled => "CANCELLED",
            Self::Error => "ERROR",
        }
    }
}

#[derive(Deserialize)]
struct HistoryQuery {
    page: Option<i64>,
    page_size: Option<i64>,
    agent_id: Option<i32>,
    status: Option<Status>,
    active: Option<String>,
    transport_kind: Option<String>,
    topic_id: Option<Uuid>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    search: Option<String>,
}

fn valid_text(value: Option<&str>, max: usize) -> bool {
    value.is_none_or(|value| !value.contains('\0') && value.chars().take(max + 1).count() <= max)
}

fn parse_bool(value: Option<&str>) -> Result<Option<bool>, ()> {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None => Ok(None),
        Some("true" | "1" | "yes" | "y" | "on" | "t") => Ok(Some(true)),
        Some("false" | "0" | "no" | "n" | "off" | "f") => Ok(Some(false)),
        _ => Err(()),
    }
}

async fn conversations(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<read::Page>, ApiError> {
    let (mut tx, owner) = scope(&state.pool, &actor, &headers).await?;
    let Query(query) = query.map_err(|_| invalid(&headers))?;
    let page = query.page.unwrap_or(1);
    let page_size = query.page_size.unwrap_or(50);
    if page <= 0
        || !(1..=500).contains(&page_size)
        || query.agent_id.is_some_and(|id| id <= 0)
        || !valid_text(query.transport_kind.as_deref(), 100)
        || !valid_text(query.search.as_deref(), 200)
        || [query.date_from, query.date_to]
            .into_iter()
            .flatten()
            .any(|d| !(1..=9999).contains(&d.year()))
    {
        return Err(invalid(&headers));
    }
    let active = parse_bool(query.active.as_deref()).map_err(|_| invalid(&headers))?;
    let date_from = query
        .date_from
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|d| d.and_utc());
    let date_until = query
        .date_to
        .and_then(|d| d.succ_opt())
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|d| d.and_utc());
    let matches = read::Filters {
        owner,
        agent_id: query.agent_id,
        status: query.status.map(Status::as_str),
        active,
        transport: query.transport_kind.filter(|value| !value.is_empty()),
        topic_id: query.topic_id,
        date_from,
        date_until,
        search: query
            .search
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()),
    };
    let data = read::list(&mut tx, matches, page, page_size).await?;
    tx.commit().await?;
    Ok(Json(data))
}

async fn conversation(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<read::Conversation>, ApiError> {
    let (mut tx, owner) = scope(&state.pool, &actor, &headers).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    let item = read::conversation(&mut tx, owner, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    tx.commit().await?;
    Ok(Json(item))
}

async fn turn(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<read::TurnDetail>, ApiError> {
    let (mut tx, owner) = scope(&state.pool, &actor, &headers).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    let item = read::turn(&mut tx, owner, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    tx.commit().await?;
    Ok(Json(item))
}

async fn deletion(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<read::Deletion>, ApiError> {
    let (mut tx, owner) = scope(&state.pool, &actor, &headers).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    let item = read::deletion(&mut tx, owner, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    tx.commit().await?;
    Ok(Json(item))
}

async fn delete_turn(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Response, ApiError> {
    let (mut tx, global) = control_scope(&state.pool, &actor, &headers).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    match removal::request(&mut tx, actor.user.id, global, id).await? {
        removal::Request::Hidden => return Err(not_found(&headers)),
        removal::Request::Absent => return Ok(StatusCode::NO_CONTENT.into_response()),
        removal::Request::Pending => tx.commit().await?,
    }

    // Audio finalizers may need the session lock. Only probe once it is released.
    removal::process(&state.pool, id).await?;
    let (mut tx, owner) = scope(&state.pool, &actor, &headers).await?;
    let request = read::deletion(&mut tx, owner, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    tx.commit().await?;
    if request.status == "COMPLETED" {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "detail": localized(&headers, [
                "Deletion registered. Audio teardown is pending and will be retried automatically.",
                "Suppression enregistrée. Fermeture audio en cours. La demande sera reprise automatiquement et son état est consultable.",
                "删除请求已登记。音频关闭后将自动重试。",
            ]),
            "deletion": request,
        })),
    ).into_response())
}

async fn dataset(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Response, ApiError> {
    let (mut tx, owner) = scope(&state.pool, &actor, &headers).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    let turn = read::turn(&mut tx, owner, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    let export = export::prepare(&mut tx, turn)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    Ok(export.response(tx, id)?)
}

#[derive(Deserialize)]
struct TopicUpdate {
    topic_id: Option<Uuid>,
}

async fn update_topic(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    update: Result<Json<TopicUpdate>, JsonRejection>,
) -> Result<Json<read::TurnDetail>, ApiError> {
    let (mut tx, global) = control_scope(&state.pool, &actor, &headers).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    let Json(update) = update.map_err(|_| invalid(&headers))?;
    let owner = (!global).then_some(actor.user.id);
    match topic_assignment::change(&mut tx, owner, id, update.topic_id).await? {
        topic_assignment::Change::MissingTurn => return Err(not_found(&headers)),
        topic_assignment::Change::MissingTopic => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                localized(
                    &headers,
                    ["Topic not found.", "Sujet introuvable.", "未找到主题。"],
                ),
            ));
        }
        topic_assignment::Change::Saved => {}
    }
    let item = read::turn(&mut tx, owner, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    tx.commit().await?;
    Ok(Json(item))
}

async fn force_hangup(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<hangup::StopResult>, ApiError> {
    let (mut tx, global) = control_scope(&state.pool, &actor, &headers).await?;
    let Path(id) = path.map_err(|_| invalid(&headers))?;
    let closed = hangup::fence(&mut tx, actor.user.id, global, id)
        .await
        .map_err(|error| match error {
            StoreError::Database(error) => error.into(),
            StoreError::Conflict(_) => ApiError::new(
                StatusCode::CONFLICT,
                localized(
                    &headers,
                    [
                        "The audio conversation could not be revoked safely.",
                        "La session vocale n’a pas pu être révoquée.",
                        "无法安全地终止此语音会话。",
                    ],
                ),
            ),
            error => {
                tracing::warn!(%error, "Voice call cancellation failed");
                ApiError::internal()
            }
        })?
        .ok_or_else(|| not_found(&headers))?;
    tx.commit().await?;
    Ok(Json(closed.completion(&state.pool).await?))
}

async fn control_scope(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'static, Postgres>, bool), ApiError> {
    let mut tx = pool.begin().await?;
    if actor.web_session {
        actor.lock_web_session(&mut tx, headers).await?;
    }
    if !authorize::lock_any(
        &mut tx,
        actor.user.id,
        actor.role_id,
        &["VOICE_HISTORY_CONTROL"],
    )
    .await?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Voice history control is required",
                    "Le contrôle de l’historique vocal est requis",
                    "需要语音历史记录控制权限",
                ],
            ),
        ));
    }
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, global))
}

async fn scope(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'static, Postgres>, Option<i32>), ApiError> {
    // Permission, agent ownership and history must be read from one snapshot.
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, actor, HISTORY).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Voice history access is required",
                    "L’accès à l’historique vocal est requis",
                    "需要语音历史记录访问权限",
                ],
            ),
        ));
    }
    let global = authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, (!global).then_some(actor.user.id)))
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid voice history request",
                "Requête d’historique vocal invalide",
                "语音历史记录请求无效",
            ],
        ),
    )
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Voice conversation not found",
                "Conversation vocale introuvable",
                "未找到语音对话",
            ],
        ),
    )
}
