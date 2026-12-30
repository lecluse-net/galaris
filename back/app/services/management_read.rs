//! Write-only projections shared by the Service management reads.

use std::{collections::{BTreeMap, HashMap}, sync::Arc};

use base64::{
    Engine, alphabet,
    engine::{
        DecodePaddingMode,
        general_purpose::{GeneralPurpose, GeneralPurposeConfig},
    },
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::{Error, PgConnection, PgPool, Row, postgres::PgRow, query};

use crate::{
    app::connection::parameters::is_local_scope,
    core::{params, store::Store},
};

use super::configuration_fields as rest_catalogue;
use super::parameter_schema::{ParameterSources, effective_schema};
use super::protocol_catalogue::{catalogue, truthy};

mod references;
pub(crate) use references::{
    ServiceReference, SkillSource, lock_by_code, lock_code, lock_skill_source, references, references_in,
    lock_skill_target, lock_stamp, resource_providers,
};

pub const READ_PRIVILEGES: &[&str] = &["SERVICE_ACCESS", "SERVICE_EDIT"];

pub(super) enum Edit<T> {
    Missing,
    ReadOnly,
    Allowed(T),
}

/// Only an editable definition may contribute its saved MCP credentials
/// when testing a draft. The return value is local to this request.
pub(super) async fn preview_configuration(pool: &PgPool, id: i32) -> Result<Edit<Value>, Error> {
    let row: Option<(String, bool, Option<Value>)> =
        sqlx::query_as("SELECT code,can_disable,mcp_config FROM public.services WHERE id=$1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    Ok(match row {
        None => Edit::Missing,
        Some((code, can_disable, _)) if !can_edit_service(&code, can_disable) => Edit::ReadOnly,
        Some((_, _, value)) => Edit::Allowed(value.unwrap_or(Value::Null)),
    })
}

