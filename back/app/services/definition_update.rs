//! Validate and persist editable Service definitions and write-only values.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};
use sqlx::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};

use crate::{app::connection::parameters::is_local_scope, core::crypto::Encryption};

use super::catalog_validation as validation;
use super::parameter_schema::{ParameterSources, effective_schema};
use super::{configuration_fields as fields, management_read as read, protocol_catalogue};

mod auth;

// A title update is part of the write, never a public administration event.
pub(crate) static RECONCILE_TITLES: std::sync::OnceLock<
    for<'a> fn(&'a mut PgConnection, i32) -> crate::core::events::Reply<'a, Result<(), Error>>,
> = std::sync::OnceLock::new();

pub(super) const CONFIG: &[(&str, &str, &[&str])] = &[
    ("mcp", "mcp_config", &["http", "sse", "stdio"]),
    ("api", "rest_config", &["rest"]),
    (
        "file_share",
        "file_share_config",
        crate::modules::FILE_PROTOCOLS,
    ),
    (
        "messenger",
        "messenger_config",
        &[
            "matrix",
            #[cfg(room_polling)]
            env!("ROOM_PROTOCOL"),
            "one_bot",
            "telegram",
            "whatsapp",
        ],
    ),
    ("listener", "listener_config", &["webhook"]),
    ("mail", "mail_config", &["imap_smtp"]),
    ("calendar", "calendar_config", &["caldav"]),
    ("contact", "carddav_config", &["carddav"]),
];
const SCHEMA_CHANGES: &[&str] = &[
    "connection_schema",
    "mcp_config",
    "rest_config",
    "file_share_config",
    "messenger_config",
    "mail_config",
    "calendar_config",
    "carddav_config",
];
const FIELDS: &[&str] = &[
    "label",
    "description",
    "icon",
    "catalog",
    "capabilities",
    "connection_schema",
    "work_config",
    "expected_mcp_auth_type",
    "mcp_config",
    "rest_config",
    "file_share_config",
    "messenger_config",
    "listener_config",
    "mail_config",
    "calendar_config",
    "carddav_config",
];
const SECRET_MASK: &str = "********";

pub enum Rejection {
    ReadOnly,
    AlreadyExists,
    AuthConfirmation,
    PasswordDefaults(String),
    MissingSecret(String),
    Invalid(String),
    EncryptionUnavailable,
}

pub enum Outcome {
    Updated {
        definition: Value,
        changed: bool,
    },
    Rejected(Rejection),
}

fn bad(reason: impl Into<String>) -> Rejection {
    Rejection::Invalid(reason.into())
}

pub(super) fn normalize(request: Value) -> Result<Map<String, Value>, Rejection> {
    let Value::Object(request) = request else {
        return Err(bad("Invalid Service definition"));
    };
    let mut updates: Map<_, _> = request
        .into_iter()
        .filter(|(field, _)| FIELDS.contains(&field.as_str()))
        .collect();
    let mut validation_input: Map<_, _> = updates
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| (key.to_owned(), value.clone()))
        .collect();
    validation_input.entry("label").or_insert(json!("Service"));
    validation_input.insert("code".into(), json!("local-service"));
    validation::validate(&Value::Object(validation_input)).map_err(bad)?;
    for (field, normalize) in [
        (
            "catalog",
            fields::metadata as fn(&Value) -> Result<Value, &'static str>,
        ),
        ("connection_schema", fields::connection_schema),
        ("mcp_config", fields::mcp),
        ("rest_config", fields::rest),
    ] {
        if let Some(value) = updates.get_mut(field).filter(|value| !value.is_null()) {
            *value = normalize(value).map_err(bad)?;
        }
    }
    for (field, default) in [
        (
            "icon",
            json!({"data":null,"media_type":null,"encoding":null}),
        ),
        (
            "listener_config",
            json!({"url":null,"connection_key":null,"token":null}),
        ),
        ("work_config", json!({"label":null,"objective":null})),
        (
            "messenger_config",
            json!({"service":"", "settings":{}, "param_map":{}}),
        ),
        (
            "file_share_config",
            json!({"service":null,"base_url":null,"param_map":{}}),
        ),
    ] {
        if let Some(value) = updates.get_mut(field).filter(|value| !value.is_null()) {
            *value = fields::merge_defaults(default, value);
        }
    }
    if updates
        .get("label")
        .and_then(Value::as_str)
        .is_some_and(|label| label.chars().count() > 255)
    {
        return Err(bad("Invalid Service label length"));
    }
    if updates.get("expected_mcp_auth_type").is_some_and(|value| {
        !value.is_null()
            && !matches!(
                value.as_str(),
                Some("none" | "bearer" | "header" | "basic" | "oauth")
            )
    }) {
        return Err(bad("Invalid expected MCP authentication type"));
    }
    Ok(updates)
}

