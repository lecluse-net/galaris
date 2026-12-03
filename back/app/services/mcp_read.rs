//! Standalone remote MCP reads through a copied signed Service and the
//! agent's current managed Connection. The original catalogue grants no authority.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{Error, Postgres, Row, Transaction, query};
use galaris_params::ParameterEncryption;
use galaris_runtime_protocol::http_transport::endpoint;
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::{
    function_policy::{Account, State, committed},
    mcp_streamable::{Transport, read_client::ReadClient},
    protocol_catalogue::truthy,
    rest_catalogue::ServiceDraft,
};

const MAX_ACCOUNTS: usize = 8;
const MAX_FUNCTIONS: usize = 64;
const MAX_DEFINITION: usize = 8192;
const MAX_BUDGET: Duration = Duration::from_secs(15);
const MAX_LIST_BUDGET: Duration = Duration::from_secs(5);
const REST: &str = "rest_request";

// Select only explicitly configured function names. Matching the complete
// public name avoids guessing a namespace from one underscore-separated prefix.
const CANDIDATES: &str = "SELECT c.id AS connection_id, s.id AS service_id, s.code, s.label,
    s.mcp_config, s.connection_schema, s.global_params, f.name
    FROM public.connections c JOIN public.services s ON s.id=c.service_id
    CROSS JOIN LATERAL (
        SELECT l.function_name AS name FROM public.connection_function_state l
          WHERE l.connection_id=c.id AND l.capability_kind='tool'
        UNION
        SELECT g.function_name AS name FROM public.service_function_state g
          WHERE g.service_id=s.id AND g.capability_kind='tool'
    ) f
    WHERE c.agent_id=$1 AND c.active AND c.singleton_key=0
      AND ((s.capabilities='[\"http.mcp\"]'::jsonb AND s.mcp_config->>'type'='http')
        OR (s.capabilities='[\"sse.mcp\"]'::jsonb AND s.mcp_config->>'type'='sse'))
      AND NULLIF(s.catalog->>'plugin_code','') IS NOT NULL
      AND NULLIF(s.catalog->>'plugin_version','') IS NOT NULL
      AND s.rest_config IS NULL AND s.file_share_config IS NULL AND s.messenger_config IS NULL
      AND s.listener_config IS NULL AND s.mail_config IS NULL AND s.calendar_config IS NULL
      AND ($2::text IS NULL OR s.code || '_' || f.name = $2::text)";
const ORDER_LIMIT: &str = " ORDER BY c.id, f.name LIMIT $3";

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug)]
pub enum Rejection {
    Unavailable,
    Disabled,
    ApprovalRequired,
    Configuration,
    Arguments,
    Changed,
    Transport,
    Storage,
}

impl Rejection {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Unavailable => "No matching read-only MCP tool is available for this agent.",
            Self::Disabled => "This Service function is disabled for the connection.",
            Self::ApprovalRequired => {
                "This Service function requires approval. Standalone MCP reads cannot continue approvals."
            }
            Self::Configuration => {
                "The current MCP Service configuration is not supported or is incomplete."
            }
            Self::Arguments => "Arguments do not match the admitted read-only MCP tool schema.",
            Self::Changed => "The authorized MCP Service or Connection changed during discovery.",
            Self::Transport => {
                "The external MCP read did not return a supported result within its budget."
            }
            Self::Storage => "MCP Service configuration could not be read.",
        }
    }
}

impl From<Error> for Rejection {
    fn from(_: Error) -> Self {
        Self::Storage
    }
}

fn tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

#[derive(PartialEq, Eq)]
struct Configuration {
    transport: Transport,
    url: Url,
    headers: HeaderMap,
    budget: Duration,
    secrets: Vec<String>,
}

impl Configuration {
    fn redact(&self, value: &str) -> String {
        self.secrets.iter().fold(value.to_owned(), |value, secret| {
            value.replace(secret, "[redacted]")
        })
    }

