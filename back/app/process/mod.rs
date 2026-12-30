use crate::modules::Module;

mod agent_call;
pub(crate) use agent_call::{AgentCorrelation,ExecutionLookup};
mod bpmn_linear_compiler;
pub(crate) mod browser;
mod document_format_migration;
mod decisions;
mod definition_history;
mod definition_detail;

/// Committed changes can make a definition eligible for projection.
pub(crate) const DEFINITION_CHANGED: &str = "process.definition_changed";
pub(crate) static DEFINITION_SIGNALS: std::sync::LazyLock<crate::core::events::Events<()>> =
    std::sync::LazyLock::new(Default::default);
pub(crate) use definition_detail::compiled as compiled_definition;
mod definition_archive;
mod definition_store;
mod definition_write;
mod definition_validation;
mod call_targets;
mod definition_owner;
mod definition_maintenance;
mod definition_list;
mod collaborations;
pub(crate) mod message_flows;
mod people;
mod resource_options;
pub(crate) mod resources;
pub(crate) use decisions::authorize_decision;
mod execution_plan;
mod python_runner;
mod legacy_graph;
pub(crate) mod human_requests;
pub(crate) mod external_discovery;
pub(crate) mod mcp;
mod models;
mod privileges;
pub(crate) mod realtime;
mod references;
pub(crate) use references::{ProcessReference, data_usages, reference_titles};
mod run_access;
pub(crate) mod replacement;
mod run_router;
mod run_delete;
mod run_list;
mod external_definitions;
mod engine_services;
mod operations;
pub(crate) mod retention;
pub(crate) mod rest_activities;
mod catalogue;
mod children;
mod internal_activities;
mod internal_metrics;
mod internal_nodes;
#[cfg(target_os = "linux")]
mod run_download;
#[cfg(target_os = "linux")]
mod internal_files;
#[cfg(target_os = "linux")]
mod variable_content;
mod export;
mod memory_output;
pub(crate) use memory_output::{
    AVAILABLE_SUCCESSES, MemoryDefinition, memory_definition, memory_output, memory_run,
};
mod external_edits;
mod external_callback;
mod external_admission;
mod external_dispatch;
mod external_sync;
pub(crate) mod external_worker;
mod external_refresh;
mod external_cancel;
mod metrics;
mod provenance;
mod variable_history;
pub(crate) use run_router::{room_runs, work_evidence};
mod scheduled_control;
mod native_launch;
mod launch_files;
mod rest_start;
mod native_retry;
mod simulation;
mod lab_simulation;
pub(crate) use lab_simulation::{lab_definition, simulate_lab_case};
pub(crate) use simulation::simulate;
mod lab;
pub(crate) use lab::{
    TERMINAL_RUN_IDS, agent_can_read_native, lab_run_evidence, lab_source, launch_lab_case, lock_native_source,
    lock_visible_revision,
};
#[cfg(test)]
pub(crate) use lab::advance_lab_run;
mod run_inputs;
mod run_events;
pub(crate) mod signal_deliveries;
pub(crate) mod signal_starts;
pub(crate) use scheduled_control::cancel_lab_run;
pub(crate) mod scheduled_admission;
pub(crate) mod scheduled_definition;
mod scheduled_run_router;
pub(crate) mod setup_status;
pub(crate) mod scheduled_status;
pub(crate) mod scheduled_worker;
mod sharing_router;
pub(crate) use sharing_router::chat_readers;

/// Dataset reference discovery uses definition access for both definitions
/// and runs. Bind viewer, global agent management, acting agent and admin as $2–$5.
pub(crate) fn definition_read_sql() -> String {
    format!(
        "{} SELECT d.id,d.label,d.code,d.bpmn_xml,{} AS can_write FROM public.process_definitions d {}
         WHERE d.deleted_at IS NULL AND d.code IS NOT NULL AND {}",
        run_access::PRINCIPALS, run_access::NATIVE_WRITE_ACL, run_access::SHARE_CONFIG, run_access::NATIVE_ACL
    )
}