pub(super) async fn lock_globals(
    db: &mut PgConnection,
    id: i32,
) -> Result<Edit<(Value, Value)>, Error> {
    crate::app::connection::capabilities::lock_service_policy_write(db, id).await?;
    let Some(row) = query(sqlx::AssertSqlSafe(format!(
        "SELECT {CONNECTION_COLUMNS},can_disable,global_params FROM public.services WHERE id=$1 FOR UPDATE"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?
    else {
        return Ok(Edit::Missing);
    };
    if !row.try_get::<bool, _>("can_disable")? {
        return Ok(Edit::ReadOnly);
    }
    Ok(Edit::Allowed((effective_parameter_schema(&row)?, field(&row, "global_params")?)))
}

#[derive(sqlx::FromRow)]
pub(crate) struct PolicyService {
    pub(crate) code: String,
    pub(crate) calendar: bool,
    pub(crate) mail: bool,
    pub(crate) external: bool,
    pub(crate) can_disable: bool,
    pub(crate) conversation_tools: Value,
}

/// Policy editors need protocol availability, never protocol credentials.
pub(crate) async fn policy_service(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<PolicyService>, Error> {
    sqlx::query_as(
        "SELECT code,COALESCE(calendar_config<>'null'::jsonb,false) AS calendar,
                COALESCE(jsonb_typeof(mail_config)='object',false) AS mail,
                COALESCE(mcp_config<>'null'::jsonb,false) AS external,can_disable,conversation_tools
         FROM public.services WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Minimum protocol inputs for computing a connection's normalized schema.
/// Global values and presentation fields are separate, explicit selections.
pub(crate) const CONNECTION_COLUMNS: &str =
    "code, connection_schema, mcp_config, rest_config, file_share_config,
     messenger_config, mail_config, calendar_config, carddav_config, listener_config";

#[derive(Serialize, sqlx::FromRow)]
pub(crate) struct ConnectedService {
    code: String,
    label: String,
}

/// Public presentation for an authorized Agent. No connection parameters
/// or protocol settings leave the database.
pub(crate) async fn connected_external_services(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Vec<ConnectedService>, Error> {
    sqlx::query_as(
        "SELECT DISTINCT s.code,s.label FROM public.services s
         JOIN public.connections c ON c.service_id=s.id AND c.agent_id=$1 AND c.active
         WHERE s.code <> ALL($2) AND 'object' IN (
             jsonb_typeof(s.mcp_config),jsonb_typeof(s.rest_config),jsonb_typeof(s.file_share_config),
             jsonb_typeof(s.messenger_config),jsonb_typeof(s.mail_config),jsonb_typeof(s.calendar_config))
         ORDER BY s.label,s.code",
    )
    .bind(agent)
    .bind(rest_catalogue::integrated_list())
    .fetch_all(db)
    .await
}

/// Software-reserved Services or Services that cannot be disabled have no
/// editable configuration, even when displayed in another domain's picker.
pub fn can_edit_service(code: &str, can_disable: bool) -> bool {
    can_disable && !rest_catalogue::integrated(code)
}

pub(super) const COLUMNS: &str = r#"
           id, code, label, description, icon, catalog, capabilities, can_disable,
           mcp_config, rest_config, file_share_config, messenger_config, mail_config, calendar_config, carddav_config,
           listener_config, connection_schema, global_params, work_config,
           replace(to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z') AS created_at,
           replace(to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z') AS updated_at"#;

// These are the owners of the installed MCP service families, not privilege
// grants or proofs that an agent is currently connected to any of them.
const FUNCTION_FAMILIES: &[&str] = &[
    "agent",
    "browser",
    "calendar",
    "chat",
    "console",
    "contact",
    "document",
    "file_sharing",
    "galaris",
    "goal",
    "lab",
    "mail",
    "memory",
    "messenger",
    "multimedia",
    "process",
    "project",
    "rest",
    "service",
    "skills",
    "task",
    "work",
    "topic",
];
const MASK: &str = "********";
const TOKEN_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

fn invalid(_: &'static str) -> Error {
    Error::Protocol("Invalid persisted Service configuration".into())
}

pub(super) fn field(row: &PgRow, name: &str) -> Result<Value, Error> {
    Ok(row
        .try_get::<Option<Value>, _>(name)?
        .unwrap_or(Value::Null))
}

struct Configuration {
    mcp: Value,
    rest: Value,
    files: Value,
    messenger: Value,
    mail: Value,
    calendar: Value,
    carddav: Value,
    listener: Value,
}

impl Configuration {
    fn read(row: &PgRow) -> Result<Self, Error> {
        Ok(Self {
            mcp: field(row, "mcp_config")?,
            rest: field(row, "rest_config")?,
            files: field(row, "file_share_config")?,
            messenger: field(row, "messenger_config")?,
            mail: field(row, "mail_config")?,
            calendar: field(row, "calendar_config")?,
            carddav: match field(row, "carddav_config") {
                Err(Error::ColumnNotFound(_)) => Value::Null,
                other => other?,
            },
            listener: field(row, "listener_config")?,
        })
    }

    fn capabilities(&self, saved: Value) -> Value {
        if truthy(&saved) {
            return saved;
        }
        let declared = [
            (
                "mcp",
                &self.mcp,
                self.mcp["type"].as_str().unwrap_or_default(),
            ),
            ("api", &self.rest, "rest"),
            (
                "file_share",
                &self.files,
                self.files["service"].as_str().unwrap_or_default(),
            ),
            (
                "messenger",
                &self.messenger,
                self.messenger["service"].as_str().unwrap_or_default(),
            ),
            ("listener", &self.listener, "webhook"),
            ("mail", &self.mail, "imap_smtp"),
            ("calendar", &self.calendar, "caldav"),
            ("contact", &self.carddav, "carddav"),
        ];
        json!(
            declared
                .into_iter()
                .filter(|(_, config, protocol)| !config.is_null() && !protocol.is_empty())
                .map(|(capability, _, protocol)| format!("{protocol}.{capability}"))
                .collect::<Vec<_>>()
        )
    }

    fn functions(&self, code: &str, channels: &[String]) -> bool {
        let messenger = self.messenger["service"].as_str().unwrap_or_default();
        let messaging = messenger == "mail"
            || matches!(
                messenger,
                "internal" | "matrix" | "nextcloud_talk" | "one_bot" | "telegram" | "whatsapp"
            ) && channels.iter().any(|channel| channel == messenger);
        truthy(&self.mcp)
            || !self.rest.is_null()
            || !self.mail.is_null()
            || !self.calendar.is_null()
            || messaging
            || (!matches!(code, "messenger" | "mail" | "rest") && FUNCTION_FAMILIES.contains(&code))
    }

    fn effective_schema(&self, code: &str, saved: &Value) -> Result<Value, Error> {
        let source = catalogue().map_err(|_| invalid(""))?;
        effective_schema(
            &ParameterSources {
                code,
                schema: saved,
                mcp: &self.mcp,
                rest: &self.rest,
                files: &self.files,
                messenger: &self.messenger,
                listener: &self.listener,
                mail: &self.mail,
                calendar: &self.calendar,
            },
            source,
        )
        .map(Value::Object)
        .map_err(invalid)
    }

    fn schema(&self, code: &str, saved: &Value) -> Result<Value, Error> {
        rest_catalogue::connection_schema(&self.effective_schema(code, saved)?).map_err(invalid)
    }

    fn connection(self, row: &PgRow) -> Result<ConnectionConfiguration, Error> {
        let code = row.try_get::<String, _>("code")?;
        let schema = self.schema(&code, &field(row, "connection_schema")?)?;
        self.with_schema(row, code, schema)
    }

    fn with_schema(self, row: &PgRow, code: String, schema: Value) -> Result<ConnectionConfiguration, Error> {
        Ok(ConnectionConfiguration {
            code,
            can_disable: row.try_get("can_disable")?,
            schema,
            globals: field(row, "global_params")?,
            calendar: self.calendar,
            mail: self.mail,
            multiple: self.files["service"].as_str().is_some_and(|kind| kind != "mail"),
        })
    }
}

fn connection_reference(value: &str) -> bool {
    value
        .strip_prefix("${connection:")
        .and_then(|name| name.strip_suffix('}'))
        .is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        })
}

fn write_only(value: &str) -> &str {
    if value.is_empty() || connection_reference(value) {
        value
    } else {
        MASK
    }
}

/// Never derive or use a key here. Treat anything structurally resembling
/// a Fernet token as write-only, even for an old or rotated key.
pub(super) fn sealed_value(value: &str) -> bool {
    let clean: String = value
        .chars()
        .filter_map(|ch| match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' | '=' => Some(ch),
            '+' => Some('-'),
            '/' => Some('_'),
            _ => None,
        })
        .collect();
    let token = clean.split('=').next().unwrap_or_default();
    if !token.starts_with('g') || token.len() < 98 {
        return false;
    }
    TOKEN_BASE64
        .decode(token)
        .is_ok_and(|bytes| bytes.len() >= 73 && (bytes.len() - 57) % 16 == 0 && bytes[0] == 0x80)
}

#[derive(Serialize)]
struct GlobalParam<'a> {
    value: Option<&'a str>,
    configured: bool,
    secret: bool,
    forced: bool,
}

pub(super) fn global_params(schema: &Value, saved: &Value) -> Value {
    let entries = schema["params"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| !is_local_scope(name));
    Value::Object(
        entries
            .map(|(name, definition)| {
                let entry = &saved[name];
                let value = entry["value"].as_str().filter(|value| !value.is_empty());
                let secret = definition["type"] == "password" || value.is_some_and(sealed_value);
                (
                    name.clone(),
                    json!(GlobalParam {
                        value: if secret { None } else { value },
                        configured: value.is_some(),
                        secret,
                        forced: value.is_some() && truthy(&entry["forced"]),
                    }),
                )
            })
            .collect(),
    )
}

fn protocol_config(source: &Value) -> Value {
    if source.is_null() {
        Value::Null
    } else {
        rest_catalogue::merge_defaults(json!({"settings": {}, "param_map": {}}), source)
    }
}

fn optional(source: &Value, project: impl FnOnce(&Value) -> Value) -> Value {
    if truthy(source) {
        project(source)
    } else {
        Value::Null
    }
}

fn public_mcp(source: &Value) -> Result<Value, Error> {
    if !truthy(source) {
        return Ok(Value::Null);
    }
    let mut mcp = rest_catalogue::mcp(source).map_err(invalid)?;
    let auth = mcp["auth"].as_object_mut().ok_or_else(|| invalid(""))?;
    let configured = auth.remove("token_static").as_ref().is_some_and(truthy);
    auth.insert("token_static_configured".into(), json!(configured));
    for field in ["headers", "env"] {
        let mapping = mcp[field].as_object_mut().ok_or_else(|| invalid(""))?;
        for value in mapping.values_mut() {
            *value = json!(write_only(value.as_str().ok_or_else(|| invalid(""))?));
        }
    }
    Ok(mcp)
}

fn public_messenger(source: &Value) -> Result<Value, Error> {
    if !truthy(source) {
        return Ok(Value::Null);
    }
    let kind = source["service"].as_str().ok_or_else(|| invalid(""))?;
    let mut result = rest_catalogue::merge_defaults(
        json!({"service":"", "settings":{}, "param_map":{}}),
        source,
    );
    let settings = result["settings"]
        .as_object_mut()
        .ok_or_else(|| invalid(""))?;
    // These are the built-in server-level declarative fields. Values for a
    // bridge we do not know are not implicitly public.
    for (name, value) in settings {
        let saved = value.as_str().ok_or_else(|| invalid(""))?;
        let public = matches!(
            (kind, name.as_str()),
            ("matrix", "homeserver") | ("nextcloud_talk", "base_url") | ("one_bot", "platform")
        );
        if !public || sealed_value(saved) {
            *value = json!(write_only(saved));
        }
    }
    Ok(result)
}

pub(super) fn desktop_url(mcp: &Value) -> bool {
    let id = mcp["url"]
        .as_str()
        .and_then(|url| url.strip_prefix("http://127.0.0.1:8000/api/services/desktop-mcp/"))
        .and_then(|path| path.strip_suffix("/mcp"));
    id.is_some_and(|id| {
        id.len() == 36
            && id.bytes().enumerate().all(|(index, ch)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    ch == b'-'
                } else {
                    ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)
                }
            })
    })
}

pub struct ServiceRead {
    pub public: Value,
}

pub(super) fn redact_parameter_defaults(schema: &mut Value) {
    for param in schema["params"]
        .as_object_mut()
        .into_iter()
        .flat_map(Map::values_mut)
    {
        if param["type"] == "password" || param["default"].as_str().is_some_and(sealed_value) {
            param["default"] = json!("");
        }
    }
}

pub(super) fn project(row: &PgRow, channels: &[String]) -> Result<ServiceRead, Error> {
    let id: i32 = row.try_get("id")?;
    let code: &str = row.try_get("code")?;
    let can_disable: bool = row.try_get("can_disable")?;
    let cfg = Configuration::read(row)?;
    let mut schema = cfg.schema(code, &field(row, "connection_schema")?)?;
    let global = global_params(&schema, &field(row, "global_params")?);
    redact_parameter_defaults(&mut schema);
    let icon = field(row, "icon")?;
    // Imported or historical rows must pass the same checks as newly saved icons.
    let icon = if !icon.is_null() && super::catalog_validation::validate_icon(&icon).is_ok() {
        optional(&icon, |value| {
            rest_catalogue::merge_defaults(
                json!({"data":null, "media_type":null, "encoding":null}),
                value,
            )
        })
    } else {
        Value::Null
    };
    let catalog = field(row, "catalog")?;
    let catalog = if truthy(&catalog) {
        rest_catalogue::metadata(&catalog).map_err(invalid)?
    } else {
        Value::Null
    };
    let rest = if truthy(&cfg.rest) {
        rest_catalogue::rest(&cfg.rest).map_err(invalid)?
    } else {
        Value::Null
    };
    Ok(ServiceRead {
        public: json!({
            "id": id, "code": code, "label": row.try_get::<&str,_>("label")?,
            "description": row.try_get::<Option<&str>,_>("description")?.unwrap_or_default(),
            "icon":icon, "catalog":catalog, "capabilities":cfg.capabilities(field(row, "capabilities")?),
            "can_disable":can_disable, "can_edit":can_edit_service(code, can_disable),
            "has_mcp":truthy(&cfg.mcp), "mcp_config":public_mcp(&cfg.mcp)?,
            "has_api":!cfg.rest.is_null(), "rest_config":rest,
            "has_file_share":!cfg.files.is_null(), "file_share_config":optional(&cfg.files, |value|
                rest_catalogue::merge_defaults(json!({"service":null, "base_url":null, "param_map":{}}), value)),
            "has_messenger":!cfg.messenger.is_null(), "messenger_config":public_messenger(&cfg.messenger)?,
            "has_listener":!cfg.listener.is_null(), "listener_config":optional(&cfg.listener, |value| {
                let mut projected = rest_catalogue::merge_defaults(json!({"url":null,"connection_key":null}), value);
                projected["token_configured"] = json!(truthy(&value["token"]));
                projected
            }),
            "has_mail":!cfg.mail.is_null(), "mail_config":protocol_config(&cfg.mail),
            "has_carddav":!cfg.carddav.is_null(), "carddav_config":protocol_config(&cfg.carddav),
            "has_calendar":!cfg.calendar.is_null() || code == "calendar", "calendar_config":protocol_config(&cfg.calendar),
            "desktop_mcp_relay":desktop_url(&cfg.mcp),
            "has_function_permissions":cfg.functions(code, channels),
            "connection_schema":schema, "global_params":global,
            "work_config":optional(&field(row, "work_config")?, |value|
                rest_catalogue::merge_defaults(json!({"label":null, "objective":null}), value)),
            "created_at":row.try_get::<&str,_>("created_at")?, "updated_at":row.try_get::<&str,_>("updated_at")?,
        }),
    })
}

// Only retain the serialized, redacted public picker. No raw PostgreSQL rows,
// protocol configurations, global values, or per-viewer entries survive a load.
// The JSON bytes include the icons, sparse parameter definitions and labels.
struct Picker {
    count: usize,
    json: Box<serde_json::value::RawValue>,
}

static PICKER: Store<(), Picker> =
    Store::new(&["services", "params"], 1, 2 * 1024 * 1024, |_, options| {
        if !(1..=512).contains(&options.count) {
            return usize::MAX;
        }
        size_of::<Picker>().saturating_add(options.json.get().len())
    });

pub(crate) struct ConnectionOptions(Arc<Picker>);

impl Serialize for ConnectionOptions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.json.serialize(serializer)
    }
}