    fn has_secret(&self, value: &Value) -> bool {
        match value {
            Value::String(value) => self.secrets.iter().any(|secret| value.contains(secret)),
            Value::Array(values) => values.iter().any(|value| self.has_secret(value)),
            Value::Object(values) => values.iter().any(|(key, value)| {
                self.secrets.iter().any(|secret| key.contains(secret)) || self.has_secret(value)
            }),
            _ => false,
        }
    }

    fn insert_header(headers: &mut HeaderMap, name: &str, value: &str) -> Result<(), Rejection> {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| Rejection::Configuration)?;
        if matches!(
            name.as_str(),
            "host"
                | "cookie"
                | "origin"
                | "connection"
                | "keep-alive"
                | "content-type"
                | "content-length"
                | "content-encoding"
                | "transfer-encoding"
                | "upgrade"
                | "te"
                | "trailer"
                | "accept"
                | "accept-encoding"
        ) || name.as_str().starts_with("mcp-")
            || name.as_str().starts_with("proxy-")
        {
            return Err(Rejection::Configuration);
        }
        let mut value = HeaderValue::from_str(value).map_err(|_| Rejection::Configuration)?;
        value.set_sensitive(true);
        headers.insert(name, value);
        Ok(())
    }
}

async fn configuration(
    tx: &mut Tx<'_>,
    row: &galaris_database::PgRow,
    connection: i32,
    code: &str,
    encryption: Option<&ParameterEncryption>,
) -> Result<Configuration, Rejection> {
    let invalid = || Rejection::Configuration;
    let mcp_config: Value = row.try_get("mcp_config")?;
    let (transport, capability) = match mcp_config["type"].as_str() {
        Some("http") => (Transport::Streamable, "http.mcp"),
        Some("sse") => (Transport::Sse, "sse.mcp"),
        _ => return Err(invalid()),
    };
    let draft = ServiceDraft::parse_http_mcp(&json!({
        "code":code, "label":row.try_get::<&str,_>("label")?, "capabilities":[capability],
        "mcp_config":mcp_config,
        "connection_schema":row.try_get::<Value,_>("connection_schema")?,
    }))
    .map_err(|_| invalid())?;
    let fields = draft.definition();
    let definitions = fields["connection_schema"]["params"]
        .as_object()
        .ok_or_else(invalid)?;
    let config = &fields["mcp_config"];
    let name = |field: &Value| {
        field
            .as_str()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    let global: Option<Value> = row.try_get("global_params")?;
    let global = global.unwrap_or(Value::Null);
    let locals: BTreeMap<String, Option<String>> = query(
        "SELECT param_name,param_value FROM public.connection_params
         WHERE connection_id=$1 AND param_name=ANY($2)",
    )
    .bind(connection)
    .bind(definitions.keys().cloned().collect::<Vec<_>>())
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|row| Ok((row.try_get(0)?, row.try_get(1)?)))
    .collect::<Result<_, Error>>()?;
    let current = |reference: &str| -> Result<String, Rejection> {
        let definition = definitions.get(reference).ok_or_else(invalid)?;
        let override_ = locals
            .get(reference)
            .and_then(Option::as_deref)
            .filter(|value| !value.is_empty());
        let entry = &global[reference];
        let inherited = entry["value"].as_str().filter(|value| !value.is_empty());
        let stored = if inherited.is_some() && truthy(&entry["forced"]) {
            inherited
        } else {
            override_.or(inherited)
        }
        .ok_or_else(invalid)?;
        if stored.starts_with("gAAAA") {
            return encryption
                .and_then(|key| key.decrypt_credential(stored).ok())
                .filter(|value| !value.is_empty() && value.len() <= 8192)
                .ok_or_else(invalid);
        }
        if stored.len() > 8192 || (definition["type"] == "password" && stored == "********") {
            return Err(invalid());
        }
        Ok(stored.to_owned())
    };
    let raw = config["url"].as_str().ok_or_else(invalid)?;
    let mut resolved = String::new();
    let mut rest = raw;
    let mut credentials = BTreeSet::new();
    while let Some((before, after)) = rest.split_once("${connection:") {
        let (reference, tail) = after.split_once('}').ok_or_else(invalid)?;
        // A password must never choose the endpoint. Query auth is separate.
        if definitions[reference]["type"] != "string" {
            return Err(invalid());
        }
        resolved.push_str(before);
        resolved.push_str(&current(reference)?);
        rest = tail;
        if resolved.len() > 8192 {
            return Err(invalid());
        }
    }
    resolved.push_str(rest);
    let mut url = endpoint(&resolved).map_err(|_| invalid())?;
    if resolved.len() > 8192 || url.query().is_some() {
        return Err(invalid());
    }
    let mut headers = HeaderMap::new();
    let auth = &config["auth"];
    let kind = name(&auth["type"])?;
    let token = if matches!(kind.as_str(), "bearer" | "header") || auth["url_param"].is_string() {
        let value = current(&name(&auth["param"])?)?;
        credentials.insert(value.clone());
        Some(value)
    } else {
        None
    };
    match kind.as_str() {
        "none" => (),
        "bearer" => Configuration::insert_header(
            &mut headers,
            "authorization",
            &format!("Bearer {}", token.as_deref().ok_or_else(invalid)?),
        )?,
        "header" => Configuration::insert_header(
            &mut headers,
            &name(&auth["header_name"])?,
            token.as_deref().ok_or_else(invalid)?,
        )?,
        "basic" => {
            let login = current(&name(&auth["login_param"])?)?;
            let password = current(&name(&auth["password_param"])?)?;
            let encoded = STANDARD.encode(format!("{login}:{password}"));
            Configuration::insert_header(
                &mut headers,
                "authorization",
                &format!("Basic {encoded}"),
            )?;
            credentials.extend([password, encoded]);
        }
        _ => return Err(invalid()),
    }
    if let Some(parameter) = auth["url_param"].as_str() {
        url.query_pairs_mut()
            .append_pair(parameter, token.as_deref().ok_or_else(invalid)?);
    }
    let mut secrets: Vec<_> = credentials
        .into_iter()
        .flat_map(|secret| {
            let encoded = reqwest::Url::parse("https://parameter.invalid")
                .ok()
                .map(|mut url| {
                    url.query_pairs_mut().append_pair("k", &secret);
                    url.query()
                        .unwrap_or_default()
                        .trim_start_matches("k=")
                        .to_owned()
                })
                .unwrap_or_default();
            [encoded.replace('+', "%20"), encoded, secret]
        })
        .filter(|secret| !secret.is_empty())
        .collect();
    secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    secrets.dedup();
    let budget = Duration::from_secs(
        config["timeout"]
            .as_u64()
            .filter(|seconds| *seconds > 0)
            .ok_or_else(invalid)?,
    )
    .min(MAX_BUDGET);
    Ok(Configuration {
        transport,
        url,
        headers,
        budget,
        secrets,
    })
}

