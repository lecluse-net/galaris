//! Graph pages read the persisted memory projection in one database snapshot.
mod geometry;
#[cfg(test)]
pub(super) mod tests;

use super::{
    graph_resources, graph_state::contracts::Context, access::authorize_agent,
    privileges::READ, projection::strip,
};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
    routing::post,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::{collections::HashMap, sync::LazyLock};
use uuid::Uuid;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/graph/roots", post(roots))
}

#[derive(Deserialize, Serialize)]
pub(super) struct Cursor {
    pub activity_at: DateTime<Utc>,
    pub id: Uuid,
    pub role_rank: Option<i32>,
}

fn default_limit() -> i32 {
    60
}
fn edge_limit() -> i32 {
    300
}
fn order() -> String {
    "activity".into()
}

#[derive(Deserialize, Serialize)]
struct Roots {
    agent_id: i32,
    #[serde(default)]
    query: String,
    topic_item_id: Option<Uuid>,
    contact_item_id: Option<Uuid>,
    #[serde(default = "default_limit")]
    limit: i32,
    #[serde(default = "edge_limit")]
    edge_limit: i32,
    #[serde(default = "order")]
    order_by: String,
    #[serde(default)]
    defer_resource_children: bool,
    #[serde(default)]
    defer_resource_files: bool,
    #[serde(default)]
    include_saved_positions: bool,
    #[serde(default)]
    geometry_3d: bool,
    geometry_limit: Option<i32>,
    #[serde(default)]
    include_matching_roots: bool,
    #[serde(default)]
    known_item_ids: Vec<Uuid>,
    cursor: Option<Cursor>,
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid graph request.")
}

async fn roots(
    State(state): State<AppState>,
    actor: Actor,
    input: Result<Json<Roots>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(request) = input.map_err(|_| invalid())?;
    if request.agent_id <= 0
        || request.query.chars().count() > 4000
        || !(1..=500).contains(&request.limit)
        || request.geometry_limit.is_some_and(|size| {
            !request.geometry_3d || !(request.limit..=4000).contains(&size)
        })
        || !(1..=10000).contains(&request.edge_limit)
        || request.known_item_ids.len() > 3000
        || !matches!(request.order_by.as_str(), "hierarchy" | "activity")
        || request.cursor.as_ref().is_some_and(|c| {
            c.role_rank.is_some_and(|r| !(0..=3).contains(&r))
                || (request.order_by == "hierarchy" && c.role_rank.is_none())
        })
    {
        return Err(invalid());
    }
    page(state, actor, json!(request), None).await
}

#[derive(Deserialize)]
struct Graph {
    points: HashMap<Uuid, [f64; 3]>,
    found: bool,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    next_cursor: Value,
    has_more: bool,
    edges_truncated: bool,
}

struct Query {
    sql: &'static str,
    input: Value,
    context: Context,
    focus: Option<Uuid>,
}

impl Query {
    async fn load(&self, db: &mut PgConnection, user: i32) -> Result<Graph, ApiError> {
        let c = &self.context;
        let row: sqlx::types::Json<Graph> = sqlx::query_scalar(self.sql)
            .bind(c.agent_id)
            .bind(&self.input)
            .bind(c.topic_item_id)
            .bind(c.contact_item_id)
            .bind(strip(&c.query))
            .bind(self.focus)
            .bind(user)
            .bind(c.key())
            .bind(geometry::VERSION)
            .fetch_one(db)
            .await?;
        if !row.found {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "Memory graph node not found.",
            ));
        }
        Ok(row.0)
    }
}

fn id(value: &Value) -> Uuid {
    value
        .as_str()
        .and_then(|id| id.parse().ok())
        .expect("database UUID")
}

