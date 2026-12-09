//! Scoped configuration of persistent Capability policies.
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};

use super::{
    administration::{lock_account, missing},
    capabilities::{self, Capability, Kind, Level, State as PolicyState},
    management_read,
};
use crate::{
    app::services::native_capabilities,
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

const READ: &[&str] = &[
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];
const DISCOVER: &[&str] = &[
    "CONNECTION_ACCESS",
    "CONNECTION_EDIT",
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/connections/function-permissions", get(permanent))
        .route("/api/connections/{id}/functions", get(functions))
        .route("/api/connections/{id}/functions/{name}", put(set_local))
        .route(
            "/api/connections/{id}/functions/{name}/global",
            put(set_global),
        )
        .route("/api/connections/{id}/capabilities", put(set_exact))
}

fn denied() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "Missing permission decision privilege",
    )
}

fn failed(headers: &HeaderMap, error: capabilities::Error) -> ApiError {
    match error {
        capabilities::Error::Invalid => {
            ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid capability")
        }
        capabilities::Error::Missing => missing(headers),
        capabilities::Error::Storage(error) => error.into(),
    }
}

async fn read_scope<'pool>(
    state: &'pool AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(Transaction<'pool, Postgres>, bool), ApiError> {
    authorize::require_any(&state.pool, actor, headers, privileges).await?;
    let mut tx = state.pool.begin().await?;
    if !authorize::check_any_in(&mut *tx, actor, privileges).await? {
        return Err(denied());
    }
    let global = authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, global))
}

#[derive(sqlx::FromRow)]
struct Service {
    code: String,
    calendar: bool,
    external: bool,
    can_disable: bool,
    conversation_tools: Value,
}

async fn service(db: &mut PgConnection, id: i32) -> Result<Option<Service>, sqlx::Error> {
    sqlx::query_as(
        "SELECT code,COALESCE(calendar_config<>'null'::jsonb,false) AS calendar,
                COALESCE(mcp_config<>'null'::jsonb,false) AS external,can_disable,conversation_tools
         FROM public.services WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

async fn functions(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, global) = read_scope(&state, &actor, &headers, DISCOVER).await?;
    let account = management_read::managed_account(&mut tx, i64::from(id), actor.user.id, global)
        .await?
        .ok_or_else(|| missing(&headers))?;
    if !account.active {
        return Ok(Json(
            json!({"success":false,"message":"Connection is inactive","functions":[]}),
        ));
    }
    let service = service(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| missing(&headers))?;
    let mut items = Vec::new();
    for tool in native_capabilities::for_configuration(&service.code, service.calendar) {
        let policy = capabilities::resolve(&mut tx, id, account.service_id, tool.capability())
            .await
            .map_err(|error| failed(&headers, error))?;
        let mut item = serde_json::to_value(policy).map_err(|_| ApiError::internal())?;
        item["key"] = json!(json!(["tool", tool.name, "native"]).to_string());
        item["source"] = json!("native");
        item["description"] = json!(tool.description);
        let editable = crate::app::services::management_read::can_edit_service(
            &service.code,
            service.can_disable,
        );
        let conversation = if service.can_disable && editable {
            service.conversation_tools["native"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|name| name.as_str() == Some(tool.name)))
        } else {
            matches!(
                (service.code.as_str(), tool.name),
                ("calendar", "calendar_list" | "calendar_events") | ("work", "work_run")
            )
        };
        item["conversation_enabled"] = json!(tool.conversation && conversation);
        items.push(item);
    }
    let success = !items.is_empty();
    let message = if service.external {
        "Remote MCP discovery is not available".into()
    } else {
        format!("{} function(s) available", items.len())
    };
    tx.commit().await?;
    Ok(Json(
        json!({"success":success,"message":message,"functions":items}),
    ))
}

#[derive(Deserialize)]
struct Change {
    state: PolicyState,
    #[serde(default = "tool")]
    capability_kind: Kind,
}

fn tool() -> Kind {
    Kind::Tool
}

#[derive(Deserialize)]
struct Exact {
    function_name: String,
    #[serde(flatten)]
    change: Change,
    #[serde(default)]
    global_policy: bool,
    #[serde(default)]
    inherit_connection: bool,
}

