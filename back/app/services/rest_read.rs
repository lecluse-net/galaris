//! Standalone, authorized read subset of the ordinary `rest_request` tool.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{Error, Postgres, Row, Transaction, query};
use galaris_params::ParameterEncryption;
use galaris_runtime_protocol::http_transport::{client_builder, endpoint};
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    function_policy::{self, Account, State},
    protocol_catalogue::truthy,
    rest_catalogue::ServiceDraft,
};

const TOOL: &str = "rest_request";
const TRANSPORT_HEADERS: &[&str] = &["host", "content-length", "transfer-encoding", "connection"];

const SERVICES: &str = "FROM public.connections c JOIN public.services s ON s.id=c.service_id
    WHERE c.agent_id=$1 AND c.active AND c.singleton_key=0 AND s.rest_config IS NOT NULL
      AND s.capabilities='[\"rest.api\"]'::jsonb AND s.mcp_config IS NULL
      AND s.file_share_config IS NULL AND s.messenger_config IS NULL AND s.listener_config IS NULL
      AND s.mail_config IS NULL AND s.calendar_config IS NULL";

#[derive(Debug)]
pub enum Rejection {
    Invalid(&'static str),
    Unavailable,
    Disabled,
    ApprovalRequired,
    Transport(&'static str),
    Storage,
}

impl Rejection {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Invalid(reason) | Self::Transport(reason) => reason,
            Self::Unavailable => "No matching Service account is available for this agent.",
            Self::Disabled => "This Service function is disabled for the connection.",
            Self::ApprovalRequired => {
                "This Service function requires approval. Standalone REST reads cannot request or continue approvals."
            }
            Self::Storage => "REST Service configuration could not be read.",
        }
    }
}

impl From<Error> for Rejection {
    fn from(_: Error) -> Self {
        Self::Storage
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    service_code: String,
    request: ReadRequest,
    account_email: Option<String>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ReadRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    params: BTreeMap<String, Query>,
}

impl Default for ReadRequest {
    fn default() -> Self {
        Self {
            method: "GET".into(),
            path: String::new(),
            headers: BTreeMap::new(),
            params: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Query {
    Text(String),
    Number(serde_json::Number),
    Flag(bool),
    Repeated(Vec<String>),
}

impl Query {
    fn append(self, pairs: &mut Vec<(String, String)>, name: String) {
        match self {
            Self::Text(value) => pairs.push((name, value)),
            Self::Number(value) => pairs.push((name, value.to_string())),
            Self::Flag(value) => pairs.push((name, value.to_string())),
            Self::Repeated(values) => {
                pairs.extend(values.into_iter().map(|value| (name.clone(), value)))
            }
        }
    }
}

type Tx<'a> = Transaction<'a, Postgres>;

fn tool_schema() -> Value {
    json!({
        "type": "object", "required": ["service_code", "request"], "additionalProperties": false,
        "properties": {
            "service_code": {"type": "string"},
            "account_email": {"type": ["string", "null"]},
            "request": {"type":"object", "additionalProperties": false, "properties": {
                "method": {"type":"string", "enum":["GET"], "default":"GET"},
                "path": {"type":"string", "maxLength":8192, "default":""},
                "headers": {"type":"object", "additionalProperties":{"type":"string"}},
                "params": {"type":"object", "additionalProperties":{"anyOf":[
                    {"type":"string"}, {"type":"number"}, {"type":"boolean"},
                    {"type":"array", "items":{"type":"string"}}
                ]}}
            }}
        }
    })
}

pub async fn available_tool(tx: &mut Tx<'_>, agent: i32) -> Result<Option<Value>, Error> {
    let rows = query(&format!(
        "SELECT c.id AS connection_id, s.id AS service_id, s.code
        {SERVICES} ORDER BY s.code LIMIT 256"
    ))
    .bind(agent)
    .fetch_all(&mut **tx)
    .await?;
    let mut codes = BTreeSet::new();
    for row in rows {
        let account = Account {
            connection: row.try_get("connection_id")?,
            service: row.try_get("service_id")?,
            agent,
        };
        if function_policy::committed(tx, account, TOOL, "tool", State::Ask)
            .await?
            .is_some_and(|decision| decision.state == State::Enabled)
        {
            codes.insert(row.try_get::<String, _>("code")?);
        }
    }
    if codes.is_empty() {
        return Ok(None);
    }
    let description = format!(
        "Read a relative path from a configured REST Service. This standalone tool supports GET without a body. Available service_code values: {}.",
        codes.into_iter().collect::<Vec<_>>().join(", ")
    );
    Ok(Some(
        json!({"name": TOOL, "description": description, "inputSchema": tool_schema(),
        "outputSchema":{"type":"object","required":["status_code","headers","body"],"properties":{
            "status_code":{"type":"integer"}, "headers":{"type":"object","additionalProperties":{"type":"string"}}, "body":{}
        }}}),
    ))
}

fn decoded_path(path: &str) -> Option<String> {
    let mut value = path.as_bytes().to_vec();
    for _ in 0..8 {
        if !value.contains(&b'%') {
            break;
        }
        let mut next = Vec::with_capacity(value.len());
        let mut bytes = value.iter().copied();
        while let Some(byte) = bytes.next() {
            if byte == b'%' {
                let high = bytes.next().and_then(|byte| (byte as char).to_digit(16))?;
                let low = bytes.next().and_then(|byte| (byte as char).to_digit(16))?;
                next.push((high * 16 + low) as u8);
            } else {
                next.push(byte);
            }
        }
        value = next;
    }
    String::from_utf8(value).ok()
}

fn request_url(base: &str, path: &str) -> Result<Url, Rejection> {
    let invalid = || Rejection::Invalid("Invalid REST destination or relative path");
    let parsed = endpoint(base).map_err(|_| invalid())?;
    if parsed.port() == Some(0)
        || parsed.query().is_some()
        || base.contains('\\')
        || base
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(invalid());
    }
    if path.chars().count() > 8192 {
        return Err(invalid());
    }
    let decoded = decoded_path(path).ok_or_else(invalid)?;
    if decoded.starts_with("//")
        || decoded.contains(['?', '#', '\\', '%'])
        || decoded.chars().any(|character| character < '\u{20}')
        || decoded.split('/').any(|part| matches!(part, "." | ".."))
        || (!decoded.starts_with('/')
            && decoded
                .split('/')
                .next()
                .is_some_and(|head| head.contains(':')))
    {
        return Err(invalid());
    }
    let outgoing = endpoint(&format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    ))
    .map_err(|_| invalid())?;
    if outgoing.origin() != parsed.origin() || outgoing.query().is_some() {
        return Err(invalid());
    }
    Ok(outgoing)
}

fn wire_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), Rejection> {
    let invalid = || Rejection::Invalid("Invalid REST request or connection header");
    let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid())?;
    if TRANSPORT_HEADERS.contains(&name.as_str()) || !value.is_ascii() {
        return Err(invalid());
    }
    let value = HeaderValue::from_str(value).map_err(|_| invalid())?;
    Ok((name, value))
}

