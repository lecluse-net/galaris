//! Converge Service connection definitions and seed missing global settings.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query};
use galaris_dbadmin::{native_action::sql_diagnostic, native_data::{Catalogue, ReconcileEvent}};
use serde_json::{Value, json};

use crate::catalog_yaml::validation::rest_parameter_references;
use crate::protocol_catalogue::{self, Object, reconcile_protocol_params, truthy};

const KEY: &str = "app.services.standard_params";
pub(super) const MANAGEMENT: &str = "services.management_scope";
pub(super) const INDEXING: &str = "services.fileindexing";
const PEER_DESC: &str = "services.connectionParamDescriptions.peerCommunication";
const KNOWN: &[&str] = &["excluded", "known_uris"];
const EXCLUDED: &[&str] = &["excluded"];

const PAGE: &str = "
    SELECT id, xmin::text AS version, code, connection_schema, global_params,
           file_indexing_mode, mcp_config, rest_config, file_share_config,
           messenger_config, listener_config, mail_config, calendar_config
    FROM public.services WHERE ($1::integer IS NULL OR id > $1)
    ORDER BY id LIMIT 200";

fn references(value: &Value, literal: bool, names: &mut BTreeSet<String>) {
    match value {
        Value::String(value) => {
            if literal {
                names.insert(value.to_owned());
            }
            let mut cursor = value.as_str();
            while let Some((_, rest)) = cursor.split_once("${connection:") {
                let Some((name, next)) = rest.split_once('}') else { break; };
                if !name.is_empty() {
                    names.insert(name.to_owned());
                }
                cursor = next;
            }
        }
        Value::Array(values) => values.iter().for_each(|value| references(value, literal, names)),
        Value::Object(object) => object.values().for_each(|value| references(value, literal, names)),
        _ => (),
    }
}

fn mcp_refs<'a>(config: &'a Value, preserve: &mut BTreeSet<String>) -> Result<Option<&'a str>, &'static str> {
    references(config, false, preserve);
    let invalid = "invalid saved MCP authentication configuration";
    if truthy(config) && !config.is_object() {
        return Err(invalid);
    }
    let auth = &config["auth"];
    if !truthy(auth) {
        return Ok(None);
    }
    if !auth.is_object() {
        return Err(invalid);
    }
    let string = |field, default| auth.get(field).map_or(Ok(default), |value| value.as_str().ok_or(invalid));
    let optional = |field| auth.get(field).filter(|value| !value.is_null()).map(|value| value.as_str().ok_or(invalid)).transpose();
    let mode = string("type", "none")?;
    if !matches!(mode, "none" | "oauth" | "bearer" | "header" | "basic") {
        return Err(invalid);
    }
    // Validate the persisted McpAuth shape but never inspect or return credentials.
    string("header_name", "Authorization")?;
    let login = string("login_param", "login")?;
    let password = string("password_param", "password")?;
    optional("token_static")?;
    let url = optional("url_param")?.is_some_and(|value| !value.is_empty());
    let param = optional("param")?.filter(|value| !value.is_empty());
    if mode == "basic" {
        preserve.extend([login.to_owned(), password.to_owned()]);
        return Ok(Some(password));
    }
    if let Some(param) = param {
        if matches!(mode, "bearer" | "header") || (mode != "oauth" && url) {
            preserve.insert(param.to_owned());
        }
        if matches!(mode, "bearer" | "header" | "oauth") || url {
            return Ok(Some(param));
        }
    }
    Ok(None)
}

fn definition(kind: &str, default: &str, options: &[&str]) -> Value {
    json!({
        "type":"string", "builtin":true, "required":false, "default":default,
        "label":format!("services.connectionParamLabels.{kind}"),
        "description":format!("services.connectionParamDescriptions.{kind}"),
        "options":options.iter().map(|value| json!({
            "value":value, "label":format!("services.connectionParamOptions.{kind}.{value}"),
        })).collect::<Vec<_>>(),
    })
}

pub(super) struct ParameterSources<'a> {
    pub code: &'a str,
    pub schema: &'a Value,
    pub mcp: &'a Value,
    pub rest: &'a Value,
    pub files: &'a Value,
    pub messenger: &'a Value,
    pub listener: &'a Value,
    pub mail: &'a Value,
    pub calendar: &'a Value,
}

