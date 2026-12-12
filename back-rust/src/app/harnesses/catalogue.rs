//! Read-only catalogue and selection projections. No credentials enter either DTO.

use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use url::Url;
use uuid::Uuid;


use super::configuration::{PROVIDERS, Provider, execution_drivers};
use super::ExecutionHost;

const EXTERNAL: &str = "openai_messages";
const ENDPOINT_CAPABILITIES: &[&str] = &["execute", "streaming"];

pub(super) fn providers(host: ExecutionHost) -> Value {
    let endpoint = provider(EXTERNAL).expect("external Harness provider declaration");
    json!([{
        "code": endpoint.code, "label": endpoint.label, "driver_code": endpoint.driver,
        "containerized": false, "max_parallel_work_items": endpoint.max_parallel_tasks,
        "capabilities": if host == ExecutionHost::Native { endpoint.capabilities } else { ENDPOINT_CAPABILITIES },
    }])
}

#[derive(Clone, Copy)]
pub(super) struct Scope {
    pub user_id: i32,
    pub global: bool,
}

#[derive(Serialize)]
pub(super) struct Entry {
    id: Uuid,
    name: String,
    provider_code: &'static str,
    provider_label: &'static str,
    driver_code: &'static str,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    selectable: Option<bool>,
    base_url: Option<String>,
    model: Option<String>,
    token_configured: bool,
    settings: Value,
    revision: i32,
    capabilities: &'static [&'static str],
    containerized: bool,
    max_parallel_work_items: Option<i64>,
    assigned_agents: i64,
    last_error: Option<&'static str>,
}

#[derive(FromRow)]
struct External {
    id: Uuid,
    name: String,
    enabled: bool,
    base_url: Option<String>,
    model: Option<String>,
    token_configured: bool,
    streams_ai_messages: Option<bool>,
    revision: i32,
    has_error: bool,
    assigned_agents: i64,
}

fn public_url(url: Option<String>) -> Option<String> {
    url.filter(|value| {
        Url::parse(value).is_ok_and(|parsed| {
            matches!(parsed.scheme(), "http" | "https")
                && parsed.host().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && parsed.query().is_none()
                && parsed.fragment().is_none()
        })
    })
}

fn assigned_error(has_error: bool) -> Option<&'static str> {
    has_error.then_some("The configured Harness reported an error.")
}

fn provider(code: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|provider| provider.code == code)
}

pub(super) async fn list(
    db: &mut PgConnection,
    scope: Scope,
    enabled_only: bool,
    target: Option<Uuid>,
    host: ExecutionHost,
) -> Result<Vec<Entry>, sqlx::Error> {
    let external = provider(EXTERNAL).expect("external Harness provider declaration");
    let mut entries = sqlx::query_as::<_, External>(
        "SELECT id, name, enabled, base_url, model,
                NULLIF(api_token_encrypted,'') IS NOT NULL AS token_configured,
                CASE WHEN jsonb_typeof(settings->'streams_ai_messages')='boolean'
                     THEN (settings->>'streams_ai_messages')::boolean END AS streams_ai_messages,
                revision, NULLIF(last_error,'') IS NOT NULL AS has_error,
                (SELECT count(*) FROM public.agent_harnesses h
                 JOIN public.agents a ON a.id=h.agent_id
                 WHERE h.harness_id=c.id AND h.provider_code=c.provider_code
                   AND ($3 OR (a.deleted_at IS NULL AND a.user_id=$4))) AS assigned_agents
         FROM public.harnesses c WHERE provider_code=$1 AND deleted_at IS NULL
           AND (NOT $2 OR enabled) AND ($5::uuid IS NULL OR id=$5)
         ORDER BY name",
    )
    .bind(EXTERNAL)
    .bind(enabled_only)
    .bind(scope.global)
    .bind(scope.user_id)
    .bind(target)
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .map(|row| Entry {
        id: row.id,
        name: row.name,
        provider_code: external.code,
        provider_label: external.label,
        driver_code: external.driver,
        enabled: row.enabled,
        selectable: (host == ExecutionHost::Native).then_some(row.enabled
            && row.base_url.as_deref().is_some_and(|url| super::endpoints::normalized(url).is_ok())
            && row.model.as_ref().is_some_and(|model| !model.trim().is_empty())),
        base_url: public_url(row.base_url),
        model: row.model,
        token_configured: row.token_configured,
        settings: row.streams_ai_messages.map_or_else(|| json!({}), |value| json!({"streams_ai_messages": value})),
        revision: row.revision,
        capabilities: if host == ExecutionHost::Native { external.capabilities } else { ENDPOINT_CAPABILITIES },
        containerized: false,
        max_parallel_work_items: external.max_parallel_tasks,
        assigned_agents: row.assigned_agents,
        last_error: assigned_error(row.has_error),
    })
    .collect::<Vec<_>>();
    entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
    Ok(entries)
}

#[derive(Serialize)]
pub(super) struct Selection {
    id: Option<Uuid>,
    harness_id: Option<Uuid>,
    agent_id: i32,
    internal: bool,
    name: String,
    provider_code: &'static str,
    driver_code: &'static str,
    base_url: Option<String>,
    model: Option<String>,
    token_configured: bool,
    lifecycle_status: String,
    revision: i32,
    capabilities: Vec<&'static str>,
    containerized: bool,
    max_parallel_work_items: Option<i64>,
    last_error: Option<&'static str>,
}

#[derive(FromRow)]
struct Assigned {
    agent_driver: String,
    work_harness_id: Option<Uuid>,
    assignment_id: Option<Uuid>,
    selected_id: Option<Uuid>,
    provider_code: Option<String>,
    lifecycle_status: Option<String>,
    revision: Option<i32>,
    external_name: Option<String>,
    external_driver_code: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    token_configured: bool,
    has_error: bool,
    capabilities: Option<Value>,
}