fn config_selection(kind: &str, protocols: &[&str], config: &Value) -> Option<String> {
    if config.is_null() {
        return None;
    }
    let protocol = match kind {
        "mcp" => config["type"].as_str(),
        "file_share" | "messenger" => config["service"].as_str(),
        _ => protocols.first().copied(),
    }?;
    (!protocol.is_empty()).then(|| format!("{protocol}.{kind}"))
}

fn capability_kind(value: &str) -> &str {
    value.rsplit('.').next().unwrap_or(value)
}

fn inferred(record: &Map<String, Value>) -> Vec<String> {
    CONFIG
        .iter()
        .filter_map(|(kind, name, protocols)| {
            config_selection(kind, protocols, record.get(*name).unwrap_or(&Value::Null))
        })
        .collect()
}

fn select_configs(
    original: &Map<String, Value>,
    changes: &mut Map<String, Value>,
) -> Result<Map<String, Value>, Rejection> {
    let mut target: Map<_, _> = CONFIG
        .iter()
        .map(|(_, key, _)| {
            (
                (*key).to_owned(),
                changes.get(*key).unwrap_or(&original[*key]).clone(),
            )
        })
        .collect();
    let selected = match changes.get("capabilities").and_then(Value::as_array) {
        None => {
            let mut selected = inferred(&target);
            let concrete = inferred(original);
            let occupied: BTreeSet<_> = selected
                .iter()
                .map(|value| capability_kind(value).to_owned())
                .collect();
            if let Some(previous) = original["capabilities"].as_array() {
                selected.extend(
                    previous
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|value| {
                            !concrete.iter().any(|old| old == value)
                                && !occupied.contains(capability_kind(value))
                        })
                        .map(str::to_owned),
                );
            }
            selected
        }
        Some(declared) => {
            let declared: Vec<_> = declared
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .unwrap_or_default()
                        .trim_matches(|ch: char| {
                            ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
                        })
                        .to_owned()
                })
                .collect();
            let selections: BTreeMap<_, _> = declared
                .iter()
                .map(|value| (capability_kind(value), value.as_str()))
                .collect();
            for (kind, name, protocols) in CONFIG {
                let config = target.get_mut(*name).expect("all Service config fields");
                let Some(selection) = selections.get(kind) else {
                    *config = Value::Null;
                    continue;
                };
                if config.is_null() && matches!(*selection, "imap_smtp.mail" | "caldav.calendar") {
                    *config = json!({});
                }
                if let Some(actual) = config_selection(kind, protocols, config) {
                    if actual != *selection {
                        return Err(bad(format!(
                            "Configuration does not match selected capability {selection}"
                        )));
                    }
                } else if protocols
                    .iter()
                    .any(|protocol| format!("{protocol}.{kind}") == *selection)
                {
                    return Err(bad(format!(
                        "Configuration is required for selected capability {selection}"
                    )));
                }
            }
            declared
        }
    };
    changes.insert("capabilities".into(), json!(selected));
    for (_, key, _) in CONFIG {
        if target[*key] != *changes.get(*key).unwrap_or(&original[*key]) {
            changes.insert((*key).to_owned(), target[*key].clone());
        }
    }
    Ok(target)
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

