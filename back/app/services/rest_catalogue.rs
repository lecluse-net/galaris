//! Native Service owner for declarative catalogue forms and explicit local copies.

use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::Read,
    sync::OnceLock,
};

use galaris_database::{Error, PgConnection, query_scalar};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::catalog_yaml::{catalogue_preset, filenames, portable, validation};

const REST: &str = "rest.api";
const CONFIGS: &[&str] = &[
    "mcp_config",
    "file_share_config",
    "messenger_config",
    "listener_config",
    "mail_config",
    "calendar_config",
];
const MANAGEMENT_SCOPE: &str = "services.management_scope";

/// URI schemes reserved by the canonical resource contract cannot become
/// external Service identities. Both creation and browsing apply this rule.
pub fn external_file_code(code: &str) -> bool {
    code.len() <= 100
        && code.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && code.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"+.-".contains(&byte)
        })
        && !reserved_external_code(code)
}

/// A Service that doesn't expose resources still cannot reuse a reserved name.
pub(super) fn reserved_external_code(normalized: &str) -> bool {
    matches!(
        normalized,
        "about"
            | "blob"
            | "cid"
            | "coap"
            | "coaps"
            | "data"
            | "dav"
            | "dns"
            | "file"
            | "ftp"
            | "ftps"
            | "git"
            | "http"
            | "https"
            | "imap"
            | "ipfs"
            | "ipns"
            | "javascript"
            | "ldap"
            | "ldaps"
            | "magnet"
            | "mailto"
            | "nfs"
            | "nntp"
            | "pop"
            | "rtmp"
            | "rtsp"
            | "sftp"
            | "smb"
            | "smtp"
            | "ssh"
            | "svn"
            | "tel"
            | "telnet"
            | "urn"
            | "ws"
            | "wss"
            | "console"
            | "document"
            | "galaris"
            | "memory"
            | "resource"
            | "workspace"
            | "processus"
            | "audio"
            | "browser"
            | "calendar"
            | "file_sharing"
            | "platform_admin"
            | "goal_management"
            | "image"
            | "mail"
            | "messenger"
            | "process_admin"
            | "search"
            | "skills"
            | "skill_management"
            | "voice"
            | "agent"
            | "connection"
            | "conversation"
            | "goal"
            | "process"
            | "round"
            | "task"
            | "tool"
    )
}

pub(super) fn merge_defaults(defaults: Value, value: &Value) -> Value {
    let Value::Object(mut result) = defaults else {
        unreachable!()
    };
    if let Some(fields) = value.as_object() {
        for (key, value) in fields {
            if let Some(default) = result.get_mut(key) {
                *default = value.clone();
            }
        }
    }
    Value::Object(result)
}

fn integer(value: &Value, default: i64) -> Result<Value, &'static str> {
    if value.is_null() {
        Ok(json!(default))
    } else {
        Ok(json!(
            validation::int(value).ok_or("Service integer is out of range")?
        ))
    }
}

fn flag(value: &Value, default: bool) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() == Some(1.0),
        Value::String(value) => matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "on" | "t" | "true" | "y" | "yes"
        ),
        _ => default,
    }
}

pub(super) fn integrated(code: &str) -> bool {
    const HISTORICAL: &[&str] = &[
        "app",
        "skill_management",
        "agent_admin",
        "service_admin",
        "goal_management",
        "process_admin",
        "galaris_admin",
        "platform_admin",
        "voice",
        "audio",
        "image",
        "search",
        "agenda",
        "conversation",
    ];
    static CODES: OnceLock<HashSet<String>> = OnceLock::new();
    HISTORICAL.contains(&code)
        || CODES
            .get_or_init(|| {
                let seed: Value = serde_json::from_str(include_str!("builtin_seed.json"))
                    .expect("checked built-in Service seed");
                seed["services"]
                    .as_array()
                    .expect("built-in Services")
                    .iter()
                    .map(|row| {
                        row["code"]
                            .as_str()
                            .expect("built-in Service code")
                            .to_owned()
                    })
                    .collect()
            })
            .contains(code)
}

