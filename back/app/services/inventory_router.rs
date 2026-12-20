//! Administrative metadata for built-in MCP tools. Maintain the bundled
//! declarations in inventory_router/definitions.json alongside the native tools.
//! Presence here never authorizes or registers an executable tool.
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, Postgres, Row, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use super::{external_mcp::Inventory, management_read as read};
use crate::{
    app::connection::{
        capabilities::{self, Kind, State as Policy},
        diagnostics,
        management_read::{self, Metadata},
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

pub(crate) mod agent_tools;
mod conversation;
mod permissions;
mod visibility;

#[derive(Deserialize)]
pub(crate) struct Definition {
    pub(crate) schema: Value,
    pub(crate) effect: Option<Value>,
    pub(crate) work: bool,
    pub(crate) admin: bool,
    pub(crate) media: bool,
    pub(crate) available_when: Option<String>,
    pub(crate) service: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) default: Policy,
    pub(crate) conversation: bool,
    enabled: bool,
    pub(crate) requires: Vec<String>,
}

#[derive(Deserialize)]
struct Catalog {
    defaults: BTreeMap<String, String>,
    tools: Vec<Definition>,
}
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("inventory_router/definitions.json"))
        .expect("invalid bundled MCP inventory")
});
pub(crate) fn definitions() -> &'static [Definition] {
    &CATALOG.tools
}

#[test]
fn bundled_inventory_has_unambiguous_names_and_valid_parameters() {
    let mut names = BTreeSet::new();
    assert!(!definitions().is_empty());
    for tool in definitions() {
        let name = tool.name.as_str();
        assert!(!tool.service.trim().is_empty() && !name.trim().is_empty());
        assert!(names.insert(name), "Ambiguous tool name: {name}");
        assert!(!tool.description.trim().is_empty(), "Missing description: {name}");
        assert!(!tool.enabled || tool.conversation, "Invalid conversation default: {name}");
        assert_eq!(tool.schema["type"], "object", "Invalid arguments: {name}");
        jsonschema::validator_for(&tool.schema)
            .unwrap_or_else(|error| panic!("Invalid schema for {name}: {error}"));
        if let Some(fields) = tool.schema["required"].as_array() {
            for field in fields {
                let key = field.as_str().expect("required argument name");
                assert!(tool.schema["properties"].get(key).is_some(), "{name} requires unknown {key}");
            }
        }
    }
}

async fn capabilities_for_driver(
    tx: &mut Transaction<'_, Postgres>,
    driver: &str,
) -> Result<BTreeSet<&'static str>, ApiError> {
    crate::app::harnesses::configuration::native_capabilities(tx, driver)
        .await
        .map_err(|_| ApiError::internal())
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/services/tool-inventory", get(inventory))
        .route(
            "/api/services/agents/{agent}/mcp-tools",
            get(agent_tools::catalog),
        )
        .route(
            "/api/services/{id}/conversation-tools",
            get(conversation::read_catalog).patch(conversation::update),
        )
        .route(
            "/api/services/{id}/conversation-tools/discover",
            post(conversation::discover),
        )
        .route(
            "/api/services/agents/{agent}/permissions",
            get(permissions::catalog),
        )
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Service not found")
}
fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Access denied")
}

#[derive(sqlx::FromRow)]
struct Service {
    id: i32,
    code: String,
    label: String,
    description: String,
    can_disable: bool,
    conversation_tools: Value,
    calendar: bool,
    mail: bool,
    rest: bool,
    channel: Option<String>,
    external: bool,
}

const SUMMARY: &str = "id, code, label, description, can_disable";
const FLAGS: &str = "conversation_tools,
coalesce(calendar_config<>'null'::jsonb,false) AS calendar,
coalesce(mail_config<>'null'::jsonb,false) AS mail,
coalesce(rest_config<>'null'::jsonb,false) AS rest,
messenger_config->>'service' AS channel,
coalesce(mcp_config<>'null'::jsonb,false) AS external";

/// Read the live manager's base permission and delegation in one snapshot.
/// A global scope never grants the operation by itself.
async fn management_access(
    db: &mut PgConnection,
    actor: &Actor,
    required: &[&str],
) -> Result<Option<bool>, sqlx::Error> {
    let codes = [required, &["AGENT_MANAGE_ALL"]].concat();
    let granted = authorize::granted_codes_in(db, actor, &codes).await?;
    Ok(required.iter().any(|code| granted.contains(*code))
        .then(|| granted.contains("AGENT_MANAGE_ALL")))
}