/// Service metadata for the Connections picker, including Services with no account.
/// The caller must enforce Connection read access and authorize globals separately.
pub(crate) async fn connection_options(
    pool: &PgPool,
    include_globals: bool,
) -> Result<ConnectionOptions, Error> {
    let options = if include_globals {
        Arc::new(load_options(pool, true).await?)
    } else {
        PICKER.get_or_try_init(pool, (), || load_options(pool, false)).await?
    };
    Ok(ConnectionOptions(options))
}

async fn load_options(pool: &PgPool, include_globals: bool) -> Result<Picker, Error> {
    let channels = current_channels(pool).await?;
    let globals_column = if include_globals {
        "global_params,"
    } else {
        ""
    };
    let statement = format!(
        r#"SELECT id, label, description, icon, capabilities, can_disable,
                   {CONNECTION_COLUMNS}, {globals_column}
                   replace(to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z') AS created_at,
                   replace(to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z') AS updated_at
            FROM public.services ORDER BY code"#,
    );
    let options = query(sqlx::AssertSqlSafe(statement.as_str()))
        .fetch_all(pool)
        .await?
        .iter()
        .map(|row| project_connection_option(row, &channels, include_globals))
        .collect::<Result<Vec<_>, _>>()?;
    let retain = !include_globals && options.len() <= 512
        && options.iter().all(|option| super::catalog_validation::shareable_option(option).is_ok());
    Ok(Picker {
        count: if retain { options.len() } else { 0 },
        json: serde_json::value::to_raw_value(&options).map_err(|_| invalid(""))?,
    })
}

fn project_connection_option(
    row: &PgRow,
    channels: &[String],
    include_globals: bool,
) -> Result<Value, Error> {
    let code: &str = row.try_get("code")?;
    let can_disable: bool = row.try_get("can_disable")?;
    let cfg = Configuration::read(row)?;
    // Unlike the Service administration model, the picker preserves sparse parameter definitions.
    let mut schema = cfg.effective_schema(code, &field(row, "connection_schema")?)?;
    let globals = if include_globals {
        global_params(&schema, &field(row, "global_params")?)
    } else {
        json!({})
    };
    redact_parameter_defaults(&mut schema);
    let capabilities = field(row, "capabilities")?;
    let capabilities = if truthy(&capabilities) {
        capabilities
    } else {
        json!([])
    };
    let mut option = json!({
        "id":row.try_get::<i32,_>("id")?, "code":code, "label":row.try_get::<&str,_>("label")?,
        "description":row.try_get::<&str,_>("description")?, "icon":field(row, "icon")?,
        "can_disable":can_disable, "can_edit":can_edit_service(code, can_disable),
        "capabilities":capabilities, "has_mcp":truthy(&cfg.mcp), "has_api":truthy(&cfg.rest),
        "has_function_permissions":cfg.functions(code, channels), "has_file_share":truthy(&cfg.files),
        "has_messenger":truthy(&cfg.messenger), "has_mail":!cfg.mail.is_null(),
        "has_carddav":!cfg.carddav.is_null(),"has_calendar":!cfg.calendar.is_null(), "has_listener":truthy(&cfg.listener),
        "desktop_mcp_relay":desktop_url(&cfg.mcp),
        "mcp_config":optional(&cfg.mcp, |mcp| json!({
            "type":mcp["type"], "auth":{"type":mcp["auth"].get("type").cloned().unwrap_or(json!("none"))},
        })),
        "calendar_config":optional(&cfg.calendar, |calendar| json!({"settings":{
            "source_kind":calendar["settings"].get("source_kind").cloned().unwrap_or(json!("")),
            "auth_type":calendar["settings"].get("auth_type").cloned().unwrap_or(json!("")),
        }})),
        "connection_schema":schema, "global_params":globals,
        "created_at":row.try_get::<&str,_>("created_at")?, "updated_at":row.try_get::<&str,_>("updated_at")?,
    });
    if code == "console" {
        option["embedded_ssh_enabled"] = json!(crate::app::console::embedded_enabled());
    }
    Ok(option)
}

const CHANNELS: &str = "MESSENGER_ENABLED_CHANNELS";

pub(super) async fn current_channels(pool: &PgPool) -> Result<Vec<String>, Error> {
    Ok(parse_channels(params::stored_value(pool, CHANNELS).await?))
}

pub(super) async fn configured_channels(db: &mut PgConnection) -> Result<Vec<String>, Error> {
    Ok(parse_channels(params::stored_value_in(db, CHANNELS).await?))
}

fn parse_channels(raw: Option<String>) -> Vec<String> {
    match raw {
        None => vec!["internal".into()],
        Some(raw) => serde_json::from_str::<Vec<Value>>(&raw)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect(),
    }
}

pub(super) async fn list(db: &mut PgConnection) -> Result<Vec<Value>, Error> {
    let channels = configured_channels(db).await?;
    query(sqlx::AssertSqlSafe(format!(
        "SELECT s.*, coalesce(c.total,0) AS connection_count
         FROM (SELECT {COLUMNS} FROM public.services) s
         LEFT JOIN (SELECT service_id,count(*) AS total FROM public.connections GROUP BY service_id) c
           ON c.service_id=s.id ORDER BY s.code"
    )))
        .fetch_all(db)
        .await?
        .iter()
        .map(|row| {
            let mut item = project(row, &channels)?.public;
            item["connection_count"] = json!(row.try_get::<i64, _>("connection_count")?);
            Ok(item)
        })
        .collect()
}

pub async fn detail(db: &mut PgConnection, id: i32) -> Result<Option<ServiceRead>, Error> {
    let Some(row) = query(sqlx::AssertSqlSafe(format!("SELECT {COLUMNS} FROM public.services WHERE id=$1")))
        .bind(id)
        .fetch_optional(&mut *db)
        .await?
    else {
        return Ok(None);
    };
    let channels = configured_channels(db).await?;
    project(&row, &channels).map(Some)
}

pub async fn globals(db: &mut PgConnection, id: i32) -> Result<Option<Value>, Error> {
    Ok(connection_configuration(db, id).await?.map(|config| {
        json!({"service_id":id, "params":global_params(&config.schema, &config.globals)})
    }))
}

pub(crate) fn effective_parameter_schema(row: &PgRow) -> Result<Value, Error> {
    let cfg = Configuration::read(row)?;
    cfg.schema(row.try_get("code")?, &field(row, "connection_schema")?)
}

/// Return only the names declared as passwords after protocol normalization.
/// This reads no global parameter values and never opens a provider.
pub async fn connection_password_fields(
    db: &mut PgConnection,
    services: &[i32],
) -> Result<BTreeMap<i32, Vec<String>>, Error> {
    let rows = query(sqlx::AssertSqlSafe(format!(
        "SELECT id, {CONNECTION_COLUMNS} FROM public.services WHERE id=ANY($1)"
    )))
    .bind(services)
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|row| {
            let schema = effective_parameter_schema(row)?;
            let names = schema["params"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, param)| param["type"] == "password")
                .map(|(name, _)| name.clone())
                .collect();
            Ok((row.try_get("id")?, names))
        })
        .collect()
}

