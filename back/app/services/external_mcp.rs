//! Resolve effective policy on the current upstream catalogue. Never hold
//! database locks across an upstream request.
use super::{configuration_fields as config, native_capabilities as native};
use crate::{
    app::{
        connection::{capabilities, runtime},
        harness::contracts::InferenceError,
    },
    core::params::crypto::Encryption,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::collections::BTreeMap;
use uuid::Uuid;

pub(crate) use crate::app::connection::capabilities::Kind;
pub(crate) mod approval;
pub(crate) mod chat;
pub(crate) mod catalogue;
pub(crate) mod diagnostic;
mod dispatch;
pub(crate) mod deep;
pub(crate) mod desktop;
mod http;
pub(super) use http::preview;
mod protocol;
pub(crate) use dispatch::{Admission, admit};

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Account {
    presentation: Option<chat::Binding>,
    kind: Kind,
    legacy_sse: bool,
    grant: Option<crate::app::connection::mcp_oauth::Lease>,
    agent: i32,
    manager: i32,
    version: i32,
    service: i32,
    connection: Option<i32>,
    code: String,
    url: reqwest::Url,
    headers: HeaderMap,
    protected: Vec<String>,
    permissions: BTreeMap<String, (String, capabilities::State)>,
    identity: [u8; 32],
}

fn expand(template: &str, field: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut rest = template;
    let mut result = String::new();
    while let Some((prefix, reference)) = rest.split_once("${connection:") {
        let (key, next) = reference.split_once('}')?;
        if !valid(key) {
            return None;
        }
        result.push_str(prefix);
        result.push_str(&field(key)?);
        rest = next;
    }
    result.push_str(rest);
    Some(result)
}

fn endpoint(raw: &str, field: impl Fn(&str) -> Option<String>) -> Option<reqwest::Url> {
    // Credentials belong to the origin selected in the Service. A saved
    // account may interpolate paths and headers, never replace that origin.
    let origin = reqwest::Url::parse(raw).ok()?.origin();
    let url = reqwest::Url::parse(&expand(raw, field)?).ok()?;
    if url.origin() != origin
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url)
}

// Static values are sealed by Service administration. Never forward a
// ciphertext if the configured key can no longer authenticate it.
fn runtime_secret(value: &str, key: &Encryption) -> Option<String> {
    if super::management_read::sealed_value(value) {
        key.decrypt(value).ok()
    } else {
        Some(value.to_owned())
    }
}

fn credential(
    config: &Value,
    params: &runtime::ConnectionValues,
    key: &Encryption,
) -> Option<(reqwest::Url, HeaderMap, Option<String>)> {
    let field = |name: &str| {
        params
            .effective_value(name, Some(key))
            .ok()
            .flatten()
            .filter(|v| !v.is_empty())
    };
    build_credentials(config, key, field)
}

fn build_credentials(
    config: &Value,
    key: &Encryption,
    field: impl Fn(&str) -> Option<String> + Copy,
) -> Option<(reqwest::Url, HeaderMap, Option<String>)> {
    let config = config::mcp(config).ok()?;
    let raw = config["url"].as_str()?;
    let mut url = endpoint(raw, field)?;
    let mut headers = HeaderMap::new();
    let mut add = |name: &str, text: &str| -> Option<()> {
        let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
        if !matches!(name.as_str(), "authorization" | "api-key")
            && (!name.as_str().starts_with("x-")
                || name.as_str().starts_with("x-galaris-")
                || name.as_str().starts_with("x-forwarded-"))
        {
            return None;
        }
        let mut value = HeaderValue::from_str(text).ok()?;
        value.set_sensitive(true);
        headers.insert(name, value);
        Some(())
    };
    for (name, value) in config["headers"].as_object()? {
        let literal = runtime_secret(value.as_str()?, key)?;
        add(name, &expand(&literal, field)?)?;
    }
    let auth = &config["auth"];
    if auth["type"] == "oauth" {
        if auth["url_param"].as_str().is_some_and(|s| !s.is_empty())
            || headers.contains_key("authorization")
        {
            return None;
        }
        return Some((url, headers, Some(expand(raw, field)?)));
    }
    let token = || {
        auth["param"].as_str().and_then(field).or_else(|| {
            auth["token_static"]
                .as_str()
                .filter(|v| !v.is_empty())
                .and_then(|value| runtime_secret(value, key))
        })
    };
    if let Some(name) = auth["url_param"].as_str().filter(|s| !s.is_empty()) {
        if url.query_pairs().any(|(param, _)| param == name) {
            return None;
        }
        url.query_pairs_mut().append_pair(name, &token()?);
    } else {
        match auth["type"].as_str()? {
            "none" => (),
            "bearer" => add("authorization", &format!("Bearer {}", token()?))?,
            "header" => add(auth["header_name"].as_str()?, &token()?)?,
            "basic" => {
                use base64::{Engine, engine::general_purpose::STANDARD};
                let login = field(auth["login_param"].as_str()?)?;
                let password = field(auth["password_param"].as_str()?)?;
                add(
                    "authorization",
                    &format!("Basic {}", STANDARD.encode(format!("{login}:{password}"))),
                )?;
            }
            _ => return None,
        }
    }
    Some((url, headers, None))
}