/// Both administrative inventories first probe the exact authorized sources
/// outside SQL, then compare their complete bindings in a fresh transaction.
async fn probe_targets(
    tx: &mut PgConnection,
    state: &AppState,
    agent: i32,
    connection: Option<i32>,
) -> Result<BTreeMap<i32, Inventory>, ApiError> {
    let accounts = account_sources(tx, agent, connection, true).await?;
    diagnostics::saved_many(tx, state, &accounts).await
}

async fn account_sources(
    tx: &mut PgConnection,
    agent: i32,
    connection: Option<i32>,
    external_only: bool,
) -> Result<Vec<Metadata>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (i32, i32, bool)>(
        "SELECT c.id,c.service_id,c.active FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND ($2::int IS NULL OR c.id=$2)
           AND (NOT $3 OR (s.mcp_config <> 'null'::jsonb AND (c.active OR $2::int IS NOT NULL)))
         ORDER BY s.code,c.id",
    )
    .bind(agent)
    .bind(connection)
    .bind(external_only)
    .fetch_all(tx)
    .await?;
    Ok(rows.into_iter().map(|(id, service_id, active)| Metadata {
        id, service_id, active, agent_id: agent, managed: true,
    }).collect())
}

impl Service {
    fn editable(&self) -> bool {
        read::can_edit_service(&self.code, self.can_disable)
    }
    fn native(&self, channels: &[String]) -> BTreeMap<&'static str, &'static Definition> {
        definitions()
            .iter()
            .filter(|d| match d.service.as_str() {
                "calendar" => self.calendar || self.code == "calendar",
                "mail" => self.mail,
                "rest" => self.rest,
                "messenger" => self
                    .channel
                    .as_ref()
                    .is_some_and(|s| s == "mail" || channels.contains(s)),
                _ => d.service == self.code,
            })
            .map(|d| (d.name.as_str(), d))
            .collect()
    }
    fn default_enabled(&self, d: &Definition) -> bool {
        d.conversation
            && d.enabled
            && (d.service == self.code || (d.service == "messenger" && self.code == "chat"))
    }
}

struct CatalogEntry {
    service: Service,
    public: Value,
    overrides: Option<Value>,
}

enum Selection<'a> {
    Builtin(&'a [&'a str]),
    Connected(&'a [i32]),
}

/// The developer inventory needs global tool overrides. Account inventories
/// use their own scoped policy batch and skip that aggregate entirely.
async fn catalog_entries(
    db: &mut PgConnection,
    channels: &[String],
    selection: Selection<'_>,
) -> Result<Vec<CatalogEntry>, sqlx::Error> {
    let (codes, ids) = match selection {
        Selection::Builtin(codes) => (Some(codes), None),
        Selection::Connected([]) => return Ok(Vec::new()),
        Selection::Connected(ids) => (None, Some(ids)),
    };
    sqlx::query(&format!(
        "SELECT {}, {FLAGS}, CASE WHEN $1::text[] IS NOT NULL THEN (
            SELECT jsonb_object_agg(p.function_name,coalesce(p.state,
                       case p.enabled when true then 'enabled' else 'disabled' end))
            FROM public.service_function_state p WHERE p.service_id=s.id AND p.capability_kind='tool'
         ) END AS overrides
         FROM public.services s WHERE s.code=ANY($1) OR s.id=ANY($2::int[]) ORDER BY s.code",
        read::COLUMNS,
    ))
    .bind(codes)
    .bind(ids)
    .fetch_all(db)
    .await?
    .iter()
    .map(|row| Ok(CatalogEntry {
        service: Service::from_row(row)?,
        public: read::project(row, channels)?.public,
        overrides: row.try_get("overrides")?,
    }))
    .collect()
}

async fn inventory(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, read::READ_PRIVILEGES).await?;
    if std::env::var("APP_ENV").as_deref() != Ok("dev") {
        return Err(missing());
    }
    let mut tx = state.pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let codes = CATALOG.defaults.keys().map(String::as_str).collect::<Vec<_>>();
    let channels = read::configured_channels(&mut tx).await?;
    let catalog = catalog_entries(&mut tx, &channels, Selection::Builtin(&codes)).await?;
    tx.commit().await?;
    let mut result = Vec::with_capacity(catalog.len());
    for CatalogEntry { service, public, overrides } in catalog {
        let tools = service
            .native(&channels)
            .into_values()
            .map(|d| {
                json!({
                    "name":d.name,"description":d.description,"default_state":d.default,
                    "conversation_enabled":service.default_enabled(d),
                    "service_override":overrides.as_ref().and_then(|values| values.get(d.name.as_str()))
                })
            })
            .collect::<Vec<_>>();
        result.push(json!({"code":service.code,"label":service.label,"icon":public["icon"],
            "connection_default":CATALOG.defaults[&service.code],
            "connection_schema":public["connection_schema"],"global_params":public["global_params"],"tools":tools}));
    }
    Ok(Json(result))
}