fn protect_value(
    value: &str,
    previous: Option<&str>,
    field: &str,
    encryption: Option<&Encryption>,
) -> Result<String, Rejection> {
    let value = if value == SECRET_MASK {
        let value = previous.ok_or_else(|| Rejection::MissingSecret(field.to_owned()))?;
        if read::sealed_value(value) {
            return Ok(value.to_owned());
        }
        value
    } else {
        value
    };
    if value.is_empty() || connection_reference(value) {
        return Ok(value.to_owned());
    }
    let key = encryption.ok_or(Rejection::EncryptionUnavailable)?;
    Ok(if key.decrypt(value).is_ok() {
        value.to_owned()
    } else {
        key.encrypt(value)
    })
}

fn protect_token(
    config: &mut Value,
    previous: &Value,
    key: &str,
    field: &str,
    encryption: Option<&Encryption>,
) -> Result<(), Rejection> {
    let existing = previous[key].as_str();
    match config[key].as_str() {
        None if existing.is_some_and(|value| !value.is_empty()) => {
            config[key] = previous[key].clone();
        }
        Some("") => {
            config[key] = Value::Null;
        }
        Some(value) => {
            config[key] = json!(protect_value(value, existing, field, encryption)?);
        }
        None => (),
    }
    Ok(())
}

pub(super) fn protect_mcp(
    config: &mut Value,
    previous: &Value,
    encryption: Option<&Encryption>,
) -> Result<(), Rejection> {
    protect_token(
        &mut config["auth"],
        &previous["auth"],
        "token_static",
        "mcp_config.auth.token_static",
        encryption,
    )?;
    for field in ["headers", "env"] {
        for (name, value) in config[field]
            .as_object_mut()
            .ok_or_else(|| bad("Invalid MCP settings"))?
        {
            let literal = value.as_str().ok_or_else(|| bad("Invalid MCP settings"))?;
            *value = json!(protect_value(
                literal,
                previous[field][name].as_str(),
                &format!("mcp_config.{field}.{name}"),
                encryption
            )?);
        }
    }
    config["auth_mode_explicit"] = json!(true);
    Ok(())
}

fn auth_mode(config: &Value) -> &str {
    config["auth"]["type"].as_str().unwrap_or("none")
}

fn messenger_binding(
    config: &mut Value,
    previous: &Value,
    schema: &Value,
    encryption: Option<&Encryption>,
) -> Result<(), Rejection> {
    let service = config["service"].as_str().unwrap_or_default().to_owned();
    let spec = crate::app::services::providers::messenger::bridge_definition(&service)
        .ok_or_else(|| bad(format!("Unknown Messenger bridge: {service}")))?;
    for (field, map) in [("settings", "settings"), ("params", "param_map")] {
        let definitions = spec[field]
            .as_array()
            .ok_or_else(|| bad("Invalid Messenger bridge"))?;
        for definition in definitions {
            let key = definition["key"]
                .as_str()
                .ok_or_else(|| bad("Invalid Messenger parameter"))?;
            let value = config[map][key].as_str().unwrap_or_default();
            if value.is_empty() {
                if definition["required"] == true {
                    return Err(bad(format!("Messenger bridge {service} requires {key}")));
                }
                continue;
            }
            if map == "param_map" {
                if schema["params"].get(value).is_none() {
                    return Err(bad(format!("Unknown connection parameter {value}")));
                }
            } else if definition["type"] == "password" {
                let old = (previous["service"] == service)
                    .then(|| previous[map][key].as_str())
                    .flatten();
                let protected = protect_value(
                    value,
                    old,
                    &format!("messenger_config.settings.{key}"),
                    encryption,
                )?;
                config[map][key] = json!(protected);
            }
        }
    }
    Ok(())
}

fn bridge_description(record: &Map<String, Value>) -> Result<String, Rejection> {
    let descriptions: Value = serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/bridge_descriptions.json")))
        .map_err(|_| bad("Invalid bridge descriptions"))?;
    let mut selected = Vec::new();
    for field in ["messenger_config", "file_share_config"] {
        let code = record[field]["service"].as_str().unwrap_or_default();
        let key = if code == "internal" { "chat" } else { code };
        if let Some(text) = descriptions[key].as_str()
            && !selected.contains(&text)
        {
            selected.push(text);
        }
    }
    Ok(selected.join("\n\n"))
}