type BridgeModes = BTreeMap<String, Vec<String>>;

pub(super) fn file_indexing_modes(
    code: &str, file_config: &Value, has_mail: bool,
) -> Result<Vec<&'static str>, &'static str> {
    static MODES: OnceLock<Result<BridgeModes, serde_json::Error>> = OnceLock::new();
    let catalogue = MODES.get_or_init(|| serde_json::from_str(include_str!("file_indexing_modes.json")))
        .as_ref().map_err(|_| "invalid compiled File Share indexing catalogue")?;
    let provider = file_config["service"].as_str();
    if (has_mail && (!truthy(file_config) || provider == Some("mail")))
        || (code == "console" && provider == Some("console"))
    {
        return Ok(KNOWN.to_vec());
    }
    // Built-in Python bridges read this same manifest. Unregistered providers
    // and native HTTP plugin bridges advertise only the excluded mode.
    Ok(provider.and_then(|provider| catalogue.get(provider))
        .map_or_else(|| EXCLUDED.to_vec(), |options| options.iter().map(String::as_str).collect()))
}

fn global_default(value: &Value) -> Result<Value, &'static str> {
    Ok(match value {
        Value::Null => Value::Null,
        Value::String(value) if value.is_empty() => Value::Null,
        Value::String(_) => value.clone(),
        // Historical parameter definitions can predate the string default contract.
        Value::Bool(value) => json!(if *value { "True" } else { "False" }),
        Value::Number(value) => {
            let mut text = value.to_string();
            // Python's numeric defaults include the sign and at least two digits in an exponent.
            if let Some((mantissa, exponent)) = text.split_once('e')
                && let Ok(exponent) = exponent.parse::<i32>()
            {
                text = format!("{mantissa}e{exponent:+03}");
            }
            json!(text)
        }
        _ => return Err("unsupported historical Service parameter default"),
    })
}

pub(super) fn effective_schema(
    record: &ParameterSources<'_>, source: &protocol_catalogue::Catalogue,
) -> Result<Object, &'static str> {
    let mut rest = rest_parameter_references(record.rest).unwrap_or_default();
    rest.retain(|name| record.schema["params"].get(name).is_some());
    let mut preserve = rest.clone();
    for config in [record.messenger, record.files, record.listener] {
        references(config, true, &mut preserve);
    }
    let secret = mcp_refs(record.mcp, &mut preserve)?;
    let mut schema = reconcile_protocol_params(source, record.schema, record.mail, record.calendar, &preserve)?;
    let params = schema.get_mut("params").and_then(Value::as_object_mut).ok_or("missing Service parameter definitions")?;
    for name in rest {
        if let Some(param) = params.get_mut(&name)
            && truthy(&param["builtin"])
            && [("mail", record.mail), ("calendar", record.calendar)].into_iter().any(|(protocol, config)| {
                config.is_null() && param["description"] == format!("services.connectionParamDescriptions.{protocol}.{name}")
            })
        {
            // Other protocols still need the old parameter, but own neither its name nor its label.
            param["builtin"] = json!(false);
            param["label"] = json!("");
            param["description"] = json!("");
        }
    }
    if let Some(secret) = secret && let Some(param) = params.get_mut(secret) {
        param["type"] = json!("password");
    }
    for config in [record.files, record.messenger] {
        if truthy(config) && !config.is_object() {
            return Err("invalid saved File Share or Messenger configuration");
        }
    }
    if truthy(&record.messenger["service"]) {
        params.insert(MANAGEMENT.into(), definition("peerCommunication", "team", &["none", "team", "all"]));
    } else if params.get(MANAGEMENT).is_some_and(|param| param["description"] == PEER_DESC) {
        params.remove(MANAGEMENT);
    }
    let modes = file_indexing_modes(record.code, record.files, !record.mail.is_null())?;
    if modes.len() > 1 {
        let default = if modes.contains(&"known_uris") { "known_uris" } else { "excluded" };
        params.insert(INDEXING.into(), definition("fileindexing", default, &modes));
    } else {
        params.remove(INDEXING);
    }
    Ok(schema)
}