pub(super) fn connection_schema(value: &Value) -> Result<Value, &'static str> {
    let mut params = Map::new();
    if let Some(source) = value["params"].as_object() {
        for (name, value) in source {
            let mut field = merge_defaults(
                json!({
                    "type": "string", "widget": "", "required": true, "default": "",
                    "description": "", "order": null, "label": "", "builtin": false, "options": [],
                }),
                value,
            );
            field["required"] = json!(flag(&field["required"], true));
            field["builtin"] = json!(flag(&field["builtin"], false));
            if !field["order"].is_null() {
                field["order"] = integer(&field["order"], 0)?;
            }
            if let Some(options) = field["options"].as_array_mut() {
                for option in options {
                    *option = merge_defaults(json!({"value": "", "label": ""}), option);
                }
            }
            params.insert(name.to_owned(), field);
        }
    }
    Ok(json!({ "params": params }))
}

pub(super) fn metadata(value: &Value) -> Result<Value, &'static str> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let mut result = merge_defaults(
        json!({
            "version": "", "format_version": 1, "minimum_galaris_version": "0.1.0",
            "summary": {}, "documentation": "", "icon_credit": "",
            "plugin_code": null, "plugin_version": null,
        }),
        value,
    );
    result["format_version"] = integer(&result["format_version"], 1)?;
    Ok(result)
}

pub(super) fn rest(value: &Value) -> Result<Value, &'static str> {
    let mut result = merge_defaults(
        json!({
            "base_url": "", "auth": {}, "header_params": {}, "timeout": 60,
            "max_response_bytes": 2_097_152, "effect_receipt": null,
        }),
        value,
    );
    result["auth"] = merge_defaults(
        json!({
            "type": "none", "param": "api_token", "header_name": "X-API-Key", "query_name": "api_key",
            "login_param": "login", "password_param": "password",
        }),
        &result["auth"],
    );
    result["timeout"] = integer(&result["timeout"], 60)?;
    result["max_response_bytes"] = integer(&result["max_response_bytes"], 2_097_152)?;
    Ok(result)
}

pub(super) fn mcp(value: &Value) -> Result<Value, &'static str> {
    let mut result = merge_defaults(
        json!({
            "type": "", "url": null, "command": null, "args": [], "env": {}, "headers": {},
            "auth": {}, "timeout": 120,
        }),
        value,
    );
    result["auth"] = merge_defaults(
        json!({
            "type": "none", "header_name": "Authorization", "param": null,
            "login_param": "login", "password_param": "password", "token_static": null,
            "url_param": null,
        }),
        &result["auth"],
    );
    result["timeout"] = integer(&result["timeout"], 120)?;
    Ok(result)
}

fn mcp_type(value: &Value) -> Option<&'static str> {
    match value["mcp_config"]["type"].as_str()? {
        "http" => Some("http.mcp"),
        "sse" => Some("sse.mcp"),
        _ => None,
    }
}

fn mcp_endpoint<'a>(url: &'a str) -> Result<Vec<&'a str>, &'static str> {
    let malformed = "MCP endpoint must be HTTP(S) or a declared connection reference";
    if url.is_empty() {
        return Ok(Vec::new());
    }
    let mut rest = url;
    let mut qualified = String::new();
    let mut names = Vec::new();
    while let Some((prefix, placeholder)) = rest.split_once("${connection:") {
        let (name, suffix) = placeholder.split_once('}').ok_or(malformed)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        {
            return Err(malformed);
        }
        names.push(name);
        qualified.push_str(prefix);
        qualified.push_str("connection-value");
        rest = suffix;
    }
    qualified.push_str(rest);
    let only_reference = names.len() == 1 && qualified == "connection-value";
    if qualified.contains("${")
        || (!only_reference
            && !galaris_runtime_protocol::http_transport::endpoint(&qualified)
                .is_ok_and(|url| url.query().is_none()))
    {
        return Err(malformed);
    }
    Ok(names)
}

/// Fully validated input to the native Service persistence boundary. A caller
/// can carry a signed catalogue draft, but this type does not confer any rights.
pub struct ServiceDraft(Value);

impl ServiceDraft {
    pub fn parse(value: &Value) -> Result<Self, &'static str> {
        validation::validate(value)?;
        if CONFIGS.iter().any(|name| !value[*name].is_null())
            || value["rest_config"].is_null()
            || (!value["capabilities"].is_null() && !explicit_rest(value))
        {
            return Err("This runtime only creates REST-only Service definitions");
        }
        let code = value["code"].as_str().expect("validated Service code");
        let label = value["label"].as_str().expect("validated Service label");
        if code.is_empty() || code.chars().count() > 100 || label.chars().count() > 255 {
            return Err("Invalid Service code or label length");
        }
        if integrated(code) {
            return Err("Integrated Service definitions are software-owned");
        }