/// Read-only administration probe. This type cannot authorize a tool call.
#[derive(PartialEq, Eq)]
pub(crate) struct Inventory {
    protected: Vec<String>,
    legacy_sse: bool,
    grant: Option<crate::app::connection::mcp_oauth::Lease>,
    url: reqwest::Url,
    headers: HeaderMap,
}

fn protected_values(
    params: &runtime::ConnectionValues,
    source: &Value,
    key: &Encryption,
    headers: &HeaderMap,
) -> Option<Vec<String>> {
    let mut protected = Vec::new();
    for (name, field) in params.schema["params"].as_object().into_iter().flatten() {
        if (field["type"] == "password"
            || source["auth"]["param"] == name.as_str()
            || source["auth"]["password_param"] == name.as_str())
            && let Ok(Some(value)) = params.effective_value(name, Some(key))
        {
            protected.push(value);
        }
    }
    if let Some(value) = source["auth"]["token_static"].as_str() {
        let Some(secret) = runtime_secret(value, key) else {
            return None;
        };
        protected.push(secret);
    }
    protect_headers(headers, &mut protected);
    Some(protected)
}

fn protect_headers(headers: &HeaderMap, protected: &mut Vec<String>) {
    for value in headers.values().filter_map(|v| v.to_str().ok()) {
        protected.push(value.to_owned());
        if let Some((_, secret)) = value.split_once(' ') {
            protected.push(secret.to_owned());
        }
    }
}

impl Inventory {
    pub(crate) fn safe_metadata(&self, text: &str) -> bool {
        !self
            .protected
            .iter()
            .any(|secret| !secret.is_empty() && text.contains(secret))
    }
}

/// The caller reads the protocol from the same Service row as the schema
/// and globals. Never permit a non-HTTP source to become a network probe.
pub(crate) async fn inventory_from_source(
    db: &mut sqlx::PgConnection,
    key: &Encryption,
    service: i32,
    saved: Option<(i32, i32)>,
    params: &runtime::ConnectionValues,
    source: &Value,
) -> Result<Option<Inventory>, sqlx::Error> {
    if !matches!(source["type"].as_str(), Some("http" | "sse")) {
        return Ok(None);
    }
    let Some((url, mut headers, oauth)) = credential(source, params, key) else {
        return Ok(None);
    };
    let grant = if let Some(address) = oauth {
        let Some((connection, agent)) = saved else {
            return Ok(None);
        };
        let Some((grant, token)) =
            crate::app::connection::mcp_oauth::load(db, key, connection, agent, service, &address)
                .await?
        else {
            return Ok(None);
        };
        headers.insert("authorization", token);
        Some(grant)
    } else {
        None
    };
    let Some(protected) = protected_values(params, source, key, &headers) else {
        return Ok(None);
    };
    Ok(Some(Inventory {
        protected,
        legacy_sse: source["type"] == "sse",
        grant,
        url,
        headers,
    }))
}

type AccountRow = (i32, i32, String, i32, i32, Value, Option<Value>);

pub(crate) async fn accounts(
    tx: &mut Tx<'_>,
    agent: i32,
    key: &Encryption,
    kind: Kind,
) -> Result<Vec<Account>, sqlx::Error> {
    selectable_accounts(tx, agent, key, kind, false).await
}

