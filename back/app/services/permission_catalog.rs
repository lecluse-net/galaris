//! Read-only permission inventory. The software policy, overrides, and active
//! availability are separate projections. None of them authorizes dispatch.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    function_policy::State,
    management_read::{
        configured_channels, effective_parameter_schema, field, global_params,
        is_sealed_connection_value,
    },
    protocol_catalogue::truthy,
};

pub const READ_PRIVILEGES: &[&str] = &[
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];

const SCOPE: &str = "services.management_scope";
const SAFE_PARAMETERS: &[&str] = &[
    "public_access_mode",
    "allow_local_network",
    "network_filter_mode",
    "network_filter",
    "permission_methods",
];

#[derive(Deserialize)]
struct Metadata {
    families: BTreeMap<String, BTreeMap<String, Definition>>,
    drivers: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Deserialize)]
struct Definition {
    description: String,
    default: State,
    requires: Vec<String>,
}

fn metadata() -> &'static Metadata {
    static SOURCE: OnceLock<Metadata> = OnceLock::new();
    SOURCE.get_or_init(|| {
        serde_json::from_str(include_str!("native_permission_catalog.json"))
            .expect("generated Service permission metadata")
    })
}

pub(super) fn registered_tool_default(service: &str, name: &str) -> Option<State> {
    Some(metadata().families.get(service)?.get(name)?.default)
}

fn invalid() -> Error {
    Error::Protocol("Invalid persisted agent Service permission catalogue".into())
}

async fn driver_capabilities(db: &mut PgConnection, agent: i32) -> Result<BTreeSet<String>, Error> {
    let row = query("SELECT g.agent_driver,a.provider_code AS bridge, h.provider_code AS provider,h.driver_code,
            a.id IS NOT NULL AS assigned, a.harness_id IS NOT NULL AS has_harness,
            a.harness_id IS NOT DISTINCT FROM g.task_harness_id AS matching,
            a.provider_metadata->'target_internal' AS target_internal
          FROM public.agents g LEFT JOIN public.agent_harnesses a ON a.agent_id=g.id
          LEFT JOIN public.harnesses h ON h.id=a.harness_id AND h.deleted_at IS NULL
          WHERE g.id=$1 AND g.deleted_at IS NULL")
        .bind(agent).fetch_one(&mut *db).await?;
    let driver = row
        .try_get::<Option<&str>, _>("agent_driver")?
        .unwrap_or("internal")
        .trim()
        .to_ascii_lowercase();
    let mut capabilities = metadata().drivers.get(&driver).ok_or_else(invalid)?.clone();
    let target: Option<Value> = row.try_get("target_internal")?;
    let provider = if !row.try_get::<bool, _>("assigned")? || target.as_ref().is_some_and(truthy) {
        driver.as_str()
    } else if row.try_get::<bool, _>("has_harness")? {
        if !row.try_get::<bool, _>("matching")? {
            return Err(invalid());
        }
        let provider = row
            .try_get::<Option<&str>, _>("provider")?
            .ok_or_else(invalid)?;
        if row.try_get::<Option<&str>, _>("driver_code")? == Some(driver.as_str()) {
            provider
        } else {
            &driver
        }
    } else {
        // The configured bridge providers use the corresponding driver code.
        // If a Conversation uses a different driver, its policy is independent.
        let bridge = row
            .try_get::<Option<&str>, _>("bridge")?
            .ok_or_else(invalid)?;
        if !matches!(bridge, "codex" | "deepseek_harness" | "hermes") {
            return Err(invalid());
        }
        if bridge == driver { bridge } else { &driver }
    };
    let disabled: Option<Value> = query_scalar(
        "SELECT policy->'disabled_capabilities'
            FROM public.harness_execution_configurations WHERE provider_code=$1",
    )
    .bind(provider)
    .fetch_optional(db)
    .await?
    .flatten();
    if let Some(disabled) = disabled {
        let disabled: Vec<String> = serde_json::from_value(disabled).map_err(|_| invalid())?;
        for capability in disabled {
            capabilities.remove(&capability);
        }
    }
    if !capabilities.contains("execute") {
        capabilities.clear();
    }
    // ToolExposureProfile exposes only these three capability flags.
    capabilities.retain(|capability| {
        matches!(
            capability.as_str(),
            "voice_calling" | "file_tools" | "console_execution"
        )
    });
    Ok(capabilities)
}

fn state(raw: Option<&str>, enabled: Option<bool>) -> Result<Option<State>, Error> {
    match (raw, enabled) {
        (Some("ask"), _) => Ok(Some(State::Ask)),
        (Some("enabled"), _) | (None, Some(true)) => Ok(Some(State::Enabled)),
        (Some("disabled"), _) | (None, Some(false)) => Ok(Some(State::Disabled)),
        (None, None) => Ok(None),
        (Some(_), _) => Err(invalid()),
    }
}

fn plain(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|value| !is_sealed_connection_value(value))
}