/// Historical local settings also contain sealed credentials outside their
/// current declarations. Recognize them without decrypting them.
pub fn is_sealed_connection_value(value: &str) -> bool {
    sealed_value(value)
}

pub(crate) struct ConnectionConfiguration {
    pub(crate) code: String,
    pub(crate) can_disable: bool,
    pub(crate) schema: Value,
    pub(crate) globals: Value,
    pub(crate) calendar: Value,
    pub(crate) mail: Value,
    /// Mail shares the Service URI namespace with a separate file provider.
    pub(crate) multiple: bool,
}

pub(crate) fn configuration_from_row(row: &PgRow) -> Result<ConnectionConfiguration, Error> {
    Configuration::read(row)?.connection(row)
}

pub(super) struct LockedConfiguration {
    pub id: i32,
    pub external: bool,
    pub executable: bool,
    pub config: ConnectionConfiguration,
}

/// Keep the same Service version through target selection, policy inspection
/// and output redaction, including delegated administration of inactive accounts.
pub(super) async fn lock_configuration(
    db: &mut PgConnection,
    code: &str,
) -> Result<Option<LockedConfiguration>, Error> {
    let Some(row) = query(sqlx::AssertSqlSafe(format!(
        "SELECT id, {CONNECTION_COLUMNS}, can_disable, global_params
         FROM public.services WHERE code=$1 FOR SHARE"
    )))
    .bind(code)
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let cfg = Configuration::read(&row)?;
    Ok(Some(LockedConfiguration {
        id: row.try_get("id")?,
        external: cfg.mcp.is_object(),
        executable: cfg.mcp["type"] == "stdio",
        config: cfg.connection(&row)?,
    }))
}