// Only the connected tools accept an explicit account selector. A bare,
// qualified MCP name still has to resolve to a single account on its own.
async fn selectable_accounts(
    tx: &mut Tx<'_>,
    agent: i32,
    key: &Encryption,
    kind: Kind,
    explicit: bool,
) -> Result<Vec<Account>, sqlx::Error> {
    let rows = sqlx::query_as::<_, AccountRow>(
        "SELECT a.user_id,a.authorization_version,s.code,s.id,c.id,s.mcp_config,s.calendar_config
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON c.agent_id=a.id
         WHERE c.agent_id=$1 AND c.active AND s.can_disable AND s.mcp_config->>'type' IN ('http','sse')
           AND ($2 OR NOT EXISTS (SELECT FROM public.connections other WHERE other.agent_id=c.agent_id
                AND other.service_id=s.id AND other.active AND other.id<>c.id))
         ORDER BY s.id,c.id FOR SHARE OF s,c",
    )
    .bind(agent)
    .bind(explicit)
    .fetch_all(&mut **tx)
    .await?;
    load_accounts(tx, agent, key, kind, rows).await
}

async fn authorized(tx: &mut Tx<'_>, agent: i32) -> Result<bool, sqlx::Error> {
    for check in [
        native::lock_active_manager(tx, agent).await.map(|_| ()),
        native::lock_internal_execute(tx).await,
    ] {
        match check {
            Ok(()) => (),
            Err(InferenceError::Forbidden) => return Ok(false),
            Err(_) => return Err(sqlx::Error::Protocol("MCP authority unavailable".into())),
        }
    }
    Ok(true)
}

fn mount_identity(key: &Encryption, source: &Value, url: &reqwest::Url, headers: &HeaderMap) -> [u8; 32] {
    let values = headers.iter().map(|(name, v)| (name.as_str(), v.as_bytes())).collect::<BTreeMap<_, _>>();
    let mut fingerprint = json!({"source":source,"url":url.as_str(),"headers":values});
    fingerprint.sort_all_objects();
    key.authenticate(b"galaris-mcp-mount/v1:", fingerprint.to_string().as_bytes())
}

async fn load_accounts(
    tx: &mut Tx<'_>,
    agent: i32,
    key: &Encryption,
    kind: Kind,
    rows: Vec<AccountRow>,
) -> Result<Vec<Account>, sqlx::Error> {
    if rows.is_empty() {
        return Ok(vec![]);
    }
    if !authorized(tx, agent).await? {
        return Ok(vec![]);
    }
    let mut rows = rows;
    rows.retain(|(_, _, code, ..)| !config::integrated(code) && valid(code));
    let pairs = rows
        .iter()
        .map(|(_, _, _, service, connection, ..)| (*connection, *service))
        .collect::<Vec<_>>();
    let mut policies = capabilities::external_policies_many(tx, &pairs, kind).await?;
    let requested = rows
        .iter()
        .map(|(_, _, code, _, id, _, calendar)| (*id, code.as_str(), calendar.as_ref()))
        .collect::<Vec<_>>();
    let mut values = runtime::values_for_external_accounts(tx, agent, &requested).await?;
    let mut accounts = vec![];
    for (manager, version, code, service, connection, source, _) in rows {
        let Some(params) = values.remove(&connection) else {
            continue;
        };
        let permissions = policies
            .remove(&connection)
            .unwrap_or_default()
            .into_iter()
            .map(|(name, source, state)| (name, (source, state)))
            .collect();
        let Some((url, mut headers, oauth)) = credential(&source, &params, key) else {
            continue;
        };
        let grant = if let Some(address) = oauth {
            let Some((grant, bearer)) = crate::app::connection::mcp_oauth::load(
                tx, key, connection, agent, service, &address,
            )
            .await?
            else {
                continue;
            };
            headers.insert("authorization", bearer);
            Some(grant)
        } else {
            None
        };
        let identity = mount_identity(key, &source, &url, &headers);
        let Some(protected) = protected_values(&params, &source, key, &headers) else {
            continue;
        };
        accounts.push(Account {
            protected,
            presentation: None,
            kind,
            legacy_sse: source["type"] == "sse",
            grant,
            agent,
            manager,
            version,
            service,
            connection: Some(connection),
            code,
            url,
            headers,
            permissions,
            identity,
        });
    }
    Ok(accounts)
}