fn rest_parameters(rest: &Value, schema: &Value) -> Result<(), Rejection> {
    if rest.is_null() {
        return Ok(());
    }
    let params = &schema["params"];
    let references = validation::rest_parameter_references(rest).map_err(bad)?;
    if let Some(name) = rest["base_url"]
        .as_str()
        .and_then(|url| url.strip_prefix("${connection:"))
        .and_then(|url| url.strip_suffix('}'))
        && params[name]["type"] == "password"
    {
        return Err(bad("The REST base URL parameter cannot be secret"));
    }
    if references
        .iter()
        .any(|name| name.is_empty() || params.get(name).is_none())
    {
        return Err(bad(
            "REST configuration must reference declared connection parameters",
        ));
    }
    let auth = &rest["auth"];
    let credential = match auth["type"].as_str().unwrap_or("none") {
        "none" => None,
        "basic" => Some(auth["password_param"].as_str().unwrap_or("password")),
        _ => Some(auth["param"].as_str().unwrap_or("api_token")),
    };
    if credential.is_some_and(|name| params[name]["type"] != "password") {
        return Err(bad(
            "REST authentication parameters must use the password type",
        ));
    }
    Ok(())
}

fn plan(
    code: &str,
    original: &Map<String, Value>,
    mut changes: Map<String, Value>,
    encryption: Option<&Encryption>,
    retire: &mut Option<Vec<String>>,
) -> Result<Map<String, Value>, Rejection> {
    let mut configurations = select_configs(original, &mut changes)?;
    let old_mcp = &original["mcp_config"];
    let new_mcp = &configurations["mcp_config"];
    let from = auth_mode(old_mcp);
    let auth_changed = !old_mcp.is_null() && from != auth_mode(new_mcp);
    let expected = changes.remove("expected_mcp_auth_type");
    let expected = expected.as_ref().and_then(Value::as_str);
    if (auth_changed || expected.is_some()) && expected != Some(from) {
        return Err(Rejection::AuthConfirmation);
    }
    if auth_changed {
        let names = auth::replace(old_mcp, &mut configurations)?;
        changes.insert("mcp_config".into(), configurations["mcp_config"].clone());
        *retire = Some(names.into_iter().collect());
    }
    let normalized_code = code.trim();
    if normalized_code.is_empty() {
        return Err(bad("A Tool code is required."));
    }
    if fields::reserved_external_code(&normalized_code.to_lowercase()) {
        return Err(bad(format!(
            "Tool code '{normalized_code}' is reserved by Galaris."
        )));
    }
    if ["file_share_config", "mail_config", "messenger_config"]
        .iter()
        .any(|field| !configurations[*field].is_null())
        && !fields::external_file_code(normalized_code)
    {
        return Err(bad(
            "A resource-capable Service requires a lower-case resource namespace",
        ));
    }

    let previous_schema = &original["connection_schema"];
    let supplied_schema = changes.get("connection_schema");
    let declared = supplied_schema
        .filter(|schema| !schema.is_null())
        .unwrap_or(previous_schema);
    rest_parameters(&configurations["rest_config"], declared)?;
    let dav = &configurations["carddav_config"];
    if !dav.is_null() {
        let map = &dav["param_map"];
        let settings = &dav["settings"];
        if dav.as_object().is_none_or(|o| {
            o.keys()
                .any(|k| !matches!(k.as_str(), "settings" | "param_map"))
        }) || settings.as_object().is_none_or(|o| o.len() != 1)
            || settings["base_url"].as_str().is_none_or(|s| {
                !s.is_empty()
                    && !url::Url::parse(s).is_ok_and(|u| {
                        u.scheme() == "https"
                            && u.username().is_empty()
                            && u.password().is_none()
                            && u.query().is_none()
                            && u.fragment().is_none()
                    })
            })
            || map.as_object().is_none_or(|o| {
                o.keys()
                    .any(|k| !matches!(k.as_str(), "login" | "password" | "address_book"))
            })
            || map.get("address_book").is_some_and(|v| {
                v.as_str()
                    .is_none_or(|name| declared["params"][name]["type"] != "password")
            })
            || ![("login", "string"), ("password", "password")]
                .iter()
                .all(|(role, kind)| {
                    map[*role]
                        .as_str()
                        .is_some_and(|name| declared["params"][name]["type"] == *kind)
                })
        {
            return Err(bad(
                "CardDAV requires a collection URL and mapped login and password",
            ));
        }
    }
    if supplied_schema.is_some_and(Value::is_null) {
        rest_parameters(&configurations["rest_config"], &Value::Null)?;
    }
    if let Some(schema) = supplied_schema.and_then(|schema| schema["params"].as_object()) {
        let mut forbidden: Vec<_> = schema
            .iter()
            .filter(|(_, definition)| {
                definition["type"] == "password"
                    && protocol_catalogue::truthy(&definition["default"])
            })
            .map(|(name, _)| name.as_str())
            .collect();
        forbidden.sort_unstable();
        if !forbidden.is_empty() {
            return Err(Rejection::PasswordDefaults(forbidden.join(", ")));
        }
    }

    for field in ["mcp_config", "listener_config"] {
        if let Some(config) = changes.get_mut(field).filter(|config| !config.is_null()) {
            if field == "mcp_config" {
                protect_mcp(config, old_mcp, encryption)?
            } else {
                protect_token(
                    config,
                    &original[field],
                    "token",
                    "listener_config.token",
                    encryption,
                )?
            }
            configurations.insert(field.into(), config.clone());
        }
    }
    if SCHEMA_CHANGES
        .iter()
        .any(|field| changes.contains_key(*field))
    {
        let source = protocol_catalogue::catalogue()
            .map_err(|_| bad("Invalid protocol parameter catalogue"))?;
        let mut schema = Value::Object(
            effective_schema(
                &ParameterSources {
                    code,
                    schema: changes.get("connection_schema").unwrap_or(previous_schema),
                    mcp: &configurations["mcp_config"],
                    rest: &configurations["rest_config"],
                    files: &configurations["file_share_config"],
                    messenger: &configurations["messenger_config"],
                    listener: &configurations["listener_config"],
                    mail: &configurations["mail_config"],
                    calendar: &configurations["calendar_config"],
                },
                source,
            )
            .map_err(bad)?,
        );
        if let Some(config) = changes.get_mut("messenger_config").filter(|c| !c.is_null()) {
            messenger_binding(config, &original["messenger_config"], &schema, encryption)?;
        } else if !configurations["messenger_config"].is_null() {
            messenger_binding(
                &mut configurations["messenger_config"].clone(),
                &original["messenger_config"],
                &schema,
                encryption,
            )?;
        }
        let mut globals = original["global_params"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        globals.retain(|_, entry| entry.is_object());
        if let Some(retired) = retire.as_ref() {
            for name in retired {
                globals.remove(name);
                if let Some(parameters) = schema["params"].as_object_mut() {
                    parameters.remove(name);
                }
            }
        }
        if let Some(parameters) = schema["params"].as_object() {
            for (name, definition) in parameters {
                if is_local_scope(name) || globals.contains_key(name) {
                    continue;
                }
                let default = definition["default"]
                    .as_str()
                    .filter(|value| !value.is_empty());
                globals.insert(name.to_owned(), json!({"value":default,"forced":false}));
            }
        }
        changes.insert("connection_schema".into(), schema);
        changes.insert("global_params".into(), Value::Object(globals));
    }
    for text in ["label", "description"] {
        if changes.get(text).is_some_and(Value::is_null) {
            changes.remove(text);
        }
    }
    changes.retain(|key, value| original.get(key) != Some(&*value));
    Ok(changes)
}

/// A new definition has no installed accounts or credentials to retire.
pub async fn create_locked(
    tx: &mut Transaction<'_, Postgres>,
    request: Value,
    encryption: Option<&Encryption>,
) -> Result<Outcome, Error> {
    let result = (|| {
        validation::validate(&request).map_err(bad)?;
        let code = request["code"]
            .as_str()
            .ok_or_else(|| bad("A Service code is required"))?;
        if code.trim() != code
            || code.contains('\0')
            || code.chars().count() > 100
            || !read::can_edit_service(code, true)
        {
            return Err(bad("Invalid or reserved Service code"));
        }
        let mut original: Map<String, Value> = FIELDS
            .iter()
            .copied()
            .chain(["global_params"])
            .map(|name| (name.into(), Value::Null))
            .collect();
        original.insert("connection_schema".into(), json!({"params":{}}));
        original.insert("description".into(), json!(""));
        original.insert("global_params".into(), json!({}));
        let changes = plan(
            code,
            &original,
            normalize(request.clone())?,
            encryption,
            &mut None,
        )?;
        original.extend(changes);
        if original["description"]
            .as_str()
            .is_none_or(|value| value.trim().is_empty())
        {
            let description = bridge_description(&original)?;
            original.insert("description".into(), json!(description));
        }
        Ok((code.to_owned(), Value::Object(original)))
    })();
    let (code, record) = match result {
        Ok(record) => record,
        Err(error) => return Ok(Outcome::Rejected(error)),
    };
    let saved = query(sqlx::AssertSqlSafe(format!("INSERT INTO public.services
        (code,label,description,icon,catalog,capabilities,connection_schema,global_params,
         mcp_config,rest_config,listener_config,mail_config,carddav_config,calendar_config,work_config,file_share_config,messenger_config)
         VALUES($1,$2::jsonb->>'label',$2->>'description',NULLIF($2->'icon','null'::jsonb),NULLIF($2->'catalog','null'::jsonb),
                $2->'capabilities',$2->'connection_schema',$2->'global_params',
                NULLIF($2->'mcp_config','null'::jsonb),NULLIF($2->'rest_config','null'::jsonb),
                NULLIF($2->'listener_config','null'::jsonb),NULLIF($2->'mail_config','null'::jsonb),
                NULLIF($2->'carddav_config','null'::jsonb),NULLIF($2->'calendar_config','null'::jsonb),NULLIF($2->'work_config','null'::jsonb),
                NULLIF($2->'file_share_config','null'::jsonb),NULLIF($2->'messenger_config','null'::jsonb))
         ON CONFLICT(code) DO NOTHING RETURNING {}", read::COLUMNS)))
        .bind(code).bind(record).fetch_optional(&mut **tx).await?;
    let Some(row) = saved else {
        return Ok(Outcome::Rejected(Rejection::AlreadyExists));
    };
    let channels = read::configured_channels(tx).await?;
    let definition = read::project(&row, &channels)?.public;
    Ok(Outcome::Updated {
        definition,
        changed: true,
    })
}

/// A definition and its authentication mode must describe the very same
/// locked row. The importer can fill its confirmation field without reading
/// the definition again or making any secrets part of the HTTP projection.
pub(super) struct LockedDefinition(sqlx::postgres::PgRow);

pub(super) async fn lock_for_update(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<LockedDefinition>, Error> {
    crate::app::connection::capabilities::lock_service_policy_write(db, id).await?;
    let row = query(sqlx::AssertSqlSafe(format!(
        "SELECT {},coalesce(mcp_config #>> '{{auth,type}}','none') AS auth_mode
         FROM public.services WHERE id=$1 FOR UPDATE", read::COLUMNS,
    )))
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(LockedDefinition))
}

impl LockedDefinition {
    pub(super) fn import_mode(&self, code: &str) -> Result<Option<String>, Error> {
        if self.0.try_get::<&str, _>("code")? != code {
            return Ok(None);
        }
        self.0.try_get("auth_mode").map(Some)
    }

    pub(super) async fn write(
        self,
        tx: &mut Transaction<'_, Postgres>,
        request: Value,
        encryption: Option<&Encryption>,
    ) -> Result<Outcome, Error> {
        write_snapshot(tx, self.0, request, encryption).await
    }
}

/// Delegated edits already hold their row lock and approval proof.
pub async fn write_locked(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    request: Value,
    encryption: Option<&Encryption>,
) -> Result<Outcome, Error> {
    let row = query(sqlx::AssertSqlSafe(format!("SELECT {} FROM public.services WHERE id=$1", read::COLUMNS)))
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
    write_snapshot(tx, row, request, encryption).await
}

async fn write_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    row: sqlx::postgres::PgRow,
    request: Value,
    encryption: Option<&Encryption>,
) -> Result<Outcome, Error> {
    let id: i32 = row.try_get("id")?;
    let code: &str = row.try_get("code")?;
    if !read::can_edit_service(code, row.try_get("can_disable")?) {
        return Ok(Outcome::Rejected(Rejection::ReadOnly));
    }
    let mut original = Map::new();
    for name in FIELDS.iter().copied().chain(["global_params"]) {
        if name == "expected_mcp_auth_type" {
            continue;
        }
        let value = if matches!(name, "label" | "description") {
            json!(row.try_get::<Option<&str>, _>(name)?)
        } else {
            read::field(&row, name)?
        };
        original.insert(name.to_owned(), value);
    }
    let changes = match normalize(request) {
        Ok(changes) => changes,
        Err(reason) => return Ok(Outcome::Rejected(reason)),
    };
    let label_supplied = changes.contains_key("label");
    let mut retired = None;
    let changes = match plan(code, &original, changes, encryption, &mut retired) {
        Ok(changes) => changes,
        Err(reason) => return Ok(Outcome::Rejected(reason)),
    };
    if !original["mail_config"].is_null() && changes.get("mail_config").is_some_and(Value::is_null)
    {
        let duplicate:bool=query_scalar("SELECT EXISTS(SELECT FROM public.connections WHERE service_id=$1 AND agent_id IS NOT NULL GROUP BY agent_id HAVING count(*)>1)")
            .bind(id).fetch_one(&mut **tx).await?;
        if duplicate {
            return Ok(Outcome::Rejected(bad(
                "Remove duplicate mailbox accounts before changing the Service protocol",
            )));
        }
        query("UPDATE public.connections SET singleton_key=0 WHERE service_id=$1 AND agent_id IS NOT NULL AND singleton_key IS NULL")
            .bind(id).execute(&mut **tx).await?;
    }
    if let Some(names) = retired {
        crate::app::connection::retire_service_auth(&mut **tx, id, &names, encryption).await?;
    }
    let changed = !changes.is_empty();
    let saved = if changed {
        // JSON null is defined by the mapping of each Service column. Unchanged
        // columns retain their existing SQL/JSON Null representation.
        query(sqlx::AssertSqlSafe(format!("UPDATE public.services SET
            label=COALESCE($2::jsonb->>'label',label), description=COALESCE($2->>'description',description),
            icon=CASE WHEN $2 ? 'icon' THEN NULLIF($2->'icon','null'::jsonb) ELSE icon END,
            catalog=CASE WHEN $2 ? 'catalog' THEN NULLIF($2->'catalog','null'::jsonb) ELSE catalog END,
            capabilities=COALESCE($2->'capabilities',capabilities),
            mcp_config=COALESCE($2->'mcp_config',mcp_config), rest_config=COALESCE($2->'rest_config',rest_config),
            listener_config=COALESCE($2->'listener_config',listener_config),
            file_share_config=COALESCE($2->'file_share_config',file_share_config),
            messenger_config=COALESCE($2->'messenger_config',messenger_config),
            carddav_config=COALESCE($2->'carddav_config',carddav_config),
            mail_config=COALESCE($2->'mail_config',mail_config), calendar_config=COALESCE($2->'calendar_config',calendar_config),
            work_config=COALESCE($2->'work_config',work_config),
            connection_schema=COALESCE($2->'connection_schema',connection_schema),
            global_params=COALESCE($2->'global_params',global_params), updated_at=clock_timestamp()
            WHERE id=$1 RETURNING {}", read::COLUMNS)))
            .bind(id).bind(Value::Object(changes)).fetch_one(&mut **tx).await?
    } else {
        row
    };
    if label_supplied {
        #[cfg(test)]
        crate::bind_administration();
        let reconcile = RECONCILE_TITLES.get()
            .ok_or_else(|| Error::Protocol("Missing service title binding".into()))?;
        reconcile(tx, id).await?;
    }
    let channels = read::configured_channels(tx).await?;
    let service = read::project(&saved, &channels)?;
    Ok(Outcome::Updated {
        definition: service.public,
        changed,
    })
}
