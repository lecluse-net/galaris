//! Graph pages share the scope, live source probes and private view keys used by layouts.
#[cfg(test)]
pub(super) mod tests;

use super::{
    browse, graph_resources, graph_state::contracts::Context, item_router::authorize_agent,
    privileges::READ, projection::strip,
};
use crate::{
    app::{document, documentation::Snapshots},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Extension, Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::{HashMap, HashSet};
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
    headers: HeaderMap,
    docs: Option<Extension<Snapshots>>,
    input: Result<Json<Roots>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(request) = input.map_err(|_| invalid())?;
    if request.agent_id <= 0
        || request.query.chars().count() > 4000
        || !(1..=500).contains(&request.limit)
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
    page(
        state,
        actor,
        headers,
        docs,
        json!(request),
        include_str!("graph_roots/roots.sql"),
        None,
    )
    .await
}

#[derive(Deserialize)]
struct Graph {
    versions: HashMap<Uuid, i32>,
    found: bool,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    extras: Vec<Value>,
    next_cursor: Value,
    has_more: bool,
    edges_truncated: bool,
}

struct Query {
    sql: String,
    input: Value,
    context: Context,
    focus: Option<Uuid>,
}

impl Query {
    async fn load(&self, db: &mut PgConnection, extras: &[Uuid]) -> Result<Graph, ApiError> {
        sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
        let c = &self.context;
        let row: sqlx::types::Json<Graph> = sqlx::query_scalar(&self.sql)
            .bind(c.agent_id)
            .bind(&self.input)
            .bind(c.topic_item_id)
            .bind(c.contact_item_id)
            .bind(strip(&c.query))
            .bind(self.focus)
            .bind(extras)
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

pub(super) async fn page(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    docs: Option<Extension<Snapshots>>,
    input: Value,
    selection: &str,
    focus: Option<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let context: Context = serde_json::from_value(json!({
        "agent_id":input["agent_id"],"query":input["query"].as_str().unwrap_or_default(),
        "topic_item_id":input["topic_item_id"],"contact_item_id":input["contact_item_id"]
    }))
    .map_err(|_| invalid())?;
    let agent = context.agent_id;
    let limit = input["limit"].as_i64().ok_or_else(invalid)? as i32;
    let saved = input["include_saved_positions"] == true;
    if saved && context.query.chars().count() > 2000 {
        return Err(invalid());
    }
    let indexed = input["cursor"].is_null() && input["children_only"] != true;
    let request = Query {
        sql: include_str!("graph_roots/page.sql")
            .replace(
                "/* document rights */",
                &document::agent_graph_references_sql(),
            )
            .replace(
                "/* graph filters */",
                concat!(include_str!("graph_state/filters.sql"), "\n", include_str!("process_visibility.sql")),
            )
            .replace("/* page selection */", selection),
        input,
        context,
        focus,
    };
    let mut db = state.pool.begin().await?;
    authorize_agent(&mut db, &actor, Some(agent), READ, false).await?;
    let mut initial = request.load(&mut db, &[]).await?;
    let mut related = Vec::new();
    let mut extras = Vec::new();
    if indexed {
        let seen: Vec<_> = initial
            .nodes
            .iter()
            .filter(|n| {
                matches!(
                    n["node_kind"].as_str(),
                    Some("document" | "attachment" | "file")
                )
            })
            .map(|n| id(&n["id"]))
            .collect();
        if focus.is_some_and(|key| initial.versions.contains_key(&key))
            || (focus.is_none() && !seen.is_empty())
        {
            (db, related) =
                graph_resources::related(db, &state, &actor, &headers, agent, &seen, focus, limit)
                    .await?;
            if !related.is_empty() {
                extras = related.iter().flat_map(|(_, a, b)| [*a, *b]).collect();
                initial = request.load(&mut db, &extras).await?;
            }
        }
    }
    let ids: Vec<_> = initial.versions.keys().copied().collect();
    let (mut db, visible) =
        browse::graph_nodes(&state, &actor, &headers, docs.as_deref(), db, agent, &ids).await?;
    // Provider I/O may reopen a transaction. No new or changed endpoint
    // inherits another version's proof when the page is read again.
    let mut current = request.load(&mut db, &extras).await?;
    let mut allowed: HashSet<_> = visible
        .into_iter()
        .filter(|key| initial.versions.get(key) == current.versions.get(key))
        .collect();
    if let Some(key) = focus {
        if initial.versions.contains_key(&key) || current.versions.contains_key(&key) {
            if !allowed.contains(&key) {
                return Ok(Json(
                    json!({"nodes":[],"edges":[],"next_cursor":null,"has_more":false,"edges_truncated":false,"positions":{}}),
                ));
            }
        } else {
            allowed.insert(key);
        }
    }
    // A conversation is visible only via an admitted item on this page.
    for edge in &current.edges {
        let source = id(&edge["source_item_id"]);
        if !current.versions.contains_key(&source) && allowed.contains(&id(&edge["target_item_id"]))
        {
            allowed.insert(source);
        }
    }
    current.nodes.retain(|n| allowed.contains(&id(&n["id"])));
    current.edges.retain(|e| {
        allowed.contains(&id(&e["source_item_id"])) && allowed.contains(&id(&e["target_item_id"]))
    });
    related.retain(|(_, a, b)| allowed.contains(a) && allowed.contains(b));
    if !related.is_empty() {
        let mut counts = HashMap::<Uuid, usize>::new();
        for (_, a, b) in &related {
            for k in [a, b] {
                *counts.entry(*k).or_default() += 1;
            }
        }
        if focus.is_some() {
            let capacity = (limit as usize).saturating_sub(current.nodes.len());
            current.nodes.extend(
                current
                    .extras
                    .into_iter()
                    .filter(|n| counts.contains_key(&id(&n["id"])) && Some(id(&n["id"])) != focus)
                    .take(capacity),
            );
        }
        let mut returned = HashSet::new();
        returned.extend(focus);
        for n in &mut current.nodes {
            let key = id(&n["id"]);
            returned.insert(key);
            if let Some(count) = counts.get(&key) {
                n["has_relations"] = json!(true);
                n["relation_count"] =
                    json!(n["relation_count"].as_u64().unwrap_or(0) + *count as u64);
            }
        }
        for (link, a, b) in related {
            if returned.contains(&a) && returned.contains(&b) {
                current.edges.push(json!({
                    "id":link,"source_item_id":a,"target_item_id":b,
                    "confidence":1.0,"suggested":false,"relation_type":"same_order"
                }));
            }
        }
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
