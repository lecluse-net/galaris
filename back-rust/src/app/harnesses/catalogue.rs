//! Read-only catalogue and selection projections. No credentials enter either DTO.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use url::Url;
use uuid::Uuid;

use crate::core::http::AppState;

use super::configuration::{PROVIDERS, Provider, driver_catalogue};

const EXTERNAL: &str = "openai_messages";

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
    selectable: bool,
    base_url: Option<String>,
    model: Option<String>,
    token_configured: bool,
    settings: Value,
    revision: i32,
    capabilities: &'static [&'static str],
    containerized: bool,
    max_parallel_tasks: Option<i64>,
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
    scope: Option<Scope>,
    enabled_only: bool,
) -> Result<Vec<Entry>, sqlx::Error> {
    let counts = if let Some(scope) = scope {
        sqlx::query_as::<_, (String, Option<Uuid>, i64)>(
            "SELECT h.provider_code, h.harness_id, count(*)
             FROM public.agent_harnesses h JOIN public.agents a ON a.id=h.agent_id
             WHERE a.deleted_at IS NULL AND ($1 OR a.user_id=$2)
             GROUP BY h.provider_code, h.harness_id",
        )
        .bind(scope.global)
        .bind(scope.user_id)
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|(code, id, count)| ((code, id), count))
        .collect::<BTreeMap<_, _>>()
    } else {
        BTreeMap::new()
    };
    let assigned = |code: &str, id| counts.get(&(code.to_owned(), id)).copied().unwrap_or(0);
    let external = provider(EXTERNAL).expect("external Harness provider declaration");
    let mut entries = sqlx::query_as::<_, External>(
        "SELECT id, name, enabled, base_url, model,
                NULLIF(api_token_encrypted,'') IS NOT NULL AS token_configured,
                CASE WHEN jsonb_typeof(settings->'streams_ai_messages')='boolean'
                     THEN (settings->>'streams_ai_messages')::boolean END AS streams_ai_messages,
                revision, NULLIF(last_error,'') IS NOT NULL AS has_error
         FROM public.harnesses WHERE provider_code=$1 AND deleted_at IS NULL AND (NOT $2 OR enabled)",
    )
    .bind(EXTERNAL)
    .bind(enabled_only)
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
        // An existing definition does not make the Rust install path available.
        selectable: false,
        base_url: public_url(row.base_url),
        model: row.model,
        token_configured: row.token_configured,
        settings: row.streams_ai_messages.map_or_else(|| json!({}), |value| json!({"streams_ai_messages": value})),
        revision: row.revision,
        capabilities: external.capabilities,
        containerized: false,
        max_parallel_tasks: external.max_parallel_tasks,
        assigned_agents: assigned(EXTERNAL, Some(row.id)),
        last_error: assigned_error(row.has_error),
    })
    .collect::<Vec<_>>();
    entries.sort_by_cached_key(|entry| (entry.name.to_lowercase(), entry.id));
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
    capabilities: &'static [&'static str],
    containerized: bool,
    max_parallel_tasks: Option<i64>,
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
}

#[derive(Debug)]
pub(super) enum SelectionError {
    NotVisible,
    Inconsistent,
    Database(sqlx::Error),
}

pub(super) async fn selection(
    db: &mut PgConnection,
    state: &AppState,
    scope: Scope,
    agent_id: i32,
) -> Result<Selection, SelectionError> {
    let row = sqlx::query_as::<_, Assigned>(
        "SELECT a.agent_driver, a.work_harness_id, ah.id AS assignment_id,
                ah.harness_id AS selected_id, ah.provider_code, ah.lifecycle_status, ah.revision,
                h.name AS external_name, h.driver_code AS external_driver_code,
                COALESCE(NULLIF(ah.runtime_base_url,''),h.base_url) AS base_url,
                COALESCE(NULLIF(ah.runtime_model,''),h.model) AS model,
                COALESCE(NULLIF(ah.runtime_token_encrypted,''),NULLIF(h.api_token_encrypted,'')) IS NOT NULL AS token_configured,
                NULLIF(ah.last_error,'') IS NOT NULL AS has_error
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
        let registry = driver_catalogue(state);
        let driver = registry.iter().find(|driver| driver.transport == "embedded" && driver.name == row.agent_driver);
        let driver = driver.ok_or(SelectionError::Inconsistent)?;
        let provider = provider(driver.name).expect("declared embedded Harness provider");
        return Ok(Selection {
            id: None,
            harness_id: None,
            agent_id,
            internal: true,
            name: if driver.name == "internal" { "Pydantic AI" } else { driver.label_key }.to_owned(),
            provider_code: driver.name,
            driver_code: driver.name,
            base_url: None,
            model: None,
            token_configured: false,
            lifecycle_status: if driver.available { "ready" } else { "error" }.to_owned(),
            revision: 1,
            capabilities: if driver.available { provider.capabilities } else { &[] },
            containerized: false,
            max_parallel_tasks: provider.max_parallel_tasks,
            last_error: driver.reason,
        });
    }

    if row.selected_id != row.work_harness_id {
        return Err(SelectionError::Inconsistent);
    }
    let external = provider(EXTERNAL).expect("external Harness provider declaration");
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
        capabilities: &[],
        containerized: false,
        max_parallel_tasks: external.max_parallel_tasks,
        last_error: assigned_error(row.has_error),
    })
}