pub(crate) async fn connection_configuration(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<ConnectionConfiguration>, Error> {
    configuration_by_id(db, id, false).await
}

/// Writers acquire the Service policy advisory lock first. Fetch the row
/// and normalized schema in the same statement that obtains the row lock.
pub(crate) async fn lock_connection_configuration(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<ConnectionConfiguration>, Error> {
    configuration_by_id(db, id, true).await
}

pub(crate) async fn lock_mutability(db: &mut PgConnection, id: i32) -> Result<Option<bool>, Error> {
    sqlx::query_scalar("SELECT can_disable FROM public.services WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(db)
        .await
}

async fn configuration_by_id(
    db: &mut PgConnection,
    id: i32,
    write: bool,
) -> Result<Option<ConnectionConfiguration>, Error> {
    let lock = if write { " FOR UPDATE" } else { "" };
    query(sqlx::AssertSqlSafe(format!(
        "SELECT {CONNECTION_COLUMNS}, can_disable, global_params FROM public.services WHERE id=$1{lock}"
    )))
        .bind(id)
        .fetch_optional(db)
        .await?
        .as_ref()
        .map(configuration_from_row)
        .transpose()
}

/// Load historic Messenger mappings for the scoped services in one snapshot.
pub(crate) async fn messenger_configurations(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<HashMap<i32, (Value, ConnectionConfiguration)>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    query(sqlx::AssertSqlSafe(format!(
        "SELECT id, {CONNECTION_COLUMNS}, can_disable, global_params
         FROM public.services WHERE id=ANY($1)"
    )))
    .bind(ids)
    .fetch_all(db)
    .await?
    .iter()
    .map(|row| {
        let cfg = Configuration::read(row)?;
        let messenger = cfg.messenger.clone();
        Ok((row.try_get("id")?, (messenger, cfg.connection(row)?)))
    })
    .collect()
}

/// Read channel enablement and the selected encrypted credential in one
/// live snapshot. A missing Service never falls back to the instance secret.
pub(crate) async fn whatsapp_credential<'e>(
    db: impl sqlx::PgExecutor<'e>,
    service_id: Option<i64>,
    param: &str,
    field: &str,
) -> Result<(Option<String>, Option<String>, Option<String>), Error> {
    if !matches!(
        (param, field),
        ("MESSENGER_WHATSAPP_APP_SECRET", "app_secret")
            | ("MESSENGER_WHATSAPP_VERIFY_TOKEN", "verify_token")
    ) {
        return Err(invalid(""));
    }
    sqlx::query_as(
        "SELECT (SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS'),
                s.messenger_config->>'service',
                CASE WHEN $1::bigint IS NULL THEN (SELECT value FROM public.params WHERE name=$2)
                WHEN jsonb_typeof(s.messenger_config->'settings'->$3::text)='string'
                    THEN s.messenger_config->'settings'->>$3::text
                END
         FROM (SELECT 1) AS singleton LEFT JOIN public.services s ON s.id=$1",
    )
    .bind(service_id)
    .bind(param)
    .bind(field)
    .fetch_one(db)
    .await
}

/// Authorization material for a Mail-only service. Mixed protocols may
/// contribute their own runtime secrets and require a separate projection.
#[cfg(test)]
pub(crate) async fn mail_consent_tool(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<Value>, Error> {
    let Some(row) = query(sqlx::AssertSqlSafe(format!(
        "SELECT {CONNECTION_COLUMNS}, can_disable, global_params, work_config
         FROM public.services WHERE id=$1"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    Ok(mail_configuration_from_row(&row, true)?.1)
}

/// Resolve the same protocol and parameter declarations for the authorized
/// Mail operation and its optional consent document. No account data is retained.
pub(crate) fn mail_configuration_from_row(
    row: &PgRow,
    with_consent: bool,
) -> Result<(ConnectionConfiguration, Option<Value>), Error> {
    let cfg = Configuration::read(row)?;
    let code = row.try_get::<String, _>("code")?;
    let schema = cfg.schema(&code, &field(row, "connection_schema")?)?;
    let consent = if with_consent {
        consent_tool(row, &cfg, &schema)?
    } else {
        None
    };
    Ok((cfg.with_schema(row, code, schema)?, consent))
}

fn consent_tool(row: &PgRow, cfg: &Configuration, schema: &Value) -> Result<Option<Value>, Error> {
    if !cfg.mail.is_object()
        || [
            &cfg.mcp,
            &cfg.rest,
            &cfg.listener,
            &cfg.calendar,
            &cfg.carddav,
        ]
        .iter()
        .any(|v| truthy(v))
        || truthy(&field(row, "work_config")?)
        || [&cfg.files, &cfg.messenger]
            .iter()
            .any(|v| truthy(v) && v["service"] != "mail")
    {
        return Ok(None);
    }
    let file = rest_catalogue::merge_defaults(
        json!({"service":"mail","base_url":"","param_map":{}}),
        &cfg.files,
    );
    let messenger = rest_catalogue::merge_defaults(
        json!({"service":"mail","settings":{},"param_map":{}}),
        &cfg.messenger,
    );
    Ok(Some(json!({
        "code":row.try_get::<String,_>("code")?, "can_disable":row.try_get::<bool,_>("can_disable")?,
        "mcp":null,"rest":null,"listener":null,"calendar":null,"work":null,
        "file_share":file,"messenger":messenger,"mail":protocol_config(&cfg.mail),
        "connection":schema,
        "has_api":false,"has_mail":true,"has_calendar":false
    })))
}
