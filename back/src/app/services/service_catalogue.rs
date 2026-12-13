//! Minimal administrative catalogue projection for the native `service_list` tool.

use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, Postgres, Transaction};

use crate::{
    app::{connection::runtime::MANAGEMENT_SCOPE, harness::contracts::InferenceError},
    core::dbadmin::DbAdminError,
};

use super::{configuration_fields::integrated_codes, native_capabilities as native};

pub(super) const CODE: &str = "service";
pub(super) const SCOPES: [&str; 4] = ["usage", "personal", "team", "all"];

/// Install the reserved definition without connecting agents or delegating access.
pub(crate) async fn synchronize_definition(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let parameter = json!({
        "type":"string","required":false,"default":"usage","order":0,"builtin":true,
        "label":"services.connectionParamLabels.managementScope",
        "description":"services.connectionParamDescriptions.managementScope",
        "options":SCOPES.map(|scope| json!({"value":scope,"label":format!("services.connectionParamOptions.managementScope.{scope}")})),
    });
    sqlx::query(
        "MERGE INTO public.services AS service
         USING (SELECT $1::text AS code, $2::text AS name, $3::jsonb AS parameter) AS desired
         ON service.code=desired.code
         WHEN MATCHED AND jsonb_typeof(service.connection_schema)='object'
             AND (service.connection_schema->'params' IS NULL OR jsonb_typeof(service.connection_schema->'params')='object')
             AND service.connection_schema->'params'->desired.name IS NULL
         THEN UPDATE SET connection_schema=jsonb_set(service.connection_schema, '{params}',
                coalesce(service.connection_schema->'params','{}') || jsonb_build_object(desired.name,desired.parameter))
         WHEN NOT MATCHED THEN INSERT (code,label,description,can_disable,connection_schema,global_params)
             VALUES (desired.code,'Services','Discover the installed Service catalogue within an explicit delegation.',
                     true,jsonb_build_object('params',jsonb_build_object(desired.name,desired.parameter)),'{}')",
    ).bind(CODE).bind(MANAGEMENT_SCOPE).bind(parameter).execute(db).await?;
    Ok(())
}

/// A checked grant for this read, held within the transport's transaction.
pub(crate) struct Permit(pub(crate) Grant);

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    pub(crate) service: i32,
    pub(crate) connection: i32,
    pub(super) scope: Scope,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scope {
    Personal,
    Team,
    All,
}

pub(crate) async fn authorize(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<Permit, InferenceError> {
    // The global catalogue itself contains metadata only. Personal and team
    // delegation do not authorize any cross-agent or settings reads here.
    authorize_scope(tx, agent_id, &native::SERVICE_LIST)
        .await
        .map(Permit)
}

pub(super) async fn authorize_scope(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: &native::Tool,
) -> Result<Grant, InferenceError> {
    native::lock_active_manager(tx, agent_id).await?;
    native::lock_internal_execute(tx).await?;
    let (service, connection) = native::lock_native_account(tx, agent_id, CODE).await?;
    native::require_enabled(tx, service, connection, tool).await?;
    let scope = match native::local_management_scope(tx, connection)
        .await?
        .as_deref()
    {
        Some("personal") => Ok(Scope::Personal),
        Some("team") => Ok(Scope::Team),
        Some("all") => Ok(Scope::All),
        _ => Err(InferenceError::Forbidden),
    }?;
    Ok(Grant {
        service,
        connection,
        scope,
    })
}

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 500;
const KINDS: &[&str] = &["", "integrated", "custom", "system"];
const CAPABILITIES: &[&str] = &[
    "",
    "api",
    "mcp",
    "file_share",
    "messenger",
    "listener",
    "mail",
    "calendar",
    "work",
    "task",
];

pub(crate) fn schema() -> Value {
    json!({
        "type":"object", "additionalProperties":false,
        "properties":{
            "search":{"type":"string","default":""},
            "kind":{"type":"string","enum":KINDS,"default":""},
            "capability":{"type":"string","enum":CAPABILITIES,"default":""},
            "offset":{"type":"integer","minimum":0,"default":0},
            "limit":{"type":"integer","minimum":1,"maximum":MAX_LIMIT,"default":DEFAULT_LIMIT},
        },
    })
}

#[derive(Deserialize)]
#[serde(default)]
struct Request {
    search: String,
    kind: String,
    capability: String,
    offset: i64,
    limit: i64,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            search: String::new(),
            kind: String::new(),
            capability: String::new(),
            offset: 0,
            limit: DEFAULT_LIMIT,
        }
    }
}

pub(crate) enum ReadError {
    InvalidArguments,
    Storage,
}

impl Permit {
    pub(crate) async fn read(
        self,
        tx: &mut Transaction<'_, Postgres>,
        arguments: Map<String, Value>,
    ) -> Result<String, ReadError> {
        let request: Request = serde_json::from_value(Value::Object(arguments))
            .map_err(|_| ReadError::InvalidArguments)?;
        if request.offset < 0
            || !(1..=MAX_LIMIT).contains(&request.limit)
            || request.search.contains('\0')
            || !KINDS.contains(&request.kind.as_str())
            || !CAPABILITIES.contains(&request.capability.as_str())
        {
            return Err(ReadError::InvalidArguments);
        }

        let integrated: Vec<_> = integrated_codes().iter().map(String::as_str).collect();
        let with_native_mcp: Vec<_> = integrated
            .iter()
            .copied()
            .filter(|code| native::for_service(code, false).next().is_some())
            .collect();
        let (total, items): (i64, Value) = sqlx::query_as(include_str!("service_catalogue.sql"))
            .bind(request.search)
            .bind(request.kind)
            .bind(request.capability)
            .bind(&integrated)
            .bind(&with_native_mcp)
            .bind(request.offset)
            .bind(request.limit)
            .fetch_one(&mut **tx)
            .await
            .map_err(|_| ReadError::Storage)?;
        Ok(json!({"success":true,"total":total,"offset":request.offset,"limit":request.limit,"items":items}).to_string())
    }
}