#[derive(Debug)]
pub(super) enum SelectionError {
    NotVisible,
    Inconsistent,
    MissingHarness,
    Database(sqlx::Error),
}

pub(super) async fn selection(
    db: &mut PgConnection,
    encryption_configured: bool,
    scope: Scope,
    agent_id: i32,
    host: ExecutionHost,
) -> Result<Selection, SelectionError> {
    let row = sqlx::query_as::<_, Assigned>(
        "SELECT a.agent_driver, a.work_harness_id, ah.id AS assignment_id,
                ah.harness_id AS selected_id, ah.provider_code, ah.lifecycle_status, ah.revision,
                h.name AS external_name, h.driver_code AS external_driver_code,
                COALESCE(NULLIF(ah.runtime_base_url,''),h.base_url) AS base_url,
                COALESCE(NULLIF(ah.runtime_model,''),h.model) AS model,
                COALESCE(NULLIF(ah.runtime_token_encrypted,''),NULLIF(h.api_token_encrypted,'')) IS NOT NULL AS token_configured,
                NULLIF(ah.last_error,'') IS NOT NULL AS has_error,
                COALESCE(NULLIF(ah.capabilities,'[]'::jsonb),h.capabilities) AS capabilities
         FROM public.agents a LEFT JOIN public.agent_harnesses ah ON ah.agent_id=a.id
         LEFT JOIN public.harnesses h ON h.id=ah.harness_id AND h.deleted_at IS NULL
         WHERE a.id=$1 AND a.deleted_at IS NULL AND ($2 OR a.user_id=$3) FOR SHARE OF a",
    )
    .bind(agent_id)
    .bind(scope.global)
    .bind(scope.user_id)
    .fetch_optional(&mut *db)
    .await
    .map_err(SelectionError::Database)?
    .ok_or(SelectionError::NotVisible)?;

    if row.assignment_id.is_none() {
        let registry = execution_drivers(encryption_configured);
        let driver = registry.iter().find(|driver| driver.transport == "embedded" && driver.name == row.agent_driver);
        let driver = driver.or_else(|| {
            registry.iter().find(|driver| host == ExecutionHost::Python && driver.name == "internal")
        }).ok_or(SelectionError::Inconsistent)?;
        let provider = provider(driver.name).expect("declared embedded Harness provider");
        let ready = host == ExecutionHost::Python || driver.available;
        let capabilities = match (host, driver.name) {
            (ExecutionHost::Python, "internal") => {
                vec!["execute", "streaming", "skills", "runtime_files", "mcp", "memory"]
            }
            _ if ready => provider.implemented(host).into_iter().collect(),
            _ => Vec::new(),
        };
        return Ok(Selection {
            id: None,
            harness_id: None,
            agent_id,
            internal: true,
            name: match (host,driver.name) { (ExecutionHost::Python,"internal") => "Pydantic AI", (ExecutionHost::Native,"internal") => "Rig Core", _ => driver.label_key }.to_owned(),
            provider_code: driver.name,
            driver_code: driver.name,
            base_url: None,
            model: None,
            token_configured: false,
            lifecycle_status: if ready { "ready" } else { "error" }.to_owned(),
            revision: 1,
            capabilities,
            containerized: false,
            max_parallel_work_items: provider.max_parallel_tasks,
            last_error: if ready { None } else { driver.reason },
        });
    }

    if row.selected_id != row.work_harness_id {
        return Err(SelectionError::Inconsistent);
    }
    let external = provider(EXTERNAL).expect("external Harness provider declaration");
    if row.external_name.is_none() {
        return Err(SelectionError::MissingHarness);
    }
    if row.provider_code.as_deref() != Some(EXTERNAL)
        || row.external_driver_code.as_deref() != Some(external.driver)
        || row.agent_driver != external.driver
    {
        return Err(SelectionError::Inconsistent);
    }
    let harness_id = row.selected_id.ok_or(SelectionError::Inconsistent)?;
    Ok(Selection {
        id: row.assignment_id,
        harness_id: Some(harness_id),
        agent_id,
        internal: false,
        name: row.external_name.ok_or(SelectionError::Inconsistent)?,
        provider_code: external.code,
        driver_code: external.driver,
        base_url: public_url(row.base_url),
        model: row.model,
        token_configured: row.token_configured,
        lifecycle_status: row.lifecycle_status.ok_or(SelectionError::Inconsistent)?,
        revision: row.revision.ok_or(SelectionError::Inconsistent)?,
        capabilities: ENDPOINT_CAPABILITIES.iter().copied().filter(|name| {
            (host == ExecutionHost::Python || external.capabilities.contains(name)) && row.capabilities.as_ref().and_then(Value::as_array)
                .is_some_and(|values| values.iter().any(|value| {
                    value == *name || (*name == "streaming" && value == "stream")
                }))
        }).collect(),
        containerized: false,
        max_parallel_work_items: external.max_parallel_tasks,
        last_error: assigned_error(row.has_error),
    })
}

impl Selection {
    /// Explicit allowlist for a tool result that may become model input.
    pub(super) fn administration(self) -> Value {
        json!({
            "agent_id":self.agent_id, "id":self.id, "harness_id":self.harness_id,
            "internal":self.internal, "name":self.name, "provider_code":self.provider_code,
            "driver_code":self.driver_code, "model":self.model,
            "lifecycle_status":self.lifecycle_status, "revision":self.revision,
            "capabilities":self.capabilities,
        })
    }
}