fn derive(
    record: &ParameterSources<'_>, global: &Value, legacy_mode: &str,
    source: &protocol_catalogue::Catalogue,
) -> Result<(Value, Object), &'static str> {
    let mut schema = effective_schema(record, source)?;
    let file_provider = record.files["service"].as_str();
    let mail_only = !record.mail.is_null() && (!truthy(record.files) || file_provider == Some("mail"));
    let params = schema.get("params").and_then(Value::as_object).ok_or("missing Service parameter definitions")?;
    let mut defaults = Object::new();
    for (name, param) in params {
        if name == MANAGEMENT || global.get(name).is_some() {
            continue;
        }
        let value = if name == INDEXING && !mail_only {
            json!(if legacy_mode.is_empty() { "excluded" } else { legacy_mode })
        } else {
            global_default(&param["default"])?
        };
        defaults.insert(name.to_owned(), json!({"value":value,"forced":false}));
    }
    let params = schema.remove("params").ok_or("missing Service parameter definitions")?;
    Ok((params, defaults))
}

async fn synchronize(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
    report: &mut dyn FnMut(ReconcileEvent) -> Result<(), String>,
) -> Result<(), String> {
    let source = protocol_catalogue::catalogue()?;
    let mut after = None::<i32>;
    loop {
        let rows = query(PAGE).bind(after).fetch_all(&mut **tx).await
            .map_err(|e| sql_diagnostic(database, "read Service parameter reconciliation page", &e))?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            let decode = |e| sql_diagnostic(database, "decode saved Service parameter configuration", &e);
            let id: i32 = row.try_get("id").map_err(decode)?;
            after = Some(id);
            let get = |name| -> Result<Value, String> {
                Ok(row.try_get::<Option<Value>, _>(name).map_err(decode)?.unwrap_or(Value::Null))
            };
            let record = ParameterSources {
                code: row.try_get("code").map_err(decode)?,
                schema: &get("connection_schema")?,
                mcp: &get("mcp_config")?, rest: &get("rest_config")?, files: &get("file_share_config")?,
                messenger: &get("messenger_config")?, listener: &get("listener_config")?,
                mail: &get("mail_config")?, calendar: &get("calendar_config")?,
            };
            let global = get("global_params")?;
            let (params, defaults) = derive(&record, &global, row.try_get("file_indexing_mode").map_err(decode)?, source)
                .map_err(|e| format!("{e} for Service {id}; no parameter changes committed"))?;
            let params_changed = params != record.schema["params"];
            if !params_changed && defaults.is_empty() && global.is_object() {
                continue;
            }
            let version: &str = row.try_get("version").map_err(decode)?;
            // Merge into the original JSONB so persisted credential envelopes
            // and opaque metadata are never serialized back through the client.
            let update = query("
                UPDATE public.services SET
                    connection_schema = CASE WHEN $3::jsonb IS NULL THEN connection_schema ELSE
                        jsonb_set(CASE WHEN jsonb_typeof(connection_schema) = 'object'
                            THEN connection_schema ELSE '{}'::jsonb END, '{params}', $3) END,
                    global_params = (CASE WHEN jsonb_typeof(global_params) = 'object'
                        THEN global_params ELSE '{}'::jsonb END) || $4,
                    updated_at = clock_timestamp()
                WHERE id = $1 AND xmin::text = $2")
                .bind(id).bind(version).bind(params_changed.then_some(params)).bind(Value::Object(defaults))
                .execute(&mut **tx).await
                .map_err(|e| sql_diagnostic(database, "persist Service parameter reconciliation", &e))?;
            // Do not overwrite an administrator editing the same Service during make sync-db.
            if update.rows_affected() != 1 {
                return Err(format!("Service {id} changed during parameter reconciliation; no changes committed, retry"));
            }
        }
        report(ReconcileEvent::Progress)?;
    }
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler("app.services.parameters", KEY, &["app.services.mandatory.services"], true, async |ctx| {
        let database = ctx.database;
        let mut connection = database.connect_for_write("galaris-dbadmin").await?;
        let mut tx = connection.begin().await
            .map_err(|e| sql_diagnostic(database, "begin Service parameter reconciliation", &e))?;
        match synchronize(&mut tx, database, ctx.report).await {
            Ok(()) => tx.commit().await.map_err(|e| sql_diagnostic(database, "commit Service parameters", &e)),
            Err(error) => match tx.rollback().await {
                Ok(()) => Err(error),
                Err(e) => Err(format!("{error}\n{}", sql_diagnostic(database, "rollback Service parameters", &e))),
            },
        }
    })
}
