//! Folder discovery uses the selected human or Agent alone. Seeing a folder
//! never implies permission to open a Document filed underneath it.
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{live_acl, source};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/folder-collections", get(page))
        .route("/api/documents/folder-collections/{folder_id}", get(page))
}

#[derive(Deserialize)]
struct Filters {
    folder_id: Option<Uuid>,
    agent_id: Option<i32>,
    offset: Option<i64>,
    limit: Option<i32>,
    query: Option<String>,
    #[serde(default)]
    metadata_only: bool,
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid folder query")
}

async fn page(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    folder: Option<Path<Uuid>>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filters) = query.map_err(|_| invalid())?;
    let id = folder.map(|Path(id)| id).or(filters.folder_id);
    let offset = filters.offset.unwrap_or_default();
    let limit = filters.limit.unwrap_or(50);
    let search = filters.query.unwrap_or_default();
    if offset < 0 || !(1..=500).contains(&limit) || filters.agent_id.is_some_and(|id| id < 1)
        || search.chars().count() > 500 || search.contains('\0')
    {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx).await?;
    if !authorize::check_any_in(&mut *tx, &actor, &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"]).await? {
        return Err(super::classification::denied(&headers));
    }
    let (global, _) = source::scope(&mut tx, &actor, filters.agent_id, false).await?;
    let sql = include_str!("folder_collections.sql")
        .replace("/* catalogue rights */", &live_acl::catalogue_rights());
    let row: Option<(Value, Value, i64)> = sqlx::query_as(&sql)
        .bind(id).bind(actor.user.id).bind(filters.agent_id)
        .bind(false).bind(global).bind(false)
        .bind(filters.metadata_only).bind(search.trim()).bind(offset).bind(limit)
        .fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    let (folder, entries, total) = row.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Folder unavailable"))?;
    if filters.metadata_only {
        return Ok(Json(json!({"folder":folder,"entries":[],"total":0})));
    }
    let next = offset.saturating_add(entries.as_array().map_or(0, |rows| rows.len() as i64));
    Ok(Json(json!({
        "uri":folder["uri"],"folder":folder,"entries":entries,"total":total,
        "truncated":next<total,"next_cursor":(next<total).then(|| next.to_string())
    })))
}
