//! A variable name is the only resource selector accepted from the browser.
//! Authorize the parent run, then let its launcher resolve the frozen reference.
use axum::{
    Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::Response,
    routing::get,
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::{
    app::process::capabilities::files::{RESOURCE, THUMBNAIL, Describe},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

#[cfg(all(test, galaris_server))]
#[path = "tests/variable_content/mod.rs"]
mod tests;
#[cfg(all(test, galaris_server))]
pub(super) use tests::verify;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/processes/internal/runs/{id}/variables/resource",
            get(read::<false>),
        )
        .route(
            "/api/processes/internal/runs/{id}/variables/content",
            get(read::<true>),
        )
        .route(
            "/api/processes/internal/runs/{id}/variables/thumbnail",
            get(thumbnail),
        )
}

#[derive(Deserialize)]
struct Filters {
    name: String,
    agent_id: Option<i32>,
    preview: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid process resource")
}

fn reference<'a>(graph: &Value, name: &str, envelope: &'a Value) -> Result<&'a str, ApiError> {
    let kind = graph["variables"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|var| var["name"] == name)
        .and_then(|var| var["type"].as_str())
        .filter(|kind| matches!(*kind, "Document" | "File"))
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Resource variable not found"))?;
    if envelope.as_object().is_none_or(|fields| fields.len() != 2)
        || !envelope["type"].is_string()
        || envelope.get("value").is_none()
    {
        return Err(invalid());
    }
    if envelope["type"] != kind || envelope["value"].is_null() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Resource variable has no value",
        ));
    }
    let uri = envelope["value"].as_str().ok_or_else(invalid)?;
    let (scheme, key) = uri.split_once("://").ok_or_else(invalid)?;
    if key.is_empty()
        || key.ends_with('/')
        || uri.chars().any(char::is_control)
        || (kind == "Document" && (!matches!(scheme, "document" | "data") || key.contains('/')))
    {
        return Err(invalid());
    }
    Ok(uri)
}

async fn read<const CONTENT: bool>(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Path(run) = path.map_err(|_| invalid())?;
    let Query(filters) = query.map_err(|_| invalid())?;
    if filters.name.contains('\0') {
        return Err(invalid());
    }
    let preview = if CONTENT {
        Some(
            match filters
                .preview
                .as_deref()
                .unwrap_or("true")
                .to_ascii_lowercase()
                .as_str()
            {
                "true" | "1" | "on" | "t" | "yes" | "y" => true,
                "false" | "0" | "off" | "f" | "no" | "n" => false,
                _ => return Err(invalid()),
            },
        )
    } else {
        None
    };
    let (tx, agent, uri) = resolve(&state, &actor, &headers, run, &filters).await?;
    let mut response = RESOURCE.emit((tx, agent, uri.as_str(), preview, &headers)).await.map_err(|_| ApiError::internal())??;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

async fn resolve(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    run: Uuid,
    filters: &Filters,
) -> Result<(sqlx::Transaction<'static, sqlx::Postgres>, i32, String), ApiError> {
    // File Share may lock a stored file while opening its immutable bytes.
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let graph =
        super::variable_history::read_graph(&mut tx, actor, headers, run, filters.agent_id).await?;
    let (agent, value): (i32, Option<Value>) = sqlx::query_as(
        "SELECT launcher_agent_id,data->$2::text FROM public.process_runs
         WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(run)
    .bind(&filters.name)
    .fetch_one(&mut *tx)
    .await?;
    let envelope = value.unwrap_or_default();
    let uri = reference(&graph, &filters.name, &envelope)?;
    Ok((tx, agent, uri.to_owned()))
}

async fn thumbnail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Path(run) = path.map_err(|_| invalid())?;
    let Query(filters) = query.map_err(|_| invalid())?;
    if filters.name.contains('\0') {
        return Err(invalid());
    }
    let selected = std::sync::OnceLock::new();
    let source = async |preview: Option<bool>| {
        let (tx, agent, uri) = resolve(&state, &actor, &headers, run, &filters).await?;
        // A variable may be reassigned to a different resource between reads.
        // File contents and both descriptor versions must refer to the same URI.
        let expected = selected.get_or_init(|| (agent, uri.clone()));
        if expected.0 != agent || expected.1 != uri {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "Thumbnail unavailable",
            ));
        }
        RESOURCE.emit((tx, agent, uri.as_str(), preview, &HeaderMap::new())).await.map_err(|_| ApiError::internal())?
    };
    let describe = || async {
        let response = source(None).await?;
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .map_err(|_| invalid())?;
        serde_json::from_slice::<Value>(&bytes).map_err(|_| ApiError::internal())
    };
    let snapshot: Describe<'_> = Box::new(|| Box::pin(describe()));
    THUMBNAIL.emit((snapshot, Box::pin(source(Some(false))) as crate::core::events::Reply<'_, _>))
        .await.map_err(|_| ApiError::internal())?
}