fn valid(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

pub(crate) struct Discovery {
    account: Account,
    session: http::Session,
    tools: Vec<Value>,
}

pub(crate) async fn discover(
    pool: &sqlx::PgPool,
    requests: Vec<Account>,
    templates: bool,
    name: Option<&str>,
) -> Vec<Discovery> {
    use futures_util::{StreamExt, stream};
    let mut pending = stream::iter(
        requests
            .into_iter()
            .filter(|a| name.is_none_or(|n| a.includes(n))),
    )
    .map(|account| async move {
        let (session, tools) = http::Session::discover(pool, &account, templates, name).await?;
        Some(Discovery {
            account,
            session,
            tools,
        })
    })
    .buffer_unordered(4);
    let mut ready = Vec::new();
    while let Some(outcome) = pending.next().await {
        if let Some(discovery) = outcome {
            ready.push(discovery);
        }
    }
    ready
}

pub(crate) async fn refresh(
    pool: &sqlx::PgPool,
    key: &Encryption,
    accounts: &[Account],
    name: Option<&str>,
) -> bool {
    use futures_util::{StreamExt, stream};
    let targets: Vec<_> = accounts
        .iter()
        .filter(|a| name.is_none_or(|n| a.includes(n)))
        .filter_map(|a| a.grant.as_ref())
        .filter(|g| !g.live())
        .cloned()
        .collect();
    if targets.is_empty() {
        return false;
    }
    stream::iter(targets)
        .for_each_concurrent(4, |lease| async move {
            let _ = lease.refresh(pool, key).await;
        })
        .await;
    true
}

impl Account {
    pub(crate) fn connection(&self) -> Option<i32> {
        self.connection
    }

    pub(crate) fn service(&self) -> i32 {
        self.service
    }

    fn private_input(&self, name: &str) -> bool {
        self.kind == Kind::Tool && self.code == "vnc"
            && self.headers.contains_key("x-desktop-mcp-service")
            && matches!(name, "vnc_mouse" | "vnc_type" | "vnc_press")
    }

    pub(crate) fn current(&self) -> bool {
        self.grant.as_ref().is_none_or(|g| g.live())
    }
    fn includes(&self, name: &str) -> bool {
        self.local(name).is_some()
    }
}
pub(crate) fn unique(accounts: &[Account], name: &str) -> bool {
    accounts
        .iter()
        .filter(|account| account.includes(name))
        .count()
        == 1
}
pub(crate) fn bound_account(accounts: &[Account], name: &str) -> Option<i32> {
    if !unique(accounts, name) {
        return None;
    }
    accounts
        .iter()
        .find(|a| a.includes(name))
        .and_then(|a| a.connection)
}
pub(crate) fn definitions(discovery: &[Discovery], accounts: &[Account]) -> Vec<Value> {
    offers(discovery.iter().filter(|d| accounts.contains(&d.account))
        .map(|found| (&found.account, found.tools.as_slice())), accounts)
}

fn offers<'a>(
    ready: impl Iterator<Item = (&'a Account, &'a [Value])>,
    accounts: &[Account],
) -> Vec<Value> {
    let mut offers = BTreeMap::new();
    for (account, tools) in ready {
        for item in tools {
            if let Some(name) = item
                .get("uriTemplate")
                .unwrap_or(&item[protocol::field(account.kind)])
                .as_str()
                .filter(|n| !account.private_input(n) && unique(accounts, n))
            {
                offers
                    .entry(name)
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(item));
            }
        }
    }
    offers.into_values().flatten().cloned().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn static_mcp_secrets_must_authenticate_before_dispatch() {
        let current =
            super::Encryption::from_master_key(Some("synthetic service signing material 1"), false)
                .unwrap();
        let old =
            super::Encryption::from_master_key(Some("synthetic service signing material 2"), false)
                .unwrap();
        let saved = current.encrypt("synthetic static credential");
        assert_eq!(
            super::runtime_secret(&saved, &current).as_deref(),
            Some("synthetic static credential")
        );
        assert!(super::runtime_secret(&saved, &old).is_none());
        assert_eq!(
            super::runtime_secret("legacy plaintext", &current).as_deref(),
            Some("legacy plaintext")
        );
    }

    #[test]
    fn credentials_never_follow_an_account_to_another_origin() {
        let value = |_: &str| Some("another.invalid".to_owned());
        assert!(super::endpoint("https://${connection:server}/rpc", value).is_none());
        assert!(
            super::endpoint("https://mcp.invalid/path/${connection:missing}", |_| None).is_none()
        );
        let target =
            super::endpoint("https://mcp.invalid/path/${connection:server}", value).unwrap();
        assert_eq!(target.as_str(), "https://mcp.invalid/path/another.invalid");
    }
}