fn scope_fields(schema: &Value, locals: &Value, active: bool) -> Value {
    let scope = &schema["params"][SCOPE];
    if scope["type"] == "password"
        || !scope["options"]
            .as_array()
            .is_some_and(|options| !options.is_empty())
    {
        return Value::Null;
    }
    let configured = plain(&locals[SCOPE]);
    let default = scope["default"].as_str().unwrap_or_default();
    json!({"value": if active { configured.unwrap_or(default) } else { "usage" },
        "configured":configured,"default":default,"options":scope["options"],
        "description":scope["description"].as_str().unwrap_or_default()})
}

fn parameters(
    schema: &Value,
    globals: &Value,
    locals: &Value,
    management: &Value,
) -> (Value, Value) {
    let (mut values, mut sources) = (json!({}), json!({}));
    if !management.is_null() {
        values[SCOPE] = management["value"].clone();
        sources[SCOPE] = json!(if management["configured"].is_null() {
            "software"
        } else {
            "connection"
        });
    }
    for &name in SAFE_PARAMETERS {
        let definition = &schema["params"][name];
        if definition["type"] == "password" {
            continue;
        }
        let local = plain(&locals[name]).filter(|value| !value.is_empty());
        let global = &globals[name];
        let configured = global["configured"] == true;
        let forced = configured && global["forced"] == true;
        let (value, source) = if forced {
            (plain(&global["value"]), "tool")
        } else if local.is_some() {
            (local, "connection")
        } else if configured {
            (plain(&global["value"]), "tool")
        } else if !definition.is_null() {
            (
                plain(&definition["default"]).filter(|value| !value.is_empty()),
                "software",
            )
        } else {
            continue;
        };
        values[name] = json!(value);
        sources[name] = json!(source);
    }
    (values, sources)
}

fn families<'a>(
    row: &'a PgRow,
    channels: &[String],
    messenger: &'a Value,
) -> Result<BTreeSet<&'a str>, Error> {
    let code: &str = row.try_get("code")?;
    let mut families = BTreeSet::new();
    if !matches!(code, "messenger" | "mail" | "rest") {
        families.insert(code);
    }
    if !field(row, "rest_config")?.is_null() {
        families.insert("rest");
    }
    if !field(row, "mail_config")?.is_null() {
        families.insert("mail");
    }
    if code == "calendar" || !field(row, "calendar_config")?.is_null() {
        families.insert("calendar");
    }
    let kind = messenger["service"].as_str().unwrap_or_default();
    if kind == "mail"
        || (matches!(
            kind,
            "internal" | "matrix" | "nextcloud_talk" | "one_bot" | "telegram" | "whatsapp"
        ) && channels.iter().any(|channel| channel == kind))
    {
        families.insert("messenger");
    }
    Ok(families)
}

/// Software metadata for Connection administration, never an execution grant.
pub struct IntegratedTool {
    pub name: &'static str,
    pub description: &'static str,
    pub default_state: State,
    pub conversation_enabled: bool,
}

