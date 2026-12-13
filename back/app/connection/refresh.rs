//! Reconcile the shared tool search projection. Search candidates are public
//! metadata only. Every actual invocation still checks live account policy.
use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};

use super::capabilities::Kind;
use crate::{
    app::services::{self, external_mcp, inventory_router},
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

mod index;

/// Supplied only by coexist_routes. A client cannot switch the executing worker.
#[derive(Clone, Copy)]
pub(super) struct PythonWorker;
pub(super) type Worker = Option<axum::Extension<PythonWorker>>;
use index::Document;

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
pub(crate) struct CatalogueRefresh {
    totals: Report,
    failed: Vec<i32>,
}

impl CatalogueRefresh {
    pub(crate) async fn agent(&mut self, state: &AppState, id: i32) -> Result<(), ApiError> {
        let report = reconcile(None, state, &[id], false).await?;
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

    pub(crate) fn outcome(mut self, remaining: &[i32], error: Option<&str>) -> Value {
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
    worker: Worker,
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Report>, ApiError> {
    let rights = &["CONNECTION_EDIT"];
    authorize::require_any(&state.pool, &actor, &headers, rights).await?;
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, rights).await? {
        return Err(authorize::missing_privileges(&headers, rights));
    }
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let ids=sqlx::query_scalar::<_,i32>(
        "SELECT id FROM public.agents WHERE deleted_at IS NULL AND (user_id=$1 OR $2) ORDER BY id FOR UPDATE")
        .bind(actor.user.id).bind(global).fetch_all(&mut *tx).await?;
    let mut created = 0;
    for id in &ids {
        let count = "SELECT count(*) FROM public.connections WHERE agent_id=$1";
        let before = sqlx::query_scalar::<_, i64>(count)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        services::initialize_agent_connections(&mut tx, *id)
            .await
            .map_err(|_| ApiError::internal())?;
        created += sqlx::query_scalar::<_, i64>(count)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?
            - before;
    }
    tx.commit().await?;
    let mut report = reconcile(worker, &state, &ids, global).await?;
    report.created = created;
    Ok(Json(report))
}

/// Changes are already committed. A failing remote server must not turn a
/// successful write into an apparent failure that a client could retry.
pub(super) async fn after_change(worker: Worker, state: &AppState, agents: &[i32]) {
    let ids = agents
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    match reconcile(worker, state, &ids, false).await {
        Ok(report) if report.complete => (),
        _ => tracing::warn!(
            agents = ids.len(),
            "Connection catalogue refresh incomplete"
        ),
    }
}

async fn reconcile(
    worker: Worker,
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
        match catalogue(worker.is_some(), state, *id).await {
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
    python: bool,
    state: &AppState,
    id: i32,
) -> Result<(Vec<Document>, usize), ApiError> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let driver=sqlx::query_scalar::<_,String>("SELECT lower(trim(coalesce(nullif(agent_driver,''),'internal'))) FROM public.agents WHERE id=$1 AND deleted_at IS NULL")
        .bind(id).fetch_one(&mut *tx).await?;
    if !matches!(
        driver.as_str(),
        "internal" | "claude_embedded" | "openai_messages"
    ) {
        return Err(ApiError::internal());
    }
    let mut tools = native(python, &mut tx, state, id, &driver).await?;
    let expected=sqlx::query_scalar::<_,i64>("SELECT count(*) FROM public.connections c JOIN public.services s ON s.id=c.service_id
       WHERE c.agent_id=$1 AND c.active AND s.mcp_config IS NOT NULL AND s.mcp_config<>'null'::jsonb")
        .bind(id).fetch_one(&mut *tx).await? as usize;
    if expected == 0 {
        return Ok((tools, 0));
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let mut accounts = external_mcp::accounts(&mut tx, id, key, Kind::Tool).await?;
    tx.commit().await?;
    if external_mcp::refresh(&state.pool, key, &accounts, None).await {
        let mut tx = state.pool.begin().await?;
        accounts = external_mcp::accounts(&mut tx, id, key, Kind::Tool).await?;
        tx.commit().await?;
    }
    let found = external_mcp::discover(&state.pool, accounts.clone(), false, None).await;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let current = external_mcp::accounts(&mut tx, id, key, Kind::Tool).await?;
    if current != accounts {
        return Err(ApiError::internal());
    }
    let failures = expected.saturating_sub(found.len());
    let mut skipped = BTreeSet::new();
    let mut metadata = BTreeMap::new();
    let mut names = tools
        .iter()
        .map(|t| t.name.clone())
        .collect::<BTreeSet<_>>();
    for tool in external_mcp::definitions(&found, &current) {
        let name = tool["name"].as_str().ok_or_else(ApiError::internal)?;
        let connection =
            external_mcp::bound_account(&current, name).ok_or_else(ApiError::internal)?;
        // A provider can reflect authorization material even inside an input
        // schema. Apply the same guard as the public diagnostic before writing
        // to the shared index or sending any text to an embedding service.
        if let std::collections::btree_map::Entry::Vacant(slot) = metadata.entry(connection) {
            let service_id = sqlx::query_scalar(
                "SELECT service_id FROM public.connections WHERE id=$1 AND agent_id=$2 AND active",
            )
            .bind(connection)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            let account = super::management_read::Metadata {
                id: connection,
                agent_id: id,
                service_id,
                active: true,
                managed: true,
            };
            slot.insert(super::diagnostics::saved(&mut tx, state, &account).await?);
        }
        if !metadata[&connection]
            .as_ref()
            .is_some_and(|target| public_metadata(target, &tool))
        {
            skipped.insert(connection);
            continue;
        }
        let entry = Document::new(
            &driver,
            name,
            tool["description"].as_str().unwrap_or_default(),
            &tool["inputSchema"],
            None,
        );
        if !names.insert(entry.name.clone()) {
            return Err(ApiError::internal());
        }
        tools.push(entry)
    }
    Ok((tools, failures + skipped.len()))
}

fn public_metadata(target: &external_mcp::Inventory, value: &Value) -> bool {
    match value {
        Value::String(text) => target.safe_metadata(text),
        Value::Array(values) => values.iter().all(|v| public_metadata(target, v)),
        Value::Object(fields) => fields
            .iter()
            .all(|(k, v)| target.safe_metadata(k) && public_metadata(target, v)),
        _ => true,
    }
}

async fn native(
    python: bool,
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    agent: i32,
    driver: &str,
) -> Result<Vec<Document>, ApiError> {
    let tools = inventory_router::agent_tools::native(tx, state, agent, driver, python).await?;
    let mut entries = Vec::new();
    for tool in tools {
        // The dashboard may advertise tools conditional on a live conversation
        // or a running retrospective. Neither exists during an index refresh.
        // Avatar and process engine checks have already run in Visibility.
        if tool.available_when.is_some() && !tool.admin {
            continue;
        }
        let description = if tool.name == "rest_request" {
            rest_description(tx, agent, tool).await?
        } else {
            tool.description.clone()
        };
        entries.push(Document::new(
            driver,
            &tool.name,
            &description,
            &tool.schema,
            tool.effect.as_ref(),
        ));
    }
    Ok(entries)
}

/// Select only callable REST accounts. The public alias resolver applies mail
/// parameter mappings, inheritance and secret masking in the same snapshot.
async fn rest_description(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &inventory_router::Definition,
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
        .bind(agent).bind(&tool.name).fetch_all(&mut **tx).await?;
    let cap = Capability {
        name: &tool.name,
        kind: Kind::Tool,
        default: tool.default,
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
        tool.description,
        names.join("; ")
    ))
}
