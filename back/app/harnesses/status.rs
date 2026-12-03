//! Freeze Harness authority and selection before any read-only manager probe.

use std::time::Duration;

use fernet::Fernet;
use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use galaris_params::ParameterEncryption;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};

pub const READ_PRIVILEGES: &[&str] = &["AGENT_ACCESS", "AGENT_EDIT"];
const RUNTIME_CATALOGUE: &str = include_str!("runtime_catalogue.json");
const CLAUDE_CAPABILITIES: &[&str] = &["execute", "logs", "mcp", "memory", "start", "status", "stop", "streaming"];
const REPLY_LIMIT: usize = 2_048;

pub enum RuntimeStatus {
    Denied,
    AgentNotFound,
    Embedded,
    ExternalUnavailable,
    ManagerUnavailable,
    Managed(ManagedStatus),
}

/// Interpret an active manager and their exact selected role on the request's
/// authorization snapshot. The only secret read is the shared manager key,
/// when an allowed ready legacy Claude assignment actually needs a probe.
pub async fn read(
    connection: &mut PgConnection,
    user_id: i32,
    live_codes: &[String],
    agent_id: i64,
    encryption: Option<&ParameterEncryption>,
) -> Result<RuntimeStatus, Error> {
    let global_manager = live_codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
    let missing = if global_manager { RuntimeStatus::AgentNotFound } else { RuntimeStatus::Denied };
    let Ok(agent_id) = i32::try_from(agent_id) else { return Ok(missing) };
    let row = query(
        "SELECT ($4::text::jsonb->'embedded_drivers' ? agent.agent_driver) AS embedded,
            (selection.id IS NULL OR coalesce(
                 (selection.provider_metadata->'target_internal') NOT IN
                   ('false'::jsonb, 'null'::jsonb, '0'::jsonb, '\"\"'::jsonb, '{}'::jsonb, '[]'::jsonb),
                 false)) AS local_selection,
            (selection.provider_code = 'claude_agent' AND selection.harness_id IS NULL) AS legacy_claude,
            agent.code, selection.lifecycle_status,
            nullif(selection.last_error, '') IS NOT NULL AS has_error
         FROM public.agents AS agent
         LEFT JOIN public.agent_harnesses AS selection ON selection.agent_id = agent.id
         WHERE agent.id = $2 AND agent.deleted_at IS NULL AND (agent.user_id = $1 OR $3)",
    )
    .bind(user_id)
    .bind(agent_id)
    .bind(global_manager)
    .bind(RUNTIME_CATALOGUE)
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else { return Ok(missing) };
    if row.try_get::<bool, _>("local_selection")? {
        return Ok(if row.try_get::<bool, _>("embedded")? { RuntimeStatus::Embedded } else { RuntimeStatus::ExternalUnavailable });
    }
    if !row.try_get::<Option<bool>, _>("legacy_claude")?.unwrap_or(false) {
        return Ok(RuntimeStatus::ExternalUnavailable);
    }
    let lifecycle: String = row.try_get("lifecycle_status")?;
    let Some(lifecycle) = Lifecycle::parse(&lifecycle) else { return Ok(RuntimeStatus::ManagerUnavailable) };
    let instance: String = row.try_get("code")?;
    let policy: Option<String> = query_scalar(
        "SELECT policy::text FROM public.harness_execution_configurations
         WHERE provider_code = 'claude_agent' AND deleted_at IS NULL",
    ).fetch_optional(&mut *connection).await?;
    let policy = match policy {
        Some(policy) => match serde_json::from_str::<Policy>(&policy) {
            Ok(policy) => policy,
            Err(_) => return Ok(RuntimeStatus::ManagerUnavailable),
        },
        None => Policy::default(),
    };
    let capabilities: Vec<_> = CLAUDE_CAPABILITIES.iter().copied()
        .filter(|value| !policy.disabled_capabilities.iter().any(|disabled| value == disabled)).collect();
    let probe = if lifecycle == Lifecycle::Ready && capabilities.contains(&"status") {
        let Some(probe) = prepare_probe(connection, &instance, encryption).await? else {
            return Ok(RuntimeStatus::ManagerUnavailable);
        };
        Some(probe)
    } else { None };
    Ok(RuntimeStatus::Managed(ManagedStatus { lifecycle, capabilities, has_error: row.try_get("has_error")?, probe }))
}

#[derive(Default, Deserialize)]
struct Policy {
    #[serde(default)]
    disabled_capabilities: Vec<String>,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Lifecycle { Absent, Provisioning, Ready, Deprovisioning, Error }

impl Lifecycle {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "absent" => Self::Absent, "provisioning" => Self::Provisioning, "ready" => Self::Ready,
            "deprovisioning" => Self::Deprovisioning, "error" => Self::Error, _ => return None,
        })
    }

    fn wire(self) -> &'static str {
        match self {
            Self::Absent => "absent", Self::Provisioning => "provisioning", Self::Ready => "ready",
            Self::Deprovisioning => "deprovisioning", Self::Error => "error",
        }
    }
}

pub struct ManagedStatus {
    lifecycle: Lifecycle,
    capabilities: Vec<&'static str>,
    has_error: bool,
    probe: Option<ManagerProbe>,
}

#[derive(Serialize)]
pub struct ManagedResponse {
    status: &'static str,
    name: &'static str,
    capabilities: Vec<&'static str>,
    lifecycle_status: &'static str,
    managed: bool,
    last_error: Option<&'static str>,
    skills_status: &'static str,
    available_actions: Vec<&'static str>,
}

/// Never put a reqwest error, remote body, URL or bearer in a client response.
pub enum ReachabilityError { Timeout, Unreachable, Rejected, InvalidResponse }