        let mut definition = definition(value)?;
        let rest = definition["rest_config"].clone();
        let params = definition["connection_schema"]["params"]
            .as_object_mut()
            .expect("normalized Service parameters");
        params.remove("services.fileindexing");
        if params.get(MANAGEMENT_SCOPE).is_some_and(|field| {
            field["description"] == "services.connectionParamDescriptions.peerCommunication"
        }) {
            params.remove(MANAGEMENT_SCOPE);
        }
        let rest = rest.as_object().expect("normalized REST configuration");
        let base = rest["base_url"].as_str().expect("validated REST endpoint");
        let base = base
            .strip_prefix("${connection:")
            .and_then(|value| value.strip_suffix('}'));
        let auth = &rest["auth"];
        let secret = match auth["type"].as_str() {
            Some("basic") => auth["password_param"].as_str(),
            Some("none") => None,
            _ => auth["param"].as_str(),
        };
        let login = (auth["type"] == "basic").then(|| auth["login_param"].as_str().unwrap());
        if base
            .and_then(|name| params.get(name))
            .is_some_and(|field| field["type"] == "password")
        {
            return Err("The REST base URL parameter cannot be secret");
        }
        let headers = rest["header_params"]
            .as_object()
            .expect("validated REST header parameters");
        let references: HashSet<_> = base
            .into_iter()
            .chain(secret)
            .chain(login)
            .chain(headers.values().filter_map(Value::as_str))
            .collect();
        // Remove stale software-owned mail/calendar definitions the ordinary editor
        // can carry over after disabling those capabilities.  Explicit REST bindings survive.
        params.retain(|name, field| {
            references.contains(name.as_str())
                || !(field["builtin"] == true
                    && legacy_protocol_description(
                        field["description"].as_str().unwrap_or_default(),
                    ))
        });
        if references
            .iter()
            .any(|name| name.is_empty() || !params.contains_key(*name))
        {
            return Err("REST configuration must reference declared connection parameters");
        }
        if secret.is_some_and(|name| params[name]["type"] != "password") {
            return Err("REST authentication parameters must use the password type");
        }
        if params
            .values()
            .any(|field| field["type"] == "password" && field["default"] != "")
        {
            return Err("Password connection parameters cannot have defaults");
        }
        if definition["description"]
            .as_str()
            .is_some_and(|value| value.trim().is_empty())
        {
            definition["description"] = json!("");
        }
        definition["capabilities"] = json!([REST]);
        if contains_nul(&definition) {
            return Err("Service definitions cannot include NUL");
        }
        Ok(Self(definition))
    }

    /// Validate the declarative HTTP/SSE subset of the ordinary MCP editor.
    /// The caller still owns authorizing and binding a selected signed archive.
    pub fn parse_http_mcp(value: &Value) -> Result<Self, &'static str> {
        validation::validate(value)?;
        let code = value["code"].as_str().expect("validated Service code");
        let label = value["label"].as_str().expect("validated Service label");
        if code.is_empty()
            || code.chars().count() > 100
            || label.chars().count() > 255
            || integrated(code)
        {
            return Err("Invalid or reserved Service code or label");
        }
        if !value["rest_config"].is_null()
            || CONFIGS
                .iter()
                .any(|name| *name != "mcp_config" && !value[*name].is_null())
        {
            return Err("This runtime only creates HTTP-MCP-only Service definitions");
        }
        let selected = mcp_type(value).ok_or("Declarative MCP requires HTTP or SSE")?;
        let mut definition = definition(value)?;
        if !definition["capabilities"].is_null() && definition["capabilities"] != json!([selected])
        {
            return Err("Configuration does not match the selected MCP protocol");
        }
        let config = definition["mcp_config"].clone();
        if config["command"]
            .as_str()
            .is_some_and(|command| !command.is_empty())
            || config["args"]
                .as_array()
                .is_some_and(|args| !args.is_empty())
            || ["env", "headers"].iter().any(|name| {
                config[*name]
                    .as_object()
                    .is_some_and(|value| !value.is_empty())
            })
            || config["auth"]["token_static"]
                .as_str()
                .is_some_and(|token| !token.is_empty())
            || value["mcp_config"]["auth"]["token_static_configured"] == true
        {
            return Err("Declarative MCP cannot distribute commands or literal credentials");
        }
        let url = config["url"].as_str().unwrap_or_default();
        let endpoints = mcp_endpoint(url)?;
        let auth = &config["auth"];
        let kind = auth["type"].as_str().expect("validated MCP auth mode");
        let login =
            (kind == "basic").then(|| auth["login_param"].as_str().expect("MCP login parameter"));
        let token = if kind == "basic" {
            auth["password_param"].as_str()
        } else if matches!(kind, "bearer" | "header")
            || (kind != "oauth" && auth["url_param"].is_string())
        {
            auth["param"].as_str()
        } else {
            None
        };
        let references: HashSet<_> = endpoints
            .iter()
            .copied()
            .chain(login)
            .chain(token)
            .collect();
        let params = definition["connection_schema"]["params"]
            .as_object_mut()
            .expect("normalized Service parameters");
        params.remove("services.fileindexing");
        if params.get(MANAGEMENT_SCOPE).is_some_and(|field| {
            field["description"] == "services.connectionParamDescriptions.peerCommunication"
        }) {
            params.remove(MANAGEMENT_SCOPE);
        }
        params.retain(|name, field| {
            references.contains(name.as_str())
                || !(field["builtin"] == true
                    && legacy_protocol_description(
                        field["description"].as_str().unwrap_or_default(),
                    ))
        });
        if references.iter().any(|name| !params.contains_key(*name))
            || endpoints
                .iter()
                .any(|name| params[*name]["type"] == "password")
        {
            return Err(
                "MCP configuration must reference declared connection parameters; the endpoint cannot be secret",
            );
        }
        if token.is_some_and(|name| params[name]["type"] != "password") {
            return Err("MCP credential parameters must use the password type");
        }
        if params
            .values()
            .any(|field| field["type"] == "password" && field["default"] != "")
        {
            return Err("Password connection parameters cannot have defaults");
        }
        definition["capabilities"] = json!([selected]);
        if definition["description"]
            .as_str()
            .is_some_and(|value| value.trim().is_empty())
        {
            definition["description"] = json!("");
        }
        if contains_nul(&definition) {
            return Err("Service definitions cannot include NUL");
        }
        Ok(Self(definition))
    }

    /// Validate normal editable Service fields. The composition boundary must
    /// independently resolve the effective provider before admitting a write.
    pub fn parse_http_file(value: &Value) -> Result<Self, &'static str> {
        validation::validate(value)?;
        let code = value["code"].as_str().expect("validated Service code");
        let label = value["label"].as_str().expect("validated Service label");
        if !external_file_code(code) || integrated(code) {
            return Err("Invalid or reserved external Service code");
        }
        if label.chars().count() > 255 {
            return Err("Invalid Service label length");
        }
        if !value["rest_config"].is_null()
            || CONFIGS
                .iter()
                .any(|name| *name != "file_share_config" && !value[*name].is_null())
        {
            return Err("This runtime only creates HTTP-file-only Service definitions");
        }
        let mut definition = definition(value)?;
        let config = &definition["file_share_config"];
        let provider = config["service"]
            .as_str()
            .ok_or("Missing file provider binding")?;
        let capability = json!([format!("{provider}.file_share")]);
        if !definition["capabilities"].is_null() && definition["capabilities"] != capability {
            return Err("Configuration does not match the selected file provider");
        }
        if !config["base_url"].as_str().is_some_and(|url| {
            galaris_runtime_protocol::http_transport::endpoint(url)
                .is_ok_and(|url| url.query().is_none())
        }) {
            return Err(
                "File provider base URL requires HTTP(S) without credentials, query or fragment",
            );
        }
        let binding = config["param_map"]["token"]
            .as_str()
            .filter(|name| {
                !name.is_empty() && *name != MANAGEMENT_SCOPE && *name != "services.fileindexing"
            })
            .ok_or("Missing file provider token binding")?
            .to_owned();
        let params = definition["connection_schema"]["params"]
            .as_object_mut()
            .expect("normalized Service parameters");
        // The signed provider is read-only and advertises only excluded indexing.
        params.remove("services.fileindexing");
        if params.get(MANAGEMENT_SCOPE).is_some_and(|field| {
            field["description"] == "services.connectionParamDescriptions.peerCommunication"
        }) {
            params.remove(MANAGEMENT_SCOPE);
        }
        params.retain(|name, field| {
            name == &binding
                || !(field["builtin"] == true
                    && legacy_protocol_description(
                        field["description"].as_str().unwrap_or_default(),
                    ))
        });
        if params
            .get(&binding)
            .is_none_or(|field| field["type"] != "password")
        {
            return Err("File provider credentials must reference a declared password parameter");
        }
        if params
            .values()
            .any(|field| field["type"] == "password" && field["default"] != "")
        {
            return Err("Password connection parameters cannot have defaults");
        }
        if definition["description"]
            .as_str()
            .is_some_and(|value| value.trim().is_empty())
        {
            definition["description"] = json!("");
        }
        definition["capabilities"] = capability;
        if contains_nul(&definition) {
            return Err("Service definitions cannot include NUL");
        }
        Ok(Self(definition))
    }

    pub fn file_provider(&self) -> Option<&str> {
        self.0["file_share_config"]["service"].as_str()
    }

    pub fn claims_signed_provenance(&self) -> bool {
        ["plugin_code", "plugin_version"]
            .iter()
            .any(|field| !self.0["catalog"][*field].is_null())
    }

    /// A signed catalogue copy can edit its fields, but its source metadata
    /// comes exclusively from the effective verified release.
    pub fn bind_declarative_preset(&mut self, entries: &[Preset]) -> Result<(), &'static str> {
        let metadata = &self.0["catalog"];
        let code = metadata["plugin_code"]
            .as_str()
            .filter(|value| !value.is_empty());
        let version = metadata["plugin_version"]
            .as_str()
            .filter(|value| !value.is_empty());
        let (Some(code), Some(version)) = (code, version) else {
            return Err("Incomplete signed Service preset provenance");
        };
        let available = || {
            entries.iter().filter(|entry| {
                entry.definition["catalog"]["plugin_code"].as_str() == Some(code)
                    && entry.definition["catalog"]["plugin_version"].as_str() == Some(version)
                    && entry.definition["capabilities"] == self.0["capabilities"]
            })
        };
        let entry = available()
            .find(|entry| self.0["code"].as_str() == Some(entry.code()))
            .or_else(|| {
                let mut matching_source =
                    available().filter(|entry| entry.definition["catalog"] == *metadata);
                matching_source
                    .next()
                    .filter(|_| matching_source.next().is_none())
            })
            .ok_or("The signed Service preset is no longer active")?;
        self.0["catalog"] = entry.definition["catalog"].clone();
        Ok(())
    }

    /// The caller obtained these choices from the exact selected archive.
    /// Editable local fields are independent of authenticated source metadata.
    pub fn bind_file_preset(&mut self, entries: &[Preset]) -> Result<(), &'static str> {
        let metadata = &self.0["catalog"];
        let code = metadata["plugin_code"]
            .as_str()
            .filter(|value| !value.is_empty());
        let version = metadata["plugin_version"]
            .as_str()
            .filter(|value| !value.is_empty());
        let provider = self.file_provider();
        let (code, version) = match (code, version) {
            (None, None) => return Ok(()), // Normal hand-authored Service.
            (Some(code), Some(version)) => (code, version),
            _ => return Err("Incomplete signed Service preset provenance"),
        };
        let available = || {
            entries.iter().filter(|entry| {
                entry.definition["catalog"]["plugin_code"].as_str() == Some(code)
                    && entry.definition["catalog"]["plugin_version"].as_str() == Some(version)
                    && entry.definition["file_share_config"]["service"].as_str() == provider
            })
        };
        let entry = available()
            .find(|entry| self.0["code"].as_str() == Some(entry.code()))
            .or_else(|| {
                // The ordinary creation form allows editing the technical
                // name. Keep the claim only when a unique signed source remains.
                let mut same = available().filter(|entry| entry.definition["catalog"] == *metadata);
                same.next().filter(|_| same.next().is_none())
            })
            .ok_or("The signed Service preset is no longer active")?;
        self.0["catalog"] = entry.definition["catalog"].clone();
        Ok(())
    }

    pub fn definition(&self) -> &Value {
        &self.0
    }

    pub async fn save(&self, connection: &mut PgConnection) -> Result<Option<Value>, Error> {
        let fields = &self.0;
        let mut mcp = fields["mcp_config"].clone();
        if !mcp.is_null() {
            mcp["auth_mode_explicit"] = json!(true);
        }
        let mut values = Map::new();
        let mut public = Map::new();
        for (name, field) in fields["connection_schema"]["params"].as_object().unwrap() {
            if name == MANAGEMENT_SCOPE {
                continue;
            }
            let default = field["default"].as_str().filter(|value| !value.is_empty());
            let secret = field["type"] == "password";
            values.insert(name.to_owned(), json!({"value": default, "forced": false}));
            public.insert(
                name.to_owned(),
                json!({
                    "value": if secret { None } else { default },
                    "configured": default.is_some(), "secret": secret, "forced": false,
                }),
            );
        }
        let saved: Option<Value> = query_scalar(
            r#"INSERT INTO public.services
                (code, label, description, icon, catalog, capabilities, rest_config,
                 connection_schema, global_params, task_config, file_share_config, mcp_config)
                VALUES ($1, $2, $3, NULLIF($4, 'null'::jsonb), NULLIF($5, 'null'::jsonb),
                    $6, NULLIF($7, 'null'::jsonb), $8, $9, NULLIF($10, 'null'::jsonb),
                    NULLIF($11, 'null'::jsonb), NULLIF($12, 'null'::jsonb))
                ON CONFLICT (code) DO NOTHING
                RETURNING jsonb_build_object('id',id,'created_at',created_at,'updated_at',updated_at)"#,
        )
        .bind(fields["code"].as_str().unwrap())
        .bind(fields["label"].as_str().unwrap())
        .bind(fields["description"].as_str().unwrap())
        .bind(&fields["icon"])
        .bind(&fields["catalog"])
        .bind(&fields["capabilities"])
        .bind(&fields["rest_config"])
        .bind(&fields["connection_schema"])
        .bind(Value::Object(values))
        .bind(&fields["task_config"])
        .bind(&fields["file_share_config"])
        .bind(mcp)
        .fetch_optional(connection).await?;
        Ok(saved.map(|saved| {
            let mut value = fields.clone();
            value
                .as_object_mut()
                .unwrap()
                .extend(saved.as_object().unwrap().clone());
            value["can_edit"] = json!(true);
            value["can_disable"] = json!(true);
            value["has_api"] = json!(!fields["rest_config"].is_null());
            value["has_mcp"] = json!(!fields["mcp_config"].is_null());
            if !fields["mcp_config"].is_null()
                && let Some(auth) = value["mcp_config"]["auth"].as_object_mut()
            {
                auth.remove("token_static");
                auth.insert("token_static_configured".into(), json!(false));
            }
            value["has_file_share"] = json!(!fields["file_share_config"].is_null());
            value["has_messenger"] = json!(false);
            value["has_listener"] = json!(false);
            value["has_mail"] = json!(false);
            value["has_calendar"] = json!(false);
            value["desktop_mcp_relay"] = json!(false);
            value["has_function_permissions"] =
                json!(!fields["rest_config"].is_null() || !fields["mcp_config"].is_null());
            value["global_params"] = Value::Object(public);
            value
        }))
    }
}