/// The local scope is limited to software-integrated Services with no external
/// protocol. Chat may include the registered internal Messenger family. The
/// query loads only that classification, never saved credential-bearing fields.
pub async fn integrated_connection_tools(
    db: &mut PgConnection,
    service_id: i32,
) -> Result<Option<Vec<IntegratedTool>>, Error> {
    let row = query(
        "SELECT code, NULL::jsonb AS rest_config, NULL::jsonb AS mail_config,
            NULL::jsonb AS calendar_config, CASE WHEN messenger_config->>'service'='internal'
                THEN jsonb_build_object('service','internal') END AS messenger_config
         FROM public.services WHERE id=$1
           AND nullif(mcp_config,'null'::jsonb) IS NULL
           AND nullif(rest_config,'null'::jsonb) IS NULL
           AND nullif(file_share_config,'null'::jsonb) IS NULL
           AND nullif(mail_config,'null'::jsonb) IS NULL
           AND nullif(calendar_config,'null'::jsonb) IS NULL
           AND nullif(listener_config,'null'::jsonb) IS NULL
           AND (nullif(messenger_config,'null'::jsonb) IS NULL
                OR (code='chat' AND messenger_config->>'service'='internal'))",
    )
    .bind(service_id)
    .fetch_optional(&mut *db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let code: &str = row.try_get("code")?;
    if !crate::rest_catalogue::integrated(code) {
        return Ok(None);
    }
    let messenger = field(&row, "messenger_config")?;
    let channels = if messenger.is_null() { Vec::new() } else { configured_channels(db).await? };
    let conversation = crate::conversation_catalog::builtins().get(code);
    let mut tools = BTreeMap::new();
    for owner in families(&row, &channels, &messenger)? {
        for (name, definition) in metadata().families.get(owner).into_iter().flatten() {
            tools.insert(name, IntegratedTool {
                name,
                description: &definition.description,
                default_state: definition.default,
                conversation_enabled: conversation.is_some_and(|allowed| allowed.contains(name)),
            });
        }
    }
    Ok((!tools.is_empty()).then(|| tools.into_values().collect()))
}

struct Rule {
    local: Option<State>,
    global: Option<State>,
}

/// Same connection and policy snapshot as the HTTP ownership check. MCP
/// inventory without a qualified live discovery is explicitly unavailable;
/// the committed local/global decisions remain visible and editable elsewhere.
pub async fn read(
    db: &mut PgConnection,
    agent: i32,
    selected_connection: Option<i64>,
) -> Result<Value, Error> {
    let capabilities = driver_capabilities(db, agent).await?;
    let channels = configured_channels(db).await?;
    let rows = query("WITH selected AS (
            SELECT DISTINCT ON (service_id) id,service_id,active FROM public.connections
            WHERE agent_id=$1 ORDER BY service_id,id DESC
          ) SELECT c.id AS connection_id,c.active,s.id,s.code,s.label,s.description,s.can_disable,
            s.connection_schema,s.global_params,s.mcp_config,s.rest_config,s.mail_config,s.calendar_config,
            s.file_share_config,s.messenger_config,s.listener_config,
            coalesce((SELECT jsonb_object_agg(p.param_name,p.param_value) FROM public.connection_params p
                     WHERE p.connection_id=c.id AND p.param_name=ANY($3::text[])), '{}'::jsonb) AS parameters
          FROM selected c JOIN public.services s ON s.id=c.service_id
          WHERE $2::bigint IS NULL OR c.id=$2 ORDER BY s.code")
        .bind(agent).bind(selected_connection)
        .bind(SAFE_PARAMETERS.iter().copied().chain([SCOPE,"voice.auto_answer","chat.channel_enabled"]).collect::<Vec<_>>())
        .fetch_all(&mut *db).await?;
    let service_ids = rows
        .iter()
        .map(|row| row.try_get::<i32, _>("id"))
        .collect::<Result<Vec<_>, _>>()?;
    let connection_ids = rows
        .iter()
        .map(|row| row.try_get::<i32, _>("connection_id"))
        .collect::<Result<Vec<_>, _>>()?;
    let rules = query("SELECT c.service_id,l.capability_kind,l.function_name,l.state,l.enabled,true AS local
           FROM public.connection_function_state l JOIN public.connections c ON c.id=l.connection_id
           WHERE l.connection_id=ANY($1) AND l.capability_kind IN ('tool','prompt')
           UNION ALL SELECT g.service_id,g.capability_kind,g.function_name,g.state,g.enabled,false
           FROM public.service_function_state g WHERE g.service_id=ANY($2) AND g.capability_kind IN ('tool','prompt')")
        .bind(connection_ids).bind(service_ids).fetch_all(db).await?;
    let mut by_service: BTreeMap<i32, BTreeMap<(String, String), Rule>> = BTreeMap::new();
    for row in &rules {
        let service = by_service.entry(row.try_get("service_id")?).or_default();
        let rule = service
            .entry((
                row.try_get("capability_kind")?,
                row.try_get("function_name")?,
            ))
            .or_insert(Rule {
                local: None,
                global: None,
            });
        let value = state(row.try_get("state")?, row.try_get("enabled")?)?;
        if row.try_get("local")? {
            rule.local = value;
        } else {
            rule.global = value;
        }
    }

    let (mut connections, mut functions, mut unavailable) = (Vec::new(), Vec::new(), Vec::new());
    for row in &rows {
        let id: i32 = row.try_get("id")?;
        let connection: i32 = row.try_get("connection_id")?;
        let code: &str = row.try_get("code")?;
        let label: &str = row.try_get("label")?;
        let active: bool = row.try_get("active")?;
        let schema = effective_parameter_schema(row)?;
        let configured_globals = field(row, "global_params")?;
        let globals = global_params(&schema, &configured_globals);
        let locals = field(row, "parameters")?;
        let management = scope_fields(&schema, &locals, active);
        let (values, sources) = parameters(&schema, &globals, &locals, &management);
        connections.push(json!({"service_id":id,"service_code":code,"service_label":label,
            "description":row.try_get::<Option<&str>,_>("description")?.unwrap_or_default(),
            "connection_id":connection,"active":active,"can_disable":row.try_get::<bool,_>("can_disable")?,
            "parameters":values,"parameter_sources":sources,"management_scope":management,
            "voice_auto_answer":(code == "chat").then(|| plain(&locals["voice.auto_answer"]) == Some("true"))}));

        let messenger = field(row, "messenger_config")?;
        let owners = families(row, &channels, &messenger)?;
        let mut definitions = BTreeMap::<(String, String), Option<(&Definition, &str)>>::new();
        for owner in &owners {
            for (name, definition) in metadata().families.get(*owner).into_iter().flatten() {
                definitions.insert(("tool".into(), name.clone()), Some((definition, *owner)));
            }
        }
        let saved = by_service.get(&id);
        for key in saved.into_iter().flat_map(BTreeMap::keys) {
            definitions.entry(key.clone()).or_default();
        }
        if !field(row, "mcp_config")?.is_null() {
            unavailable.push(label);
        }
        let original_schema = field(row, "connection_schema")?;
        let chat_channel = (active && code == "chat")
            .then(|| {
                let entry = &configured_globals["chat.channel_enabled"];
                let global = plain(&entry["value"]).filter(|value| !value.is_empty());
                let resolved = if global.is_some() && truthy(&entry["forced"]) {
                    global
                } else {
                    plain(&locals["chat.channel_enabled"])
                        .filter(|value| !value.is_empty())
                        .or(global)
                        .or_else(|| {
                            plain(&original_schema["params"]["chat.channel_enabled"]["default"])
                                .filter(|value| !value.is_empty())
                        })
                };
                resolved.is_none_or(|value| value.eq_ignore_ascii_case("true") || value == "1")
            })
            .unwrap_or(false);
        for ((kind, name), definition) in definitions {
            let rule = saved.and_then(|rules| rules.get(&(kind.clone(), name.clone())));
            let local = rule.and_then(|rule| rule.local);
            let global = rule.and_then(|rule| rule.global);
            let fallback = definition.map_or(State::Enabled, |(definition, _)| definition.default);
            let effective = local.or(global).unwrap_or(fallback);
            let available = definition
                .is_some_and(|(_, owner)| owner != "messenger" || code != "chat" || chat_channel);
            let supported = definition.is_none_or(|(definition, _)| {
                definition
                    .requires
                    .iter()
                    .all(|cap| capabilities.contains(cap))
            });
            let active = active && supported && (definition.is_none() || available);
            functions.push(json!({"id":format!("{id}:{kind}:{name}"),"service_id":id,"service_label":label,
                "connection_id":connection,"name":name,"description":definition.map_or("",|(definition,_)|definition.description.as_str()),
                "capability_kind":kind,"connection_state":local.map_or("default",State::label),
                "global_state":global.map_or("default",State::label),"default_state":fallback.label(),
                "policy_state":effective.label(),"effective_state":if active{effective.label()}else{"disabled"},
                "policy_source":if local.is_some(){"connection"}else if global.is_some(){"tool"}else{"software"},
                "available":available,"runtime_supported":supported}));
        }
    }
    Ok(
        json!({"connections":connections,"capabilities":functions,"unavailable_catalogs":unavailable}),
    )
}