impl ManagedStatus {
    /// The HTTP adapter has already committed the read-only snapshot.
    pub async fn observe(self, client: Option<&ManagerClient>) -> Result<ManagedResponse, ReachabilityError> {
        let status = match self.probe {
            Some(probe) => probe.observe(&client.ok_or(ReachabilityError::Unreachable)?.0).await?.wire(),
            None => self.lifecycle.wire(),
        };
        let actions = match status { "running" => Some("stop"), "stopped" => Some("start"), _ => None };
        let available_actions = actions.into_iter().filter(|action| {
            self.lifecycle == Lifecycle::Ready && self.capabilities.contains(action)
        }).collect();
        Ok(ManagedResponse {
            status, name: "Claude Agent", capabilities: self.capabilities, lifecycle_status: self.lifecycle.wire(),
            managed: true,
            // Historical free-form provider diagnostics may contain credentials.
            last_error: self.has_error.then_some("The external Harness reported an error"),
            skills_status: "not_applicable", available_actions,
        })
    }
}

#[derive(Clone)]
pub struct ManagerClient(pub(crate) Client);

pub fn manager_client() -> Option<ManagerClient> {
    Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never()).timeout(Duration::from_secs(15)).build().ok().map(ManagerClient)
}

struct ManagerProbe {
    url: Url,
    instance: String,
    token: reqwest::header::HeaderValue,
}

async fn prepare_probe(
    connection: &mut PgConnection,
    instance: &str,
    encryption: Option<&ParameterEncryption>,
) -> Result<Option<ManagerProbe>, Error> {
    // The deployed manager only accepts a single safe path segment.
    if !valid_instance(instance) { return Ok(None); }
    let Some(encryption) = encryption else { return Ok(None) };
    let Some(manager) = ManagerEndpoint::load(connection, encryption).await? else { return Ok(None); };
    let Some(token) = manager.token() else { return Ok(None); };
    Ok(Some(ManagerProbe {
        url: manager.route(&["instances", instance, "status"]),
        instance: instance.to_owned(),
        token,
    }))
}

pub(crate) fn valid_instance(instance: &str) -> bool {
    instance
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && instance.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

/// A checked manager origin and an in-memory signing key. Read this on the
/// caller's authorized snapshot, then release PostgreSQL before network IO.
pub struct ManagerEndpoint {
    origin: Url,
    signer: Fernet,
}

impl ManagerEndpoint {
    pub async fn load(
        connection: &mut PgConnection,
        encryption: &ParameterEncryption,
    ) -> Result<Option<Self>, Error> {
        let rows = query("SELECT name, value FROM public.params WHERE name IN ('HARNESS_MANAGER_URL', 'HARNESS_MANAGER_SECRET')")
            .fetch_all(connection).await?;
        let mut origin = None;
        let mut encoded = None;
        for row in &rows {
            match row.try_get::<&str, _>("name")? {
                "HARNESS_MANAGER_URL" => origin = row.try_get::<Option<&str>, _>("value")?,
                "HARNESS_MANAGER_SECRET" => encoded = row.try_get::<Option<&str>, _>("value")?,
                _ => {}
            }
        }
        let Some(key) = encoded.and_then(|value| encryption.decrypt_credential(value).ok()) else {
            return Ok(None);
        };
        Ok(Self::from_settings(
            origin.unwrap_or("http://host.docker.internal:8485"),
            &key,
        ))
    }

    pub(crate) fn from_settings(origin: &str, key: &str) -> Option<Self> {
        let origin = origin.trim().trim_end_matches('/');
        if origin.chars().any(|value| value.is_whitespace() || value.is_control()) {
            return None;
        }
        let origin = Url::parse(origin).ok()?;
        if !matches!(origin.scheme(), "http" | "https")
            || origin.host().is_none()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
            || origin.cannot_be_a_base()
        {
            return None;
        }
        let normalized = key.trim().trim_end_matches('=');
        if normalized.len() != 43 {
            return None;
        }
        let signer = Fernet::new(&format!("{normalized}="))?;
        Some(Self { origin, signer })
    }

    pub(crate) fn route(&self, suffix: &[&str]) -> Url {
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("checked manager origin")
            .pop_if_empty()
            .extend(suffix);
        url
    }

    pub(crate) fn token(&self) -> Option<reqwest::header::HeaderValue> {
        let mut token = reqwest::header::HeaderValue::from_str(&self.signer.encrypt(b"auth")).ok()?;
        token.set_sensitive(true);
        Some(token)
    }
}

#[derive(Deserialize)]
struct ManagerReply { instance: String, status: Observed }

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Observed { Running, Stopped, Absent, Unknown }

impl Observed {
    fn wire(self) -> &'static str {
        match self { Self::Running => "running", Self::Stopped => "stopped", Self::Absent => "absent", Self::Unknown => "unknown" }
    }
}

impl ManagerProbe {
    async fn observe(self, client: &Client) -> Result<Observed, ReachabilityError> {
        let transport = |error: reqwest::Error| {
            if error.is_timeout() { ReachabilityError::Timeout } else { ReachabilityError::Unreachable }
        };
        let mut response = client.get(self.url).header("X-Harness-Token", self.token).send().await.map_err(transport)?;
        if !response.status().is_success() { return Err(ReachabilityError::Rejected); }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport)? {
            if chunk.len() > REPLY_LIMIT - body.len() { return Err(ReachabilityError::InvalidResponse); }
            body.extend_from_slice(&chunk);
        }
        let decoded: ManagerReply = serde_json::from_slice(&body).map_err(|_| ReachabilityError::InvalidResponse)?;
        if decoded.instance != self.instance { return Err(ReachabilityError::InvalidResponse); }
        Ok(decoded.status)
    }
}