fn explicit_rest(value: &Value) -> bool {
    value["capabilities"].as_array().is_some_and(|selected| {
        selected.len() == 1
            && selected[0]
                .as_str()
                .is_some_and(|value| value.trim() == REST)
    })
}

fn contains_nul(value: &Value) -> bool {
    match value {
        Value::String(value) => value.contains('\0'),
        Value::Array(values) => values.iter().any(contains_nul),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key.contains('\0') || contains_nul(value)),
        _ => false,
    }
}

fn legacy_protocol_description(value: &str) -> bool {
    static DESCRIPTIONS: OnceLock<HashSet<String>> = OnceLock::new();
    DESCRIPTIONS
        .get_or_init(|| {
            let catalogue: Value = serde_json::from_str(include_str!("protocol_parameters.json"))
                .expect("checked Service protocol catalogue");
            ["mail", "calendar"]
                .iter()
                .flat_map(|domain| {
                    catalogue[*domain]["parameters"]
                        .as_array()
                        .expect("Service protocol parameters")
                        .iter()
                        .map(move |param| {
                            format!(
                                "services.connectionParamDescriptions.{domain}.{}",
                                param["name"]
                                    .as_str()
                                    .expect("Service protocol parameter name"),
                            )
                        })
                })
                .collect()
        })
        .contains(value)
}

