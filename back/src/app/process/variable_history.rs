//! Inspect persisted variable changes against the graph frozen at launch.
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::run_access::{NATIVE_ACL, NATIVE_WRITE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/runs/{id}/variables/history",
        get(history),
    )
}

/// Inspect historical and current native runs in the caller's read snapshot.
/// Acting as an agent replaces the human's grants with that agent's own scope.
pub(super) async fn read_graph(
    db: &mut PgConnection,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    agent: Option<i32>,
) -> Result<Value, ApiError> {
    require_run(db, actor, headers, id, agent, Access::Graph).await
}

pub(super) enum Access {
    Graph,
    Read,
    Control,
    LaunchAsAgent,
}

/// File operations require the same live policy, without fetching a launch snapshot.
pub(super) async fn require_run(
    db: &mut PgConnection,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    agent: Option<i32>,
    access: Access,
) -> Result<Value, ApiError> {
    const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];
    const CONTROL: &[&str] = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];
    let (privileges, acl, projection) = match access {
        Access::Graph => (
            READ,
            NATIVE_ACL,
            "coalesce(r.launch_snapshot#>'{definition,graph}','{}'::jsonb)",
        ),
        Access::Read => (READ, NATIVE_ACL, "'true'::jsonb"),
        Access::Control => (CONTROL, NATIVE_WRITE_ACL, "'true'::jsonb"),
        Access::LaunchAsAgent => (CONTROL, NATIVE_ACL, "'true'::jsonb"),
    };
    if !authorize::check_any_in(&mut *db, actor, privileges).await? {
        return Err(authorize::missing_privileges(headers, privileges));
    }
    let global = authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    if let Some(agent) = agent {
        let managed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.agents
             WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))",
        )
        .bind(agent)
        .bind(actor.user.id)
        .bind(global)
        .fetch_one(&mut *db)
        .await?;
        if !managed {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Agent not found in the current management scope.",
            ));
        }
    }
    let admin =
        agent.is_none() && authorize::check_any_in(&mut *db, actor, &["PROCESS_ADMIN"]).await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let delegated = crate::app::services::process_administration_sql().replace("$1", "$4");
    let graph: Option<Value> = sqlx::query_scalar(&format!(
        "{PRINCIPALS}
         SELECT CASE WHEN (d.deleted_at IS NULL AND d.code IS NOT NULL AND {acl})
                      OR ($4 IS NOT NULL AND permission.unambiguous AND permission.delegated)
                THEN {projection} END
         FROM public.process_runs r
         LEFT JOIN public.process_definitions d ON d.id=r.process_id
         {SHARE_CONFIG}
         CROSS JOIN LATERAL ({delegated}) permission
         WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='galaris'"
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(global)
    .bind(agent)
    .bind(admin)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Internal run not found"))?;
    graph.ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Run access denied"))
}

#[derive(Deserialize)]
struct Filters {
    name: String,
    agent_id: Option<i32>,
    before: Option<i64>,
    page_size: Option<i64>,
}

fn node<'a>(graph: &'a Value, key: &Value) -> Option<&'a Value> {
    graph["nodes"]
        .as_array()?
        .iter()
        .find(|item| item["id"] == *key)
}