fn credential(
    value: &str,
    secret: bool,
    key: Option<&ParameterEncryption>,
) -> Result<String, Rejection> {
    if value.starts_with("gAAAA") {
        return key
            .and_then(|key| key.decrypt_credential(value).ok())
            .ok_or(Rejection::Invalid(
                "A REST connection credential is unavailable",
            ));
    }
    if secret && value == "********" {
        return Err(Rejection::Invalid(
            "A REST connection credential is unavailable",
        ));
    }
    Ok(value.to_owned())
}

pub struct PreparedRead {
    connection_id: i32,
    url: Url,
    headers: HeaderMap,
    timeout: Duration,
    limit: usize,
    secrets: Redaction,
}

pub async fn prepare(
    tx: &mut Tx<'_>,
    agent: i32,
    arguments: Value,
    key: Option<&ParameterEncryption>,
) -> Result<PreparedRead, Rejection> {
    prepare_inner(tx, agent, arguments, key, None, false).await
}

/// Prepare in the caller's effect-admission transaction. A recheck must
/// resolve the original account, never a fallback for the same Service.
pub async fn prepare_bound(
    tx: &mut Tx<'_>,
    agent: i32,
    arguments: Value,
    key: Option<&ParameterEncryption>,
    expected_connection: Option<i32>,
) -> Result<PreparedRead, Rejection> {
    prepare_inner(tx, agent, arguments, key, expected_connection, true).await
}