fn definition(value: &Value) -> Result<Value, &'static str> {
    let mut result = merge_defaults(
        json!({
            "code": "", "label": "", "description": "", "icon": null, "catalog": null,
            "capabilities": null, "mcp_config": null, "rest_config": null, "file_share_config": null,
            "messenger_config": null, "listener_config": null, "mail_config": null, "calendar_config": null,
            "connection_schema": {"params": {}}, "task_config": null,
        }),
        value,
    );
    result["connection_schema"] = connection_schema(&result["connection_schema"])?;
    result["catalog"] = metadata(&result["catalog"])?;
    if !result["mcp_config"].is_null() {
        result["mcp_config"] = mcp(&result["mcp_config"])?;
    }
    if !result["rest_config"].is_null() {
        result["rest_config"] = rest(&result["rest_config"])?;
    }
    if !result["task_config"].is_null() {
        result["task_config"] = merge_defaults(
            json!({"label": null, "objective": null}),
            &result["task_config"],
        );
    }
    if let Some(selections) = result["capabilities"].as_array_mut() {
        for selection in selections {
            *selection = json!(selection.as_str().unwrap().trim());
        }
    }
    Ok(result)
}

fn version(value: &str) -> Option<[u64; 3]> {
    let mut pieces = value.split('.');
    let parsed = [
        pieces.next()?.parse().ok()?,
        pieces.next()?.parse().ok()?,
        pieces.next()?.parse().ok()?,
    ];
    pieces.next().is_none().then_some(parsed)
}