pub struct Binding {
    agent: i32,
    service: i32,
    connection: i32,
    namespace: String,
    names: BTreeSet<String>,
    config: Configuration,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReadScope {
    pub service_id: i32,
    pub connection_id: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadTransport {
    #[default]
    Streamable,
    Sse,
}

impl ReadTransport {
    pub(crate) fn is_streamable(&self) -> bool {
        *self == Self::Streamable
    }

    fn client(self) -> Transport {
        match self {
            Self::Streamable => Transport::Streamable,
            Self::Sse => Transport::Sse,
        }
    }
}

impl Binding {
    pub fn scope(&self) -> ReadScope {
        ReadScope {
            service_id: self.service,
            connection_id: self.connection,
        }
    }

    /// The precise account and effective configuration authorized before discovery.
    pub fn matches(&self, refreshed: &Self) -> bool {
        self.agent == refreshed.agent
            && self.service == refreshed.service
            && self.connection == refreshed.connection
            && self.namespace == refreshed.namespace
            && self.names == refreshed.names
            && self.config == refreshed.config
    }

    /// Opaque version witness for an encrypted owner checkpoint. It binds the
    /// effective Connection settings without exporting a URL or credentials.
    pub fn configuration_witness(&self) -> [u8; 32] {
        use ring::digest::{Context, SHA256};
        let mut digest = Context::new(&SHA256);
        let mut field = |bytes: &[u8]| {
            digest.update(&(bytes.len() as u64).to_be_bytes());
            digest.update(bytes);
        };
        field(b"galaris-mcp-read-binding/v1");
        field(&self.agent.to_be_bytes());
        field(&self.service.to_be_bytes());
        field(&self.connection.to_be_bytes());
        field(self.namespace.as_bytes());
        for name in &self.names { field(name.as_bytes()); }
        field(b"configuration");
        field(match self.config.transport { Transport::Streamable => b"http", Transport::Sse => b"sse" });
        field(self.config.url.as_str().as_bytes());
        field(&self.config.budget.as_nanos().to_be_bytes());
        let headers = self.config.headers.keys().map(HeaderName::as_str).collect::<BTreeSet<_>>();
        for name in headers {
            field(b"header");
            field(name.as_bytes());
            for value in self.config.headers.get_all(name).iter() { field(value.as_bytes()); }
        }
        field(b"redaction");
        for secret in &self.config.secrets { field(secret.as_bytes()); }
        digest.finish().as_ref().try_into().expect("SHA-256 size")
    }

    fn public_name(&self, raw: &str) -> String {
        format!("{}_{raw}", self.namespace)
    }
}

async fn policy(
    tx: &mut Tx<'_>,
    row: &galaris_database::PgRow,
    agent: i32,
    tool: &str,
) -> Result<(), Rejection> {
    let account = Account {
        connection: row.try_get("connection_id")?,
        service: row.try_get("service_id")?,
        agent,
    };
    match committed(tx, account, tool, "tool", State::Ask)
        .await?
        .map(|decision| decision.state)
    {
        Some(State::Enabled) => Ok(()),
        Some(State::Ask) => Err(Rejection::ApprovalRequired),
        Some(State::Disabled) => Err(Rejection::Disabled),
        None => Err(Rejection::Unavailable),
    }
}

async fn binding(
    tx: &mut Tx<'_>,
    row: &galaris_database::PgRow,
    agent: i32,
    key: Option<&ParameterEncryption>,
) -> Result<Binding, Rejection> {
    let connection = row.try_get("connection_id")?;
    let namespace = row.try_get::<String, _>("code")?;
    Ok(Binding {
        agent,
        connection,
        service: row.try_get("service_id")?,
        config: configuration(tx, row, connection, &namespace, key).await?,
        namespace,
        names: BTreeSet::new(),
    })
}

pub async fn prepare_call(
    tx: &mut Tx<'_>,
    agent: i32,
    public: &str,
    key: Option<&ParameterEncryption>,
) -> Result<Binding, Rejection> {
    if !tool_name(public) || public == REST {
        return Err(Rejection::Unavailable);
    }
    let rows = query(&format!("{CANDIDATES}{ORDER_LIMIT}"))
        .bind(agent)
        .bind(public)
        .bind(2_i64)
        .fetch_all(&mut **tx)
        .await?;
    let [row] = rows.as_slice() else {
        return Err(Rejection::Unavailable);
    };
    single_call(tx, row, agent, key).await
}

/// A Process recheck is tied to the exact Service and account first resolved.
/// The live catalogue supplies a second read-only check, never the allowlist.
pub async fn prepare_streamable_bound(
    tx: &mut Tx<'_>,
    agent: i32,
    public: &str,
    key: Option<&ParameterEncryption>,
    expected: Option<ReadScope>,
) -> Result<Binding, Rejection> {
    prepare_bound(tx, agent, public, key, expected, ReadTransport::Streamable).await
}

/// A Chat read preserves the transport, Service and Connection sealed by the
/// original admission. The pre-existing Process profile remains HTTP-only.
pub async fn prepare_conversation_bound(
    tx: &mut Tx<'_>,
    agent: i32,
    public: &str,
    key: &ParameterEncryption,
    expected: ReadScope,
    transport: ReadTransport,
) -> Result<Binding, Rejection> {
    prepare_bound(tx, agent, public, Some(key), Some(expected), transport).await
}

async fn prepare_bound(
    tx: &mut Tx<'_>,
    agent: i32,
    public: &str,
    key: Option<&ParameterEncryption>,
    expected: Option<ReadScope>,
    transport: ReadTransport,
) -> Result<Binding, Rejection> {
    if !tool_name(public) || public == REST {
        return Err(Rejection::Unavailable);
    }
    let statement = format!(
        "{CANDIDATES} AND ($4::integer IS NULL OR s.id=$4)
            AND ($5::integer IS NULL OR c.id=$5){ORDER_LIMIT} FOR SHARE OF c,s"
    );
    let rows = query(&statement)
        .bind(agent)
        .bind(public)
        .bind(2_i64)
        .bind(expected.map(|scope| scope.service_id))
        .bind(expected.map(|scope| scope.connection_id))
        .fetch_all(&mut **tx)
        .await?;
    let [row] = rows.as_slice() else {
        return Err(Rejection::Unavailable);
    };
    let bound = single_call(tx, row, agent, key).await?;
    if bound.config.transport != transport.client() {
        return Err(Rejection::Unavailable);
    }
    Ok(bound)
}

async fn single_call(
    tx: &mut Tx<'_>,
    row: &galaris_database::PgRow,
    agent: i32,
    key: Option<&ParameterEncryption>,
) -> Result<Binding, Rejection> {
    let raw = row.try_get::<String, _>("name")?;
    if !tool_name(&raw) {
        return Err(Rejection::Unavailable);
    }
    policy(tx, row, agent, &raw).await?;
    let mut b = binding(tx, row, agent, key).await?;
    b.names.insert(raw);
    Ok(b)
}

pub async fn prepare_list(
    tx: &mut Tx<'_>,
    agent: i32,
    key: Option<&ParameterEncryption>,
) -> Result<Vec<Binding>, Rejection> {
    let rows = query(&format!("{CANDIDATES}{ORDER_LIMIT}"))
        .bind(agent)
        .bind(Option::<&str>::None)
        .bind((MAX_FUNCTIONS + 1) as i64)
        .fetch_all(&mut **tx)
        .await?;
    if rows.len() > MAX_FUNCTIONS {
        return Ok(Vec::new());
    }
    let mut counts = BTreeMap::<String, usize>::new();
    for row in &rows {
        let code: &str = row.try_get("code")?;
        let raw: &str = row.try_get("name")?;
        *counts.entry(format!("{code}_{raw}")).or_default() += 1;
    }
    let mut accounts = BTreeMap::<i32, (Vec<String>, _)>::new();
    for row in &rows {
        let code: &str = row.try_get("code")?;
        let raw: &str = row.try_get("name")?;
        let public = format!("{code}_{raw}");
        if public == REST || !tool_name(&public) || !tool_name(raw) || counts[&public] != 1 {
            continue;
        }
        match policy(tx, row, agent, raw).await {
            Ok(()) => accounts
                .entry(row.try_get("connection_id")?)
                .or_insert_with(|| (Vec::new(), row))
                .0
                .push(raw.to_owned()),
            Err(Rejection::Storage) => return Err(Rejection::Storage),
            Err(_) => (),
        }
    }
    if accounts.len() > MAX_ACCOUNTS {
        return Ok(Vec::new());
    }
    let mut bindings = Vec::new();
    for (_, (names, row)) in accounts {
        match binding(tx, row, agent, key).await {
            Ok(mut b) => {
                b.names.extend(names);
                bindings.push(b);
            }
            Err(Rejection::Storage) => return Err(Rejection::Storage),
            Err(_) => (),
        }
    }
    Ok(bindings)
}

// Validate the schema before publishing it, then apply the same bounded dialect
// to arguments. Decline unsupported keywords instead of weakening validation.
fn admits(schema: &Value, value: Option<&Value>, depth: usize) -> bool {
    let Some(fields) = schema.as_object() else {
        return false;
    };
    if depth > 8 {
        return false;
    }
    if let Some(alternatives) = fields.get("anyOf") {
        return fields.keys().all(|key| {
            matches!(key.as_str(), "anyOf" | "title" | "description" | "default" | "examples")
        }) && admits_nullable_text(alternatives, value, depth + 1);
    }
    let kind = schema["type"].as_str().unwrap_or_default();
    if !fields.keys().all(|key| {
        matches!(
            key.as_str(),
            "type" | "title" | "description" | "default" | "examples"
        ) || match kind {
            "object" => matches!(
                key.as_str(),
                "properties" | "required" | "additionalProperties"
            ),
            "array" => matches!(key.as_str(), "items" | "minItems" | "maxItems"),
            "string" => matches!(key.as_str(), "minLength" | "maxLength" | "enum"),
            _ => false,
        }
    }) {
        return false;
    }
    let within = |size: Option<usize>, min: &str, max: &str| {
        let bound = |key| match schema.get(key) {
            None => Some(None),
            Some(n) => n.as_u64().map(Some),
        };
        match (bound(min), bound(max)) {
            (Some(min), Some(max)) => {
                min.zip(max).is_none_or(|(a, b)| a <= b)
                    && size.is_none_or(|size| {
                        min.is_none_or(|min| size as u64 >= min)
                            && max.is_none_or(|max| size as u64 <= max)
                    })
            }
            _ => false,
        }
    };
    match kind {
        "object" => {
            let Some(properties) = schema["properties"].as_object() else {
                return false;
            };
            if schema["additionalProperties"] != false
                || value.is_some_and(|value| !value.is_object())
            {
                return false;
            }
            if let Some(required) = schema.get("required") {
                let Some(required) = required.as_array() else {
                    return false;
                };
                let mut unique = BTreeSet::new();
                if !required.iter().all(|raw| {
                    raw.as_str().is_some_and(|name| {
                        unique.insert(name)
                            && properties.contains_key(name)
                            && value.is_none_or(|value| value.get(name).is_some())
                    })
                }) {
                    return false;
                }
            }
            if value
                .and_then(Value::as_object)
                .is_some_and(|value| value.keys().any(|name| !properties.contains_key(name)))
            {
                return false;
            }
            properties.iter().all(|(name, child)| {
                admits(child, value.and_then(|value| value.get(name)), depth + 1)
            })
        }
        "array" => {
            let values = value.and_then(Value::as_array);
            value.is_none_or(Value::is_array)
                && within(values.map(Vec::len), "minItems", "maxItems")
                && admits(&schema["items"], None, depth + 1)
                && values.is_none_or(|values| {
                    values
                        .iter()
                        .all(|value| admits(&schema["items"], Some(value), depth + 1))
                })
        }
        "string" => {
            value.is_none_or(Value::is_string)
                && within(
                    value.and_then(Value::as_str).map(|s| s.chars().count()),
                    "minLength",
                    "maxLength",
                )
                && admits_string_enum(schema.get("enum"), value)
        }
        "boolean" => value.is_none_or(Value::is_boolean),
        "number" => value.is_none_or(Value::is_number),
        "integer" => {
            value.is_none_or(|value| value.as_f64().is_some_and(|value| value.fract() == 0.0))
        }
        "null" => value.is_none_or(Value::is_null),
        _ => false,
    }
}

// Optional text from MCP generators is frequently represented as string | null.
// Prove both branches even for a missing or null value. The enclosing object
// alone determines whether omission is allowed; defaults are never injected.
fn admits_nullable_text(alternatives: &Value, value: Option<&Value>, depth: usize) -> bool {
    let Some([first, second]) = alternatives.as_array().map(Vec::as_slice) else {
        return false;
    };
    let (text, null) = match (first["type"].as_str(), second["type"].as_str()) {
        (Some("string"), Some("null")) => (first, second),
        (Some("null"), Some("string")) => (second, first),
        _ => return false,
    };
    admits(null, None, depth)
        && admits(text, None, depth)
        && value.is_none_or(|value| value.is_null() || admits(text, Some(value), depth))
}

// The only admitted enumeration is a nonempty set of exact string values.
// Validate the full set in discovery, even when no argument exists yet.
fn admits_string_enum(options: Option<&Value>, value: Option<&Value>) -> bool {
    let Some(options) = options else {
        return true;
    };
    let Some(entries) = options.as_array().filter(|entries| !entries.is_empty()) else {
        return false;
    };
    let choices: BTreeSet<_> = entries.iter().filter_map(Value::as_str).collect();
    choices.len() == entries.len()
        && value.is_none_or(|value| value.as_str().is_some_and(|text| choices.contains(text)))
}

fn tool<'a>(tools: &'a [Value], raw: &str, config: &Configuration) -> Option<&'a Value> {
    let mut matches = tools.iter().filter(|tool| tool["name"] == raw);
    let tool = matches.next()?;
    let annotations = &tool["annotations"];
    if matches.next().is_some()
        || annotations["readOnlyHint"] != true
        || annotations["destructiveHint"] == true
        || (annotations.get("destructiveHint").is_some() && annotations["destructiveHint"] != false)
        || tool["inputSchema"]["type"] != "object"
        || serde_json::to_vec(tool).ok()?.len() > MAX_DEFINITION
        || !admits(&tool["inputSchema"], None, 0)
        || config.has_secret(&tool["inputSchema"])
        || config.secrets.iter().any(|secret| raw.contains(secret))
    {
        return None;
    }
    Some(tool)
}

