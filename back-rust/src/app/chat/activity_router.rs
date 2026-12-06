//! The existing Chat activity reads for personal rooms.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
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
    Router::new()
        .route("/api/chat/rooms/{room_id}/activity", get(read))
        .route(
            "/api/chat/rooms/{room_id}/activity/{round_id}",
            get(read_detail),
        )
        .route(
            "/api/chat/rooms/{room_id}/activity/{round_id}/control",
            post(control::apply),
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

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<ActivityQuery>,
) -> Result<Json<Page>, ApiError> {
    if query.page < 1 || !(1..=500).contains(&query.page_size) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Invalid Chat activity pagination.",
                    "Pagination d’activité Chat invalide.",
                    "聊天活动分页无效。",
                ],
            ),
        ));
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
                    activity::list(db, room, query.page, query.page_size).await?,
                ))
            })
        },
    )
    .await
}

async fn read_detail(
    State(state): State<AppState>,
    actor: Actor,
    Path((room, round)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Query(query): Query<DetailQuery>,
) -> Result<Json<Detail>, ApiError> {
    read_room_snapshot(
        &state,
        &actor,
        &headers,
        room,
        query.agent_id,
        |db, _, _, _| Box::pin(async move { Ok(activity::detail(db, room, round).await?) }),
    )
    .await?
    .map(Json)
    .ok_or_else(|| not_found(&headers))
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