#[derive(Serialize)]
pub struct Preset {
    definition: Value,
    compatible: bool,
    compatibility: &'static str,
}

impl Preset {
    fn present(value: &Value, host: &str) -> Result<Self, &'static str> {
        let definition = definition(value)?;
        let format = definition["catalog"]["format_version"].as_i64();
        let minimum = definition["catalog"]["minimum_galaris_version"]
            .as_str()
            .and_then(version);
        let reason = if format != Some(1) {
            "format"
        } else if minimum.is_none_or(|minimum| minimum > version(host).unwrap_or([0, 1, 0])) {
            "version"
        } else if !(explicit_rest(&definition) && ServiceDraft::parse(&definition).is_ok()
            || mcp_type(&definition)
                .is_some_and(|capability| definition["capabilities"] == json!([capability]))
                && ServiceDraft::parse_http_mcp(&definition).is_ok())
        {
            "protocol"
        } else {
            "supported"
        };
        Ok(Self {
            definition,
            compatible: reason == "supported",
            compatibility: reason,
        })
    }

    pub fn code(&self) -> &str {
        self.definition["code"]
            .as_str()
            .expect("validated Service code")
    }

    pub fn signed_declarative(value: &Value, host: &str) -> Result<Self, &'static str> {
        let result = Self::present(value, host)?;
        if !result.compatible {
            return Err("Service preset requires an unsupported format, version or protocol");
        }
        Ok(result)
    }

    /// Validate the companion preset of an archive that declares the matching
    /// read-only HTTP file protocol.  This does not create a local Service.
    pub fn signed_http_file(
        value: &Value,
        host: &str,
        allowed: &std::collections::BTreeSet<&str>,
    ) -> Result<Self, &'static str> {
        let definition = ServiceDraft::parse_http_file(value)?.0;
        let minimum = definition["catalog"]["minimum_galaris_version"]
            .as_str()
            .and_then(version);
        let config = &definition["file_share_config"];
        let provider = config["service"]
            .as_str()
            .ok_or("Missing signed file provider binding")?;
        if definition["catalog"]["format_version"].as_i64() != Some(1)
            || minimum.is_none_or(|minimum| minimum > version(host).unwrap_or([0, 1, 0]))
            || !allowed.contains(provider)
            || value["capabilities"].is_null()
        {
            return Err("Unsupported signed HTTP file Service preset");
        }
        Ok(Self {
            definition,
            compatible: true,
            compatibility: "supported",
        })
    }
}