fn description(binding: &Binding, raw: &str, tool: &Value) -> Value {
    json!({"name":binding.public_name(raw),
        "description":binding.config.redact(tool["description"].as_str().unwrap_or_default()),
        "inputSchema":tool["inputSchema"], "annotations":{"readOnlyHint":true,"destructiveHint":false}})
}

pub async fn list(bindings: Vec<Binding>) -> Vec<Value> {
    let mut work = JoinSet::new();
    for b in bindings {
        work.spawn(async move {
            let Some(mut client) = ReadClient::start(&b.config.url, &b.config.headers, b.config.budget.min(MAX_LIST_BUDGET), b.config.transport).await else {
                return Vec::new();
            };
            let items = client.catalogue().await.unwrap_or_default();
            client.close().await;
            b.names.iter().filter_map(|raw| {
                let tool = tool(&items, raw, &b.config)?;
                Some(json!({"name":b.public_name(raw),"description":b.config.redact(tool["description"].as_str().unwrap_or_default()),
                    "inputSchema":tool["inputSchema"], "annotations":{"readOnlyHint":true,"destructiveHint":false}}))
            }).collect()
        });
    }
    let mut tools = Vec::new();
    while let Some(result) = work.join_next().await {
        if let Ok(result) = result {
            tools.extend(result);
        }
    }
    tools.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    tools
}