async fn prepare_inner(
    tx: &mut Tx<'_>,
    agent: i32,
    arguments: Value,
    key: Option<&ParameterEncryption>,
    expected_connection: Option<i32>,
    lock_account: bool,
) -> Result<PreparedRead, Rejection> {
    let args: Arguments = serde_json::from_value(arguments)
        .map_err(|_| Rejection::Invalid("This standalone REST tool supports GET without a body"))?;
    if args.request.method != "GET" {
        return Err(Rejection::Invalid(
            "This standalone REST tool supports GET without a body",
        ));
    }
    if args.account_email.is_some()
        || args.service_code.is_empty()
        || args.service_code.chars().count() > 100
    {
        return Err(Rejection::Unavailable);
    }
    let tail = if lock_account {
        " FOR SHARE OF c,s"
    } else {
        ""
    };
    let rows = query(&format!(
        "SELECT c.id AS connection_id, s.id AS service_id, s.label,
        s.capabilities, s.rest_config, s.connection_schema, s.global_params
        {SERVICES} AND s.code=$2 AND ($3::integer IS NULL OR c.id=$3) ORDER BY c.id LIMIT 2{tail}"
    ))
    .bind(agent)
    .bind(&args.service_code)
    .bind(expected_connection)
    .fetch_all(&mut **tx)
    .await?;
    let [row] = rows.as_slice() else {
        return Err(Rejection::Unavailable);
    };
    let connection = row.try_get("connection_id")?;
    let account = Account {
        connection,
        service: row.try_get("service_id")?,
        agent,
    };
    let decision = function_policy::committed(tx, account, TOOL, "tool", State::Ask).await?;
    match decision.map(|decision| decision.state) {
        None => return Err(Rejection::Unavailable),
        Some(State::Disabled) => return Err(Rejection::Disabled),
        Some(State::Ask) => return Err(Rejection::ApprovalRequired),
        Some(State::Enabled) => (),
    }
    let invalid = || Rejection::Invalid("Invalid REST Service configuration");
    let draft = ServiceDraft::parse(
        &json!({"code": args.service_code, "label": row.try_get::<&str,_>("label")?,
            "capabilities": row.try_get::<Value,_>("capabilities")?,
            "rest_config": row.try_get::<Value,_>("rest_config")?,
            "connection_schema": row.try_get::<Value,_>("connection_schema")?,
        }),
    )
    .map_err(|_| invalid())?;
    let draft = draft.definition();
    let definitions = draft["connection_schema"]["params"]
        .as_object()
        .ok_or_else(invalid)?;
    let config = &draft["rest_config"];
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
    let mut settings = BTreeMap::new();
    let mut secrets = BTreeSet::new();
    for (name, definition) in definitions {
        if name == "services.management_scope" {
            continue;
        }
        let entry = &global[name];
        let inherited = entry["value"].as_str().filter(|value| !value.is_empty());
        let local = locals
            .get(name)
            .and_then(Option::as_deref)
            .filter(|value| !value.is_empty());
        let stored = if inherited.is_some() && truthy(&entry["forced"]) {
            inherited
        } else {
            local.or(inherited)
        };
        if let Some(stored) = stored {
            let secret = definition["type"] == "password" || stored.starts_with("gAAAA");
            let value = credential(stored, secret, key)?;
            if secret && !value.is_empty() {
                secrets.insert(value.clone());
            }
            settings.insert(name.as_str(), value);
        }
    }
    let value = |name| {
        settings
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
            .ok_or(Rejection::Invalid(
                "A required REST connection parameter is missing",
            ))
    };
    let base = config["base_url"].as_str().ok_or_else(invalid)?;
    let base = match base
        .strip_prefix("${connection:")
        .and_then(|part| part.strip_suffix('}'))
    {
        Some(name) => value(name)?,
        None => base,
    };
    let mut url = request_url(base, &args.request.path)?;
    let mut headers = HeaderMap::new();
    for (name, raw) in args.request.headers {
        let (name, value) = wire_header(&name, &raw)?;
        headers.insert(name, value);
    }
    for (name, reference) in config["header_params"].as_object().ok_or_else(invalid)? {
        let (name, value) = wire_header(name, value(reference.as_str().ok_or_else(invalid)?)?)?;
        headers.insert(name, value);
    }
    let mut pairs = Vec::new();
    for (name, values) in args.request.params {
        values.append(&mut pairs, name);
    }
    let auth = &config["auth"];
    let auth_field = |field| auth[field].as_str().ok_or_else(invalid);
    match auth_field("type")? {
        "none" => (),
        "basic" => {
            let login = value(auth_field("login_param")?)?;
            let password = value(auth_field("password_param")?)?;
            let encoded = STANDARD.encode(format!("{login}:{password}"));
            let (name, value) = wire_header("authorization", &format!("Basic {encoded}"))?;
            headers.insert(name, value);
            secrets.insert(encoded);
        }
        "query" => {
            let name = auth_field("query_name")?;
            let token = value(auth_field("param")?)?;
            pairs.retain(|(key, _)| key != name);
            pairs.push((name.to_owned(), token.to_owned()));
        }
        mode @ ("bearer" | "header") => {
            let token = value(auth_field("param")?)?;
            let (name, value) = if mode == "bearer" {
                wire_header("authorization", &format!("Bearer {token}"))?
            } else {
                wire_header(auth_field("header_name")?, token)?
            };
            headers.insert(name, value);
        }
        _ => return Err(invalid()),
    }
    if !pairs.is_empty() {
        url.query_pairs_mut().extend_pairs(pairs);
    }
    Ok(PreparedRead {
        connection_id: connection,
        url,
        headers,
        timeout: Duration::from_secs(config["timeout"].as_u64().ok_or_else(invalid)?),
        limit: config["max_response_bytes"].as_u64().ok_or_else(invalid)? as usize,
        secrets: Redaction::new(secrets),
    })
}