#[derive(Serialize)]
pub struct Catalogue {
    source: &'static str,
    revision: String,
    entries: Vec<Preset>,
    refresh_failed: bool,
}

impl Catalogue {
    pub fn codes(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(Preset::code)
    }

    pub fn extend(&mut self, signed: impl IntoIterator<Item = Preset>) {
        let mut used: HashSet<String> = self.codes().map(str::to_owned).collect();
        self.entries.extend(
            signed
                .into_iter()
                .filter(|entry| used.insert(entry.code().to_owned())),
        );
        self.entries.sort_by_cached_key(|entry| {
            entry.definition["label"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .replace('ß', "ss")
        });
    }
}

const SOURCE: &[(&str, &str)] = &[
    ("qonto.yaml", include_str!("service_catalog/qonto.yaml")),
    (
        "nextcloud.yaml",
        include_str!("service_catalog/nextcloud.yaml"),
    ),
    ("gitlab.yaml", include_str!("service_catalog/gitlab.yaml")),
    ("matrix.yaml", include_str!("service_catalog/matrix.yaml")),
    ("n8n.yaml", include_str!("service_catalog/n8n.yaml")),
    ("redmine.yaml", include_str!("service_catalog/redmine.yaml")),
    (
        "telegram.yaml",
        include_str!("service_catalog/telegram.yaml"),
    ),
    ("suno.yaml", include_str!("service_catalog/suno.yaml")),
];
const SNAPSHOT: &str = "/data/service-catalog/snapshot.json";
const MAX_SNAPSHOT: u64 = 512 * 1024 * 100;

fn bundled() -> Result<Vec<Value>, &'static str> {
    let names = filenames(include_str!("service_catalog/index.yaml"))?;
    if names.len() != SOURCE.len() {
        return Err("Embedded Service catalogue does not match the index");
    }
    let mut used = HashSet::new();
    names
        .iter()
        .map(|name| {
            let source = SOURCE
                .iter()
                .find(|(file, _)| file == name)
                .ok_or("Embedded Service catalogue entry not found")?
                .1;
            let value = catalogue_preset(source)?;
            let code = value["code"].as_str().expect("validated Service code");
            if !used.insert(code.to_owned()) {
                return Err("Duplicate code in the bundled Service catalogue");
            }
            Ok(value)
        })
        .collect()
}

