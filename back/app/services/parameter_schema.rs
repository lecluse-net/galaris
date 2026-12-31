//! Effective schema from the legacy Rust Service catalogue.
use super::mandatory::Scope;
use super::protocol_catalogue::{self, Object, reconcile_protocol_params, truthy};
use crate::app::connection::parameters::WORK_DELEGATION_SCOPE;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

pub(super) fn rest_parameter_references(config: &Value) -> Result<BTreeSet<String>, &'static str> {
    let mut names = BTreeSet::new();
    if config.is_null() {
        return Ok(names);
    }
    let config = config.as_object().ok_or("invalid REST configuration")?;
    if let Some(headers) = config.get("header_params").and_then(Value::as_object) {
        names.extend(
            headers
                .values()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
    }
    if let Some(url) = config.get("base_url") {
        references(url, false, &mut names);
    }
    if let Some(auth) = config.get("auth") {
        let config = auth.as_object().ok_or("invalid REST authentication")?;
        let parameter = |key, default| {
            config
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or(default)
                .to_owned()
        };
        match config.get("type").and_then(Value::as_str).unwrap_or("none") {
            "none" => (),
            "basic" => {
                names.insert(parameter("login_param", "login"));
                names.insert(parameter("password_param", "password"));
            }
            _ => {
                names.insert(parameter("param", "api_token"));
            }
        }
    }
    Ok(names)
}
pub(super) const MANAGEMENT: &str = "services.management_scope";
pub(super) const INDEXING: &str = "services.fileindexing";
const PEER_DESC: &str = "services.connectionParamDescriptions.peerCommunication";
const KNOWN: &[&str] = &["excluded", "known_uris"];
const EXCLUDED: &[&str] = &["excluded"];

pub(super) fn references(value: &Value, literal: bool, names: &mut BTreeSet<String>) {
    match value {
        Value::String(value) => {
            if literal {
                names.insert(value.to_owned());
            }
            let mut cursor = value.as_str();
            while let Some((_, rest)) = cursor.split_once("${connection:") {
                let Some((name, next)) = rest.split_once('}') else {
                    break;
                };
                if !name.is_empty() {
                    names.insert(name.to_owned());
                }
                cursor = next;
            }
        }
        Value::Array(values) => values
            .iter()
            .for_each(|value| references(value, literal, names)),
        Value::Object(object) => object
            .values()
            .for_each(|value| references(value, literal, names)),
        _ => (),
    }
}

pub(super) fn mcp_refs<'a>(
    config: &'a Value,
    preserve: &mut BTreeSet<String>,
) -> Result<Option<&'a str>, &'static str> {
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
    let string = |field, default| {
        auth.get(field)
            .map_or(Ok(default), |value| value.as_str().ok_or(invalid))
    };
    let optional = |field| {
        auth.get(field)
            .filter(|value| !value.is_null())
            .map(|value| value.as_str().ok_or(invalid))
            .transpose()
    };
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

pub(crate) fn file_indexing_modes(
    code: &str,
    file_config: &Value,
    has_mail: bool,
) -> Result<Vec<&'static str>, &'static str> {
    static MODES: OnceLock<Result<BridgeModes, serde_json::Error>> = OnceLock::new();
    let catalogue = MODES
        .get_or_init(|| serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/file_indexing_modes.json"))))
        .as_ref()
        .map_err(|_| "invalid compiled File Share indexing catalogue")?;
    let provider = file_config["service"].as_str();
    if (has_mail && (!truthy(file_config) || provider == Some("mail")))
        || (code == "console" && provider == Some("console"))
    {
        return Ok(KNOWN.to_vec());
    }
    // Built-in Python bridges read this same manifest. Unregistered providers
    // and native HTTP plugin bridges advertise only the excluded mode.
    Ok(provider
        .and_then(|provider| catalogue.get(provider))
        .map_or_else(
            || EXCLUDED.to_vec(),
            |options| options.iter().map(String::as_str).collect(),
        ))
}

pub(super) fn effective_schema(
    record: &ParameterSources<'_>,
    source: &protocol_catalogue::Catalogue,
) -> Result<Object, &'static str> {
    let mut rest = rest_parameter_references(record.rest).unwrap_or_default();
    rest.retain(|name| record.schema["params"].get(name).is_some());
    let mut preserve = rest.clone();
    for config in [record.messenger, record.files, record.listener] {
        references(config, true, &mut preserve);
    }
    let secret = mcp_refs(record.mcp, &mut preserve)?;
    let mut schema = reconcile_protocol_params(
        source,
        record.schema,
        record.mail,
        record.calendar,
        &preserve,
    )?;
    let params = schema
        .get_mut("params")
        .and_then(Value::as_object_mut)
        .ok_or("missing Service parameter definitions")?;
    for name in rest {
        if let Some(param) = params.get_mut(&name)
            && truthy(&param["builtin"])
            && [("mail", record.mail), ("calendar", record.calendar)]
                .into_iter()
                .any(|(protocol, config)| {
                    config.is_null()
                        && param["description"]
                            == format!("services.connectionParamDescriptions.{protocol}.{name}")
                })
        {
            // Other protocols still need the old parameter, but own neither its name nor its label.
            param["builtin"] = json!(false);
            param["label"] = json!("");
            param["description"] = json!("");
        }
    }
    if let Some(secret) = secret
        && let Some(param) = params.get_mut(secret)
    {
        param["type"] = json!("password");
    }
    for config in [record.files, record.messenger] {
        if truthy(config) && !config.is_object() {
            return Err("invalid saved File Share or Messenger configuration");
        }
    }
    if truthy(&record.messenger["service"]) {
        params.insert(
            MANAGEMENT.into(),
            definition("peerCommunication", "team", &["none", "team", "all"]),
        );
    } else if params
        .get(MANAGEMENT)
        .is_some_and(|param| param["description"] == PEER_DESC)
    {
        params.remove(MANAGEMENT);
    }
    if record.code == "work" {
        params.insert(WORK_DELEGATION_SCOPE.into(), Scope::WorkDelegation.definition());
    } else {
        params.remove(WORK_DELEGATION_SCOPE);
    }
    let modes = file_indexing_modes(record.code, record.files, !record.mail.is_null())?;
    if modes.len() > 1 {
        let default = if modes.contains(&"known_uris") {
            "known_uris"
        } else {
            "excluded"
        };
        params.insert(INDEXING.into(), definition("fileindexing", default, &modes));
    } else {
        params.remove(INDEXING);
    }
    Ok(schema)
}