struct Redaction(Vec<String>);

fn escaped(value: &str, plus: bool) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            result.push(byte as char);
        } else if byte == b' ' && plus {
            result.push('+');
        } else {
            write!(result, "%{byte:02X}").expect("writing to String cannot fail");
        }
    }
    result
}

impl Redaction {
    fn new(secrets: BTreeSet<String>) -> Self {
        let mut patterns: Vec<_> = secrets
            .into_iter()
            .flat_map(|secret| [escaped(&secret, false), escaped(&secret, true), secret])
            .collect();
        patterns.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        patterns.dedup();
        Self(patterns)
    }

    fn text(&self, mut value: String) -> String {
        for secret in &self.0 {
            value = value.replace(secret, "[redacted]");
        }
        value
    }

    fn json(&self, value: Value) -> Value {
        match value {
            Value::String(value) => self.text(value).into(),
            Value::Array(values) => {
                Value::Array(values.into_iter().map(|value| self.json(value)).collect())
            }
            Value::Object(values) => Value::Object(
                values
                    .into_iter()
                    .map(|(key, value)| (self.text(key), self.json(value)))
                    .collect(),
            ),
            other => other,
        }
    }
}

#[derive(Serialize)]
pub struct RestResponse {
    status_code: u16,
    headers: BTreeMap<String, String>,
    body: Value,
}

fn as_text(content: &[u8], headers: &HeaderMap) -> String {
    let charset = headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            value.split(';').skip(1).find_map(|part| {
                let (name, value) = part.trim().split_once('=')?;
                name.eq_ignore_ascii_case("charset")
                    .then(|| value.trim_matches(['\'', '"', ' ']).to_ascii_lowercase())
            })
        });
    if charset
        .as_deref()
        .is_some_and(|charset| matches!(charset, "latin-1" | "latin1" | "iso-8859-1"))
    {
        return content.iter().copied().map(char::from).collect();
    }
    String::from_utf8_lossy(content).into_owned()
}

impl PreparedRead {
    /// Opaque resolved account identity. Deferred callers may recheck the
    /// current authority but must never deliver a receipt for another account.
    pub fn connection_id(&self) -> i32 {
        self.connection_id
    }

    /// There is no provider I/O until the caller has committed its read snapshot.
    pub async fn send(self) -> Result<RestResponse, Rejection> {
        let timeout =
            Rejection::Transport("REST request timed out; the remote effect may have occurred");
        tokio::time::timeout(self.timeout, self.send_inner())
            .await
            .map_err(|_| timeout)?
    }

    async fn send_inner(self) -> Result<RestResponse, Rejection> {
        let client = client_builder()
            .build()
            .map_err(|_| Rejection::Transport("REST transport could not be initialized"))?;
        let mut upstream = client
            .get(self.url)
            .headers(self.headers)
            .send()
            .await
            .map_err(|_| {
                Rejection::Transport("REST transport failed; the remote effect may have occurred")
            })?;
        let status_code = upstream.status().as_u16();
        let known_headers = upstream.headers().clone();
        if upstream
            .content_length()
            .is_some_and(|size| size > self.limit as u64)
        {
            return Err(Rejection::Transport(
                "REST response exceeds the configured size limit",
            ));
        }
        let mut content = Vec::new();
        while let Some(chunk) = upstream
            .chunk()
            .await
            .map_err(|_| Rejection::Transport("REST response could not be read"))?
        {
            if chunk.len() > self.limit.saturating_sub(content.len()) {
                return Err(Rejection::Transport(
                    "REST response exceeds the configured size limit",
                ));
            }
            content.extend_from_slice(&chunk);
        }
        let text = as_text(&content, &known_headers);
        let body = serde_json::from_str(&text)
            .map(|value| self.secrets.json(value))
            .unwrap_or_else(|_| self.secrets.text(text).into());
        let mut headers = BTreeMap::new();
        for name in known_headers.keys() {
            if matches!(
                name.as_str(),
                "set-cookie" | "authorization" | "proxy-authorization"
            ) {
                continue;
            }
            let joined = known_headers
                .get_all(name)
                .iter()
                .map(|value| String::from_utf8_lossy(value.as_bytes()))
                .collect::<Vec<_>>()
                .join(", ");
            headers.insert(name.to_string(), self.secrets.text(joined));
        }
        Ok(RestResponse {
            status_code,
            headers,
            body,
        })
    }
}
