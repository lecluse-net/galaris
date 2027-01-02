//! Reconcile the shared tool search projection. Search candidates are public
//! metadata only. Every actual invocation still checks live account policy.
use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};

use super::capabilities::Kind;
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

mod index;

pub use index::Document;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/connections/refresh-tools", post(refresh))
        .route("/api/connections/sync-integrated", post(refresh))
}

#[derive(Default, Serialize)]
struct Report {
    created: i64,
    agents_scanned: usize,
    agents_refreshed: usize,
    agent_failures: usize,
    source_failures: usize,
    tools_discovered: usize,
    documents_indexed: usize,
    embeddings_refreshed: u64,
    documents_pruned: u64,
    semantic_available: bool,
    degradation_reason: Option<&'static str>,
    complete: bool,
}

/// Aggregate individually committed projections for an approved agent request.
/// A scoped refresh never prunes the shared index.
#[derive(Default)]
pub struct CatalogueRefresh {
    totals: Report,
    failed: Vec<i32>,
}

impl CatalogueRefresh {
    pub async fn agent(&mut self, state: &AppState, id: i32) -> Result<(), ApiError> {
        let report = reconcile(state, &[id], false).await?;
        if !report.complete {
            self.failed.push(id);
        }
        let totals = &mut self.totals;
        totals.semantic_available = (totals.agents_scanned == 0 || totals.semantic_available)
            && report.semantic_available;
        totals.degradation_reason = report.degradation_reason.or(totals.degradation_reason);
        totals.agents_scanned += report.agents_scanned;
        totals.agents_refreshed += report.agents_refreshed;
        totals.agent_failures += report.agent_failures;
        totals.source_failures += report.source_failures;
        totals.tools_discovered += report.tools_discovered;
        totals.documents_indexed += report.documents_indexed;
        totals.embeddings_refreshed += report.embeddings_refreshed;
        Ok(())
    }

    pub fn outcome(mut self, remaining: &[i32], error: Option<&str>) -> Value {
        self.totals.complete = remaining.is_empty() && self.failed.is_empty() && error.is_none();
        if self.totals.agents_scanned == 0 {
            self.totals.semantic_available = error.is_none();
        }
        let mut result = json!(self.totals);
        result.as_object_mut().unwrap().remove("created");
        result["failed_agent_ids"] = json!(self.failed);
        result["remaining_agent_ids"] = json!(remaining);
        if let Some(error) = error {
            result["error"] = json!(error);
        }
        json!({"success":true,"refresh":result})
    }
}

