//! Administrative metadata for built-in MCP tools. Maintain the bundled
//! declarations in inventory_router/definitions.json alongside the native tools.
//! Presence here never authorizes or registers an executable tool.
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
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

#[derive(Clone, Copy)]
struct Worker {
    python: bool,
}

impl Worker {
    async fn capabilities(
        self,
        tx: &mut Transaction<'_, Postgres>,
        driver: &str,
    ) -> Result<BTreeSet<&'static str>, ApiError> {
        use crate::app::harnesses::configuration;
        if self.python {
            configuration::python_capabilities(tx, driver).await
        } else {
            configuration::native_capabilities(tx, driver).await
        }
        .map_err(|_| ApiError::internal())
    }
}

pub(super) fn routes(python: bool) -> Router<AppState> {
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
        .layer(Extension(Worker { python }))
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

const SELECT: &str =
    "SELECT id,code,label,coalesce(description,'') AS description,can_disable,conversation_tools,
coalesce(calendar_config<>'null'::jsonb,false) AS calendar,
coalesce(mail_config<>'null'::jsonb,false) AS mail,
coalesce(rest_config<>'null'::jsonb,false) AS rest,
messenger_config->>'service' AS channel,
coalesce(mcp_config<>'null'::jsonb,false) AS external FROM public.services";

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

async fn inventory(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, read::READ_PRIVILEGES).await?;
    if std::env::var("APP_ENV").as_deref() != Ok("dev") {
        return Err(missing());
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let codes = CATALOG.defaults.keys().cloned().collect::<Vec<_>>();
    let channels = read::configured_channels(&mut tx).await?;
    let summaries =
        sqlx::query_as::<_, Service>(&format!("{SELECT} WHERE code=ANY($1) ORDER BY code"))
            .bind(&codes)
            .fetch_all(&mut *tx)
            .await?;
    let ids = summaries.iter().map(|s| s.id).collect::<Vec<_>>();
    let rows = sqlx::query_as::<_, (i32, String, String)>(
        "SELECT service_id,function_name,
        coalesce(state,case enabled when true then 'enabled' else 'disabled' end)::text
        FROM public.service_function_state WHERE service_id=ANY($1) AND capability_kind='tool'",
    )
    .bind(ids)
    .fetch_all(&mut *tx)
    .await?;
    let overrides = rows
        .into_iter()
        .map(|(id, name, state)| ((id, name), state))
        .collect::<BTreeMap<_, _>>();
    let rows = sqlx::query(&format!(
        "{} WHERE code=ANY($1) ORDER BY code",
        read::COLUMNS
    ))
    .bind(&codes)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut result = Vec::new();
    for (row, service) in rows.iter().zip(summaries) {
        let public = read::project(row, &channels)?.public;
        let tools = service
            .native(&channels)
            .into_values()
            .map(|d| {
                json!({
                    "name":d.name,"description":d.description,"default_state":d.default,
                    "conversation_enabled":service.default_enabled(d),
                    "service_override":overrides.get(&(service.id,d.name.clone()))
                })
            })
            .collect::<Vec<_>>();
        result.push(json!({"code":service.code,"label":service.label,"icon":public["icon"],
            "connection_default":CATALOG.defaults[&service.code],
            "connection_schema":public["connection_schema"],"global_params":public["global_params"],"tools":tools}));
    }
    Ok(Json(result))
}
