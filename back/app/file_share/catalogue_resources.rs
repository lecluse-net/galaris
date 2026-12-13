use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

#[cfg(target_os = "linux")]
mod preview;
#[cfg(target_os = "linux")]
pub(super) use preview::indexed_descriptor;
#[cfg(target_os = "linux")]
pub(crate) use preview::cache as thumbnail_cache;
#[cfg(target_os = "linux")]
pub(crate) use preview::{
    catalogue_thumbnail, graph_descriptor_matches, publish_thumbnail, render_thumbnail,
};
pub(super) fn routes() -> Router<AppState> {
    let routes = Router::new().route("/api/file-share/items/{item_id}/resources", get(list));
    #[cfg(target_os = "linux")]
    let routes = routes.merge(preview::routes());
    routes
}

#[derive(Deserialize)]
struct Filters {
    agent_id: i32,
    limit: Option<i64>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Resource {
    id: Uuid,
    uri: String,
    name: String,
    media_type: String,
    size_bytes: i64,
    #[serde(skip)]
    collection: bool,
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(item): Path<String>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Vec<Resource>>, ApiError> {
    let item = Uuid::parse_str(&item).map_err(|_| {
        ApiError::path_validation("item_id", "uuid_parsing", "Input should be a valid UUID")
    })?;
    let Query(filters) = query
        .ok()
        .filter(|q| (1..=500).contains(&q.limit.unwrap_or(500)))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                localized(
                    &headers,
                    [
                        "Invalid resource filters",
                        "Filtres de ressources invalides",
                        "资源筛选条件无效",
                    ],
                ),
            )
        })?;
    let mut db = super::access::for_agent(
        &state,
        &actor,
        &headers,
        filters.agent_id,
        &["MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN"],
    )
    .await?;
    let mail = authorize::lock_any(
        &mut db,
        actor.user.id,
        actor.role_id,
        &["MAIL_ACCESS", "MAIL_EDIT"],
    )
    .await?;
    let mut resources = sqlx::query_as::<_, Resource>(concat!(
        include_str!("live_bindings.sql"),
        include_str!("catalogue_resources.sql")
    ))
    .bind(filters.agent_id)
    .bind(item)
    .bind(filters.limit.unwrap_or(500))
    .bind(mail)
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    // The limit is a scan budget, including directory entries.
    resources.retain(|entry| !entry.collection);
    Ok(Json(resources))
}

#[cfg(test)]
mod tests;