async fn set_local(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, name)): Path<(i32, String)>,
    Json(change): Json<Change>,
) -> Result<Json<Value>, ApiError> {
    save(state, actor, headers, id, name, change, Level::Connection).await
}

async fn set_global(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, name)): Path<(i32, String)>,
    Json(change): Json<Change>,
) -> Result<Json<Value>, ApiError> {
    save(
        state,
        actor,
        headers,
        id,
        name,
        change,
        Level::Service {
            inherit_connection: false,
        },
    )
    .await
}

async fn set_exact(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(exact): Json<Exact>,
) -> Result<Json<Value>, ApiError> {
    let level = if exact.global_policy {
        Level::Service {
            inherit_connection: exact.inherit_connection,
        }
    } else {
        Level::Connection
    };
    save(
        state,
        actor,
        headers,
        id,
        exact.function_name,
        exact.change,
        level,
    )
    .await
}

async fn save(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    name: String,
    change: Change,
    level: Level,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    if !authorize::lock_any(
        &mut tx,
        actor.user.id,
        actor.role_id,
        &["PERMISSION_DECIDE"],
    )
    .await?
        || (matches!(change.state, PolicyState::Disabled | PolicyState::Ask)
            && !authorize::lock_any(
                &mut tx,
                actor.user.id,
                actor.role_id,
                &["PERMISSION_REVOKE"],
            )
            .await?)
    {
        return Err(denied());
    }
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let account = lock_account(&mut tx, id, None, &actor, global, &headers).await?;
    if matches!(level, Level::Service { .. }) && !global {
        return Err(denied());
    }
    let service = service(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| missing(&headers))?;
    let native = (change.capability_kind == Kind::Tool)
        .then(|| {
            native_capabilities::for_configuration(&service.code, service.calendar)
                .find(|tool| tool.name == name)
        })
        .flatten();
    let capability = native.map(|tool| tool.capability()).unwrap_or(Capability {
        name: &name,
        kind: change.capability_kind,
        default: PolicyState::Enabled,
        native: false,
    });
    let outcome = capabilities::write(
        &mut tx,
        id,
        account.service_id,
        capability,
        level,
        change.state,
    )
    .await
    .map_err(|error| failed(&headers, error))?;
    let response = serde_json::to_value(outcome).map_err(|_| ApiError::internal())?;
    tx.commit().await?;
    Ok(Json(response))
}

#[derive(Deserialize)]
struct Filter {
    agent_id: Option<i32>,
    #[serde(default)]
    offset: i64,
    #[serde(default = "default_limit")]
    limit: i64,
}

fn default_limit() -> i64 {
    50
}

async fn permanent(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(filter): Query<Filter>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let (mut tx, global) = read_scope(&state, &actor, &headers, READ).await?;
    if filter.offset < 0 || !(1..=500).contains(&filter.limit) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid pagination",
        ));
    }
    let response: Value = sqlx::query_scalar(
        "WITH policies AS (
           SELECT p.id,a.id AS agent_id,s.label AS service_label,c.id AS connection_id,p.function_name AS capability_name,
                  COALESCE(p.state='enabled',p.enabled) AS allowed,c.active,true AS can_revoke
           FROM public.connection_function_state p JOIN public.connections c ON c.id=p.connection_id
           JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
           JOIN public.services s ON s.id=c.service_id
           WHERE (a.user_id=$1 OR $2) AND ($3::integer IS NULL OR a.id=$3)
             AND p.capability_kind='tool' AND (p.state IS NULL OR p.state IN ('enabled','disabled'))
         ), page AS (
           SELECT * FROM policies ORDER BY agent_id,id OFFSET $4 LIMIT $5
         )
         SELECT jsonb_build_object('total',(SELECT count(*) FROM policies),'items',
           COALESCE((SELECT jsonb_agg(to_jsonb(page)||jsonb_build_object('id',id::text) ORDER BY agent_id,id) FROM page),'[]'::jsonb))",
    ).bind(actor.user.id).bind(global).bind(filter.agent_id).bind(filter.offset).bind(filter.limit).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(response))
}