async fn refresh(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Report>, ApiError> {
    let rights = &["CONNECTION_EDIT"];
    let mut tx = state.pool.begin().await?;
    let grants = authorize::lock_granted_codes_in(
        &mut tx, actor.user.id, actor.role_id, &["CONNECTION_EDIT", "AGENT_MANAGE_ALL"],
    )
    .await?;
    if !grants.contains("CONNECTION_EDIT") {
        return Err(authorize::missing_privileges(&headers, rights));
    }
    let global = grants.contains("AGENT_MANAGE_ALL");
    let ids = crate::app::agent::lock_managed_ids(&mut tx, actor.user.id, global).await?;
    let before = account_counts(&mut tx, &ids).await?;
    (super::catalogue::catalogue().initialize)(&mut tx, &ids).await?;
    let after = account_counts(&mut tx, &ids).await?;
    if after != before {
        crate::core::store::commit(tx, &state.pool, &["connections", "connection_params"]).await?;
    } else {
        tx.commit().await?;
    }
    let mut report = reconcile(&state, &ids, global).await?;
    report.created = after.0 - before.0;
    Ok(Json(report))
}

/// Count new accounts separately from reactivated mandatory ones.
async fn account_counts(
    db: &mut sqlx::PgConnection,
    ids: &[i32],
) -> Result<(i64, i64), sqlx::Error> {
    if ids.is_empty() {
        return Ok((0, 0));
    }
    sqlx::query_as(
        "SELECT count(*),count(*) FILTER (WHERE active)
         FROM public.connections WHERE agent_id=ANY($1)",
    )
    .bind(ids)
    .fetch_one(db)
    .await
}

/// Changes are already committed. A failing remote server must not turn a
/// successful write into an apparent failure that a client could retry.
pub(super) async fn after_change(state: &AppState, agents: &[i32]) {
    let ids = agents
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    match reconcile(state, &ids, false).await {
        Ok(report) if report.complete => (),
        _ => tracing::warn!(
            agents = ids.len(),
            "Connection catalogue refresh incomplete"
        ),
    }
}

async fn reconcile(
    state: &AppState,
    ids: &[i32],
    global: bool,
) -> Result<Report, ApiError> {
    let mut report = Report {
        agents_scanned: ids.len(),
        ..Default::default()
    };
    let mut documents = BTreeMap::new();
    let started: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&state.pool)
        .await?;
    for id in ids {
        match catalogue(state, *id).await {
            Ok((entries, failures)) => {
                report.agents_refreshed += 1;
                report.source_failures += failures;
                report.tools_discovered += entries.len();
                for entry in entries {
                    documents.insert(entry.definition_fingerprint.clone(), entry);
                }
            }
            Err(_) => report.agent_failures += 1,
        }
    }
    report.complete = report.agent_failures == 0 && report.source_failures == 0;
    let prune = global && report.complete && !ids.is_empty();
    index::write(state, documents, global, prune, started, &mut report).await?;
    Ok(report)
}

async fn catalogue(
    state: &AppState,
    id: i32,
) -> Result<(Vec<Document>, usize), ApiError> {
    let agent = crate::app::agent::get(&state.pool, id).await?.ok_or_else(ApiError::internal)?;
    let driver = &agent.agent_driver;
    let driver = if driver.is_empty() {
        "internal".to_owned()
    } else {
        driver.trim_matches(' ').to_ascii_lowercase()
    };
    (super::catalogue::catalogue().search)(state, id, &driver).await
}

/// Select only callable REST accounts. The public alias resolver applies mail
/// parameter mappings, inheritance and secret masking in the same snapshot.
pub async fn rest_description(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    name: &str,
    description: &str,
    default: super::capabilities::State,
) -> Result<String, ApiError> {
    use super::capabilities::{self, Capability, State};
    let rows = sqlx::query_as::<_, (i32,String,Option<State>,Option<State>)>(
        "SELECT c.id,s.code,
         coalesce(l.state,case l.enabled when true then 'enabled' when false then 'disabled' end)::text,
         coalesce(g.state,case g.enabled when true then 'enabled' when false then 'disabled' end)::text
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.connection_function_state l ON l.connection_id=c.id AND l.capability_kind='tool' AND l.function_name=$2
         LEFT JOIN public.service_function_state g ON g.service_id=c.service_id AND g.capability_kind='tool' AND g.function_name=$2
         WHERE c.agent_id=$1 AND c.active AND jsonb_typeof(s.rest_config)='object'")
        .bind(agent).bind(name).fetch_all(&mut **tx).await?;
    let cap = Capability {
        name,
        kind: Kind::Tool,
        default,
        native: true,
    };
    let eligible = rows
        .into_iter()
        .filter_map(|(id, code, local, global)| {
            let state = capabilities::project(cap, local, global, 0).effective_state;
            matches!(state, State::Enabled | State::Ask).then_some((id, code))
        })
        .collect::<Vec<_>>();
    let ids = eligible.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let aliases = super::delegated_catalogue::mail_addresses(tx, &ids).await?;
    let mut names = eligible
        .into_iter()
        .map(|(id, code)| {
            if let Some(address) = aliases.get(&id) {
                format!("service_code={code}, account_email={address}")
            } else {
                format!("service_code={code}")
            }
        })
        .collect::<Vec<_>>();
    names.sort();
    Ok(format!(
        "{}\nAvailable accounts: {}",
        description,
        names.join("; ")
    ))
}
