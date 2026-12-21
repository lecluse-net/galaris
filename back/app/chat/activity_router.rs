//! Chat activity for authorized personal and managed room views.

use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use uuid::Uuid;

mod control;

use super::history_router::read_room_snapshot;
use crate::{
    app::conversation::activity::{self, Detail, Page},
    core::{
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

pub(crate) fn routes() -> Router<AppState> {
    reads::<false>().route(
        "/api/chat/rooms/{room_id}/activity/{round_id}/control",
        post(control::apply),
    )
}

#[cfg(test)]
pub(super) fn read_routes() -> Router<AppState> {
    reads::<true>()
}

fn reads<const COEXIST: bool>() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/activity", get(read::<COEXIST>))
        .route(
            "/api/chat/rooms/{room_id}/activity/{round_id}",
            get(read_detail::<COEXIST>),
        )
}

#[derive(Deserialize)]
#[serde(default)]
struct ActivityQuery {
    page: i64,
    page_size: i64,
    agent_id: Option<i32>,
}

impl Default for ActivityQuery {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: 50,
            agent_id: None,
        }
    }
}

#[derive(Deserialize)]
struct DetailQuery {
    agent_id: Option<i32>,
}

async fn read<const COEXIST: bool>(
    State(state): State<AppState>,
    actor: Actor,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    query: Result<Query<ActivityQuery>, QueryRejection>,
) -> Result<Json<Page>, ApiError> {
    let Path(room) = path.map_err(|_| invalid(&headers))?;
    let Query(query) = query.map_err(|_| invalid(&headers))?;
    if query.page < 1 || !(1..=500).contains(&query.page_size) {
        return Err(invalid(&headers));
    }
    read_room_snapshot(
        &state,
        &actor,
        &headers,
        room,
        query.agent_id,
        |db, _, _, _| {
            Box::pin(async move {
                Ok(Json(
                    activity::list(db, room, query.page, query.page_size, COEXIST).await?,
                ))
            })
        },
    )
    .await
}

async fn read_detail<const COEXIST: bool>(
    State(state): State<AppState>,
    actor: Actor,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    headers: HeaderMap,
    query: Result<Query<DetailQuery>, QueryRejection>,
) -> Result<Json<Detail>, ApiError> {
    let Path((room, round)) = path.map_err(|_| invalid(&headers))?;
    let Query(query) = query.map_err(|_| invalid(&headers))?;
    read_room_snapshot(
        &state,
        &actor,
        &headers,
        room,
        query.agent_id,
        |db, _, _, _| {
            Box::pin(async move { Ok(activity::detail(db, room, round, COEXIST).await?) })
        },
    )
    .await?
    .map(Json)
    .ok_or_else(|| not_found(&headers))
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Chat activity filters.",
                "Filtres d’activité Chat invalides.",
                "聊天活动筛选条件无效。",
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
                "Resource not found.",
                "Ressource introuvable.",
                "找不到资源。",
            ],
        ),
    )
}

#[cfg(test)]
mod control_tests;