fn snapshot() -> Option<(String, Vec<Value>)> {
    let info = fs::symlink_metadata(SNAPSHOT).ok()?;
    if !info.is_file() || info.len() > MAX_SNAPSHOT {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(SNAPSHOT)
        .ok()?
        .take(MAX_SNAPSHOT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_SNAPSHOT {
        return None;
    }
    let cached: Value = serde_json::from_slice(&bytes).ok()?;
    let revision = cached["revision"].as_str()?.to_owned();
    if cached["source"] != "github"
        || revision.len() != 40
        || !revision
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let entries = cached["entries"].as_array()?;
    if entries.len() > 100 {
        return None;
    }
    let entries = entries
        .iter()
        .map(|entry| {
            let value = &entry["definition"];
            portable(value).ok()?;
            validation::validate(value).ok()?;
            Some(value.clone())
        })
        .collect::<Option<_>>()?;
    Some((revision, entries))
}

/// Read the bundled catalogue and optional pre-existing GitHub snapshot without
/// any network access. The caller supplies signed additions obtained separately.
pub fn local_catalogue(host: &str) -> Result<Catalogue, &'static str> {
    static BUNDLED: OnceLock<Result<Vec<Value>, &'static str>> = OnceLock::new();
    let mut merged = BTreeMap::new();
    for value in BUNDLED
        .get_or_init(bundled)
        .as_ref()
        .map_err(|error| *error)?
    {
        let entry = Preset::present(value, host)?;
        merged.insert(entry.code().to_owned(), entry);
    }
    let mut catalogue = Catalogue {
        source: "bundled",
        revision: "bundled".to_owned(),
        entries: Vec::new(),
        refresh_failed: false,
    };
    if let Some((revision, cached)) = snapshot() {
        if let Ok(checked) = cached
            .iter()
            .map(|entry| Preset::present(entry, host))
            .collect::<Result<Vec<_>, _>>()
        {
            catalogue.revision = revision;
            catalogue.source = "github";
            for entry in checked {
                if entry.compatible || !merged.contains_key(entry.code()) {
                    merged.insert(entry.code().to_owned(), entry);
                }
            }
        }
    }
    catalogue.extend(merged.into_values());
    Ok(catalogue)
}