async fn positions(
    db: &mut PgConnection,
    user: i32,
    c: &Context,
    nodes: &[Value],
) -> Result<Value, ApiError> {
    let keys: Vec<_> = nodes.iter().map(|n| id(&n["id"])).collect();
    if keys.is_empty() {
        return Ok(json!({}));
    }
    let view: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.memory_graph_views
         WHERE agent_id=$1 AND user_id=$2 AND context_key=$3 FOR UPDATE",
    )
    .bind(c.agent_id)
    .bind(user)
    .bind(c.key())
    .fetch_optional(&mut *db)
    .await?;
    let Some(view) = view else {
        return Ok(json!({}));
    };
    let rows: Vec<(Uuid, f64, f64)> = sqlx::query_as(
        "SELECT node_key,x,y FROM public.memory_graph_positions
         WHERE view_id=$1 AND node_key=ANY($2)",
    )
    .bind(view)
    .bind(keys)
    .fetch_all(&mut *db)
    .await?;
    let mut points = json!({});
    for (key, x, y) in rows {
        if !(x.abs() <= 1e15 && y.abs() <= 1e15) {
            sqlx::query("DELETE FROM public.memory_graph_positions WHERE view_id=$1")
                .bind(view)
                .execute(&mut *db)
                .await?;
            sqlx::query(
                "UPDATE public.memory_graph_views
                 SET revision=revision+1,preferences='{}',updated_at=now() WHERE id=$1",
            )
            .bind(view)
            .execute(db)
            .await?;
            return Ok(json!({}));
        }
        points[key.to_string()] = json!([x, y]);
    }
    Ok(points)
}

fn statement(selection: &str) -> String {
    super::graph_state::scoped_statement(include_str!("graph_roots/page.sql"))
        .replace("/* indexed links */", graph_resources::LINKS)
        .replace("/* page selection */", selection)
}

pub(super) async fn page(
    state: AppState,
    actor: Actor,
    input: Value,
    focus: Option<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let context: Context = serde_json::from_value(json!({
        "agent_id":input["agent_id"],"query":input["query"].as_str().unwrap_or_default(),
        "topic_item_id":input["topic_item_id"],"contact_item_id":input["contact_item_id"]
    }))
    .map_err(|_| invalid())?;
    let agent = context.agent_id;
    let saved = input["include_saved_positions"] == true;
    let geometry = input["geometry_3d"] == true;
    if (saved || geometry) && context.query.chars().count() > 2000 {
        return Err(invalid());
    }
    static ROOTS: LazyLock<String> =
        LazyLock::new(|| statement(include_str!("graph_roots/roots.sql")));
    static EXPAND: LazyLock<String> =
        LazyLock::new(|| statement(include_str!("graph_expand/selection.sql")));
    let mut request = Query {
        sql: if focus.is_some() { &EXPAND } else { &ROOTS },
        input,
        context,
        focus,
    };
    let mut db = state.pool.begin().await?;
    authorize_agent(&mut db, &actor, Some(agent), READ, false).await?;
    // Older servers only understand limit. Keep that page size as the fallback
    // when a larger root window would discard links or conversation edges.
    let fallback = request.input["geometry_limit"].as_u64().map(|size| {
        std::mem::replace(&mut request.input["limit"], json!(size))
    });
    if request.input["geometry_limit"].as_u64().is_some_and(|size| size > 500) {
        // Immediately after a bulk import PostgreSQL can still estimate one node,
        // rescanning every link per node. Plan the extended 3D window separately
        // from the ordinary paginated request on the same pooled connection.
        sqlx::query(
            "SELECT set_config('jit','off',true),
                    set_config('plan_cache_mode','force_custom_plan',true),
                    set_config('enable_nestloop','off',true)",
        )
        .execute(&mut *db)
        .await?;
    } else {
        sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    }
    let mut current = request.load(&mut db, actor.user.id).await?;
    if let Some(limit) = fallback.filter(|_| current.edges_truncated) {
        request.input["limit"] = limit;
        current = request.load(&mut db, actor.user.id).await?;
    }
    if geometry {
        let response = geometry::page(&mut db, actor.user.id, &request.context, current).await?;
        db.commit().await?;
        return Ok(Json(response));
    }
    let points = if saved {
        positions(&mut db, actor.user.id, &request.context, &current.nodes).await?
    } else {
        json!({})
    };
    db.commit().await?;
    Ok(Json(json!({
        "nodes":current.nodes,"edges":current.edges,"next_cursor":current.next_cursor,
        "has_more":current.has_more,"edges_truncated":current.edges_truncated,"positions":points
    })))
}