pub struct AdmittedRead {
    binding: Binding,
    client: ReadClient,
    raw: String,
    arguments: Value,
    definition: Value,
}

impl Binding {
    /// Discover a single exact configured definition, with no tool invocation.
    pub async fn describe_single(&self) -> Result<Value, Rejection> {
        if self.names.len() != 1 { return Err(Rejection::Unavailable); }
        let raw = self.names.first().ok_or(Rejection::Unavailable)?;
        let mut client = ReadClient::start(&self.config.url, &self.config.headers,
            self.config.budget.min(MAX_LIST_BUDGET), self.config.transport).await.ok_or(Rejection::Transport)?;
        let catalogue = client.catalogue().await;
        client.close().await;
        let catalogue = catalogue.ok_or(Rejection::Transport)?;
        let chosen = tool(&catalogue, raw, &self.config).ok_or(Rejection::Unavailable)?;
        Ok(description(self, raw, chosen))
    }

    /// No tool call is sent until the caller revalidates current authority against this binding.
    pub async fn discover(self, arguments: Value) -> Result<AdmittedRead, Rejection> {
        self.discover_with_budget(arguments, MAX_BUDGET, Duration::ZERO)
            .await
    }

    /// Bounds discovery and the read together, reserving a separate optional
    /// close window for a stateful HTTP session whose read timed out.
    pub async fn discover_with_budget(
        self,
        arguments: Value,
        work: Duration,
        close_grace: Duration,
    ) -> Result<AdmittedRead, Rejection> {
        let arguments = if arguments.is_null() {
            json!({})
        } else {
            arguments
        };
        if !arguments.is_object() {
            return Err(Rejection::Arguments);
        }
        let raw = self.names.first().ok_or(Rejection::Unavailable)?.clone();
        let mut client = ReadClient::start_with_cleanup(
            &self.config.url,
            &self.config.headers,
            self.config.budget.min(work),
            self.config.transport,
            close_grace,
        )
        .await
        .ok_or(Rejection::Transport)?;
        let admission = client
            .catalogue()
            .await
            .ok_or(Rejection::Transport)
            .and_then(|tools| {
                let chosen = tool(&tools, &raw, &self.config).ok_or(Rejection::Unavailable)?;
                if !admits(&chosen["inputSchema"], Some(&arguments), 0) {
                    return Err(Rejection::Arguments);
                }
                Ok(description(&self, &raw, chosen))
            });
        let definition = match admission {
            Ok(definition) => definition,
            Err(error) => { client.close().await; return Err(error); }
        };
        Ok(AdmittedRead {
            binding: self,
            client,
            raw,
            arguments,
            definition,
        })
    }
}