async fn history(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    filters: Result<Query<Filters>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid variable history query",
        )
    };
    let Path(id) = path.map_err(|_| invalid())?;
    let Query(filters) = filters.map_err(|_| invalid())?;
    let limit = filters.page_size.unwrap_or(50);
    if !(1..=500).contains(&limit)
        || filters.before.is_some_and(|v| v < 1)
        || !(1..=200).contains(&filters.name.chars().count())
        || filters.name.contains('\0')
    {
        return Err(invalid());
    }
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let graph = read_graph(&mut tx, &actor, &headers, id, filters.agent_id).await?;
    if !graph["variables"].as_array().is_some_and(|vars| {
        vars.iter()
            .any(|v| v["name"].as_str() == Some(filters.name.as_str()))
    }) {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Process variable not found",
        ));
    }
    let rows: Vec<(Value, Value)> = sqlx::query_as(
        "SELECT jsonb_build_object('id',c.id,'origin',c.origin,'at',c.at,
                   'previous',c.previous,'value',c.value,'occurrence_id',c.occurrence_id,
                   'node_key',n.node_key,
                   'body_path',coalesce(nullif(n.context->'body_path','null'::jsonb),'[]'::jsonb)),
                jsonb_build_array(n.context->'scope_iteration',n.context->'foreach_index',
                                  n.context#>'{loop,index}')
         FROM public.process_variable_changes c
         LEFT JOIN public.process_node_runs n ON n.id=c.occurrence_id AND n.run_id=c.run_id
         WHERE c.run_id=$1 AND c.name=$2 AND ($3::bigint IS NULL OR c.id<$3)
         ORDER BY c.id DESC LIMIT $4",
    )
    .bind(id)
    .bind(filters.name)
    .bind(filters.before)
    .bind(limit + 1)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let more = rows.len() > limit as usize;
    let mut items = Vec::new();
    for (mut item, indexes) in rows.into_iter().take(limit as usize) {
        let scope = item["body_path"]
            .as_array()
            .into_iter()
            .flatten()
            .try_fold(&graph, |scope, key| node(scope, key)?.get("body"));
        let title = scope
            .and_then(|scope| node(scope, &item["node_key"]))
            .and_then(|n| n["title"].as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| item["node_key"].as_str());
        item["title"] = json!(title);
        item["iteration"] = json!(
            indexes
                .as_array()
                .into_iter()
                .flatten()
                .find_map(Value::as_i64)
        );
        items.push(item);
    }
    let before = items.last().filter(|_| more).map(|item| &item["id"]);
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"items":items, "before":before})),
    ))
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    native: Uuid,
    agent: i32,
    [owner, reader, denied]: [String; 3],
) {
    let run = Uuid::new_v4();
    let occurrence = Uuid::new_v4();
    let snapshot = json!({"definition":{"graph":{
        "variables":[{"name":"total"}],
        "nodes":[{"id":"repeat","body":{"nodes":[{"id":"batch","title":"Add items"}]}}]
    }}});
    sqlx::query(
        "INSERT INTO public.process_runs(id, process_id, launcher_agent_id, engine_code,
            correlation_id, callback_token, status, launch_snapshot)
         SELECT $2, process_id, launcher_agent_id, 'galaris', $2::uuid::text,
                'synthetic', 'success', $3 FROM public.process_runs WHERE id=$1",
    )
    .bind(native)
    .bind(run)
    .bind(snapshot)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,context)
         VALUES($1,$2,'batch','repeat.0',$3)",
    )
    .bind(occurrence)
    .bind(run)
    .bind(json!({"body_path":["repeat"],"foreach_index":0,"loop":{"index":2}}))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.process_variable_changes(run_id,occurrence_id,name,origin,previous,value)
         VALUES ($1,NULL,'total','initial',NULL,'0'),($1,$2,'total','activity','0','3')",
    )
    .bind(run)
    .bind(occurrence)
    .execute(pool)
    .await
    .unwrap();
    let get = |token: &str, query: &str| {
        client
            .get(format!(
                "{base}/internal/runs/{run}/variables/history?{query}"
            ))
            .bearer_auth(token)
            .send()
    };
    for token in [&denied, &reader] {
        assert_eq!(
            get(token, "name=total").await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let acting = format!("name=total&agent_id={agent}&page_size=1");
    assert_eq!(
        get(&reader, &acting).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for invalid in ["name=", "name=total&before=0", "name=total&page_size=501"] {
        assert_eq!(
            get(&owner, invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        get(&owner, "name=missing").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let response = get(&owner, &acting)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let first = response.json::<Value>().await.unwrap();
    let change = &first["items"][0];
    assert_eq!(change["title"], "Add items");
    assert_eq!(change["body_path"], json!(["repeat"]));
    assert_eq!(change["iteration"], 0);
    assert_eq!(change["occurrence_id"], json!(occurrence));
    assert_eq!(change["value"], 3);
    assert_eq!(first["before"], change["id"]);
    let second = get(&owner, &format!("name=total&before={}", first["before"]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["items"][0]["origin"], "initial");
    assert_eq!(second["items"][0]["value"], change["previous"]);
    assert!(second["items"][0]["title"].is_null());
    assert_eq!(second["items"][0]["body_path"], json!([]));
    assert!(second["before"].is_null());
    // Historical records may explicitly store JSON null for the root scope.
    sqlx::query("UPDATE public.process_node_runs SET context=$1 WHERE id=$2")
        .bind(json!({"body_path":null}))
        .bind(occurrence)
        .execute(pool)
        .await
        .unwrap();
    let legacy = get(&owner, &acting)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(legacy["items"][0]["body_path"], json!([]));
    assert_eq!(legacy["items"][0]["title"], "batch");
    sqlx::query("DELETE FROM public.process_runs WHERE id=$1")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
}