/// Apply the native definition policy as a single acting Agent, without
/// human management or PROCESS_ADMIN privileges. Bind the Agent as $1.
pub(crate) fn agent_attachment_sql() -> String {
    let agent_policy = |sql: &str| sql.replace("$2", "NULL::integer")
        .replace("$3", "false").replace("$4", "$1").replace("$5", "false");
    include_str!("agent_attachment.sql")
        .replace("/* principals */", &agent_policy(run_access::PRINCIPALS))
        .replace("/* sharing */", run_access::SHARE_CONFIG)
        .replace("/* read definition */", &agent_policy(run_access::NATIVE_ACL))
        .replace("/* local delegation */", crate::app::services::process_administration_sql())
}

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    let router = scheduled_run_router::profile_routes()
        .merge(run_router::routes())
        .merge(people::routes())
        .merge(definition_history::routes())
        .merge(definition_maintenance::routes())
        .merge(definition_list::routes())
        .merge(collaborations::routes())
        .merge(resource_options::routes())
        .merge(sharing_router::options_routes())
        .merge(sharing_router::routes())
        .merge(run_list::routes())
        .merge(external_definitions::routes())
        .merge(engine_services::routes())
        .merge(operations::routes())
        .merge(retention::routes())
        .merge(catalogue::routes())
        .merge(children::routes())
        .merge(internal_activities::routes())
        .merge(internal_metrics::routes())
        .merge(internal_nodes::routes())
        .merge(export::routes())
        .merge(external_edits::routes())
        .merge(provenance::routes())
        .merge(variable_history::routes())
        .merge(scheduled_run_router::routes())
        .merge(native_launch::routes())
        .merge(native_retry::routes())
        .merge(simulation::routes())
        .merge(resource_options::preview_routes())
        .merge(run_inputs::routes())
        .merge(run_events::routes())
        .merge(definition_detail::routes())
        .merge(definition_archive::routes())
        .merge(definition_write::routes())
        .merge(definition_validation::routes())
        .merge(collaborations::edit_routes())
        .merge(call_targets::routes())
        .merge(definition_owner::routes())
        .merge(external_callback::routes())
        .merge(external_admission::routes())
        .merge(external_sync::routes())
        .merge(run_router::analysis::routes())
        .merge(run_delete::routes())
        .merge(external_refresh::routes())
        .merge(external_cancel::routes())
        .merge(metrics::routes())
        .merge(scheduled_control::routes());
    #[cfg(target_os = "linux")]
    let router = router.merge(internal_files::routes()).merge(run_download::routes()).merge(variable_content::routes());
    router
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&document_format_migration::TRANSFER],
    ..Module::new("app.process")
};

/// Live participation requires both the Agent's definition access and the
/// human reader's own access. Parameters are Agent, user, global and admin.
pub(crate) fn active_round_runs_sql() -> String {
    let candidate = run_access::visible_run_projection(
        "r.id, r.status, r.engine_code, r.created_at, r.started_at, r.updated_at, r.finished_at,
         r.launch_snapshot, r.engine_metadata",
        "",
        "(r.launcher_agent_id=$1 OR (r.engine_code='galaris' AND r.launch_snapshot->'participant_agents' @> jsonb_build_array($1::integer)))
         AND r.status IN ('queued','running','waiting','unknown')
         AND (r.engine_metadata#>>'{native,cancel_requested}')::boolean IS NOT TRUE
         AND (r.engine_metadata#>>'{native,paused}')::boolean IS NOT TRUE",
    );
    let human = candidate.replace("$4", "NULL::integer").replace("$5", "$4");
    let agent = candidate.replace("$2", "NULL::integer").replace("$3", "false")
        .replace("$4", "$1").replace("$5", "false");
    format!("SELECT h.* FROM ({human}) h WHERE h.engine_code <> 'galaris'
             OR h.id IN (SELECT a.id FROM ({agent}) a)")
}

/// Process runs launched from visible Work items, with the same live policy
/// as the run browser. Callers authorize the Work identifiers separately.
pub(crate) async fn visible_work_runs(
    db: &mut sqlx::PgConnection,
    actor: &crate::core::user::Actor,
    work: &[uuid::Uuid],
) -> Result<Vec<serde_json::Value>, sqlx::Error> {
    visible_mail_runs(db, actor, work, &[]).await
}

pub(crate) async fn visible_mail_runs(
    db: &mut sqlx::PgConnection, actor: &crate::core::user::Actor,
    work: &[uuid::Uuid], direct: &[uuid::Uuid],
) -> Result<Vec<serde_json::Value>, sqlx::Error> {
    if work.is_empty() && direct.is_empty() {
        return Ok(vec![]);
    }
    let grants = run_access::Grants::read(db, actor).await?;
    if !grants.any(&["PROCESS_READ", "PROCESS_ADMIN"]) {
        return Ok(vec![]);
    }
    let (global, admin) = grants.management();
    let query = run_access::visible_run_projection(
        "jsonb_build_object('kind','process','id',r.id,'label',d.label,'status',r.status,
            'created_at',r.created_at,'work_id',r.work_id,'engine',r.engine_code)",
        "",
        "(r.work_id=ANY($1::uuid[]) OR (r.id=ANY($6::uuid[]) AND r.requester_user_id=$2)) AND d.deleted_at IS NULL",
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "{query} ORDER BY r.created_at DESC,r.id"
    )))
    .bind(work)
    .bind(actor.user.id)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .bind(direct)
    .fetch_all(db)
    .await
}

pub(crate) fn engine_settings(host: String) -> axum::Router<crate::core::http::AppState> {
    use crate::bridge::n8n;
    axum::Router::new()
        .route("/api/n8n/settings", n8n::settings(host))
        .route("/api/n8n/test", n8n::test_connection())
}

pub(crate) fn execution_lookup() -> ExecutionLookup {
    crate::bridge::n8n::EXECUTION_LOOKUP
}

pub(crate) fn discovery_routes(host: String) -> axum::Router<crate::core::http::AppState> {
    use crate::bridge::n8n;
    external_discovery::routes(
        vec![external_discovery::DefinitionDiscovery {
            service_code: n8n::SERVICE_CODE,
            discover: n8n::discover_definitions,
        }],
        host,
    )
}