impl AdmittedRead {
    pub fn definition(&self) -> &Value { &self.definition }

    pub fn matches(&self, refreshed: &Binding) -> bool {
        self.binding.matches(refreshed)
    }

    pub async fn close(self) {
        self.client.close().await;
    }

    pub async fn execute(self, refreshed: Binding) -> Result<Value, Rejection> {
        if !self.binding.matches(&refreshed) {
            self.close().await;
            return Err(Rejection::Changed);
        }
        let result = self
            .client
            .call(&self.raw, self.arguments)
            .await
            .ok_or(Rejection::Transport)?;
        let config = &refreshed.config;
        let content = result["content"]
            .as_array()
            .ok_or(Rejection::Transport)?
            .iter()
            .map(
                |item| match (item["type"].as_str(), item["text"].as_str()) {
                    (Some("text"), Some(text)) => {
                        Ok(json!({"type":"text","text":config.redact(text)}))
                    }
                    _ => Err(Rejection::Transport),
                },
            )
            .collect::<Result<Vec<_>, _>>()?;
        let mut output =
            json!({"content":content,"isError":result["isError"].as_bool().unwrap_or(false)});
        if let Some(structured) = result.get("structuredContent") {
            if !structured.is_object() {
                return Err(Rejection::Transport);
            }
            // An arbitrary provider object may use a credential as a key.
            // Omit that field as a whole rather than inventing new result keys.
            if !config.has_secret(structured) {
                output["structuredContent"] = structured.clone();
            }
        }
        Ok(output)
    }
}
