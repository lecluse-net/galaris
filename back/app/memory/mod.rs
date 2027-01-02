use crate::{core::http::AppState, modules::Module};
use axum::Router;

pub(crate) mod round_requests;
mod access;
pub(crate) mod acquisition;
mod browse;
pub(crate) use browse::EVIDENCE_SOURCE;
pub(crate) mod round_context;
pub(crate) use browse::file_search::{browse_files, console_file_bytes, file_search, file_search_allowed, read_file};
pub(crate) use browse::file_search::{FileOrigin, admit_file_search, authorize_files, indexed_query, ranked_files};
#[cfg(test)]
pub(crate) use browse::file_search::{seed_private_text, seed_indexed_text};
pub(crate) use browse::calendar_match::canonical_anchor;
pub(crate) use browse::federated;
mod catalogue_titles;
pub(crate) mod catalogue_projection;
use galaris_app_memory::companion_nodes;
mod companions;
pub(crate) use companions::{
    companions, document_reference_targets, lock_attachment_nodes, project_attachment_nodes,
    reconcile_structure_links, refresh_indexes, retire_folder_nodes,
};
pub(crate) use catalogue_titles::reconcile_service_root_titles;
pub(crate) use browse::agenda::{agenda, agenda_sources_visible};
pub(crate) use browse::upcoming;
mod cleanup_journal;
#[cfg(target_os = "linux")]
mod cleanup_runtime;
pub(crate) mod contact_projection;
pub(crate) use contact_projection::merge_contact_links;
pub(crate) mod deduplication;
mod forgetting;
mod graph_state;
mod link_router;
mod links;
mod finding_router;
mod findings;
pub(crate) use findings::{FindingCandidate, ProposedFinding, finding_candidates, propose_findings};
mod graph_roots;
mod graph_expand;
mod graph_resources;
#[cfg(target_os="linux")]
pub(crate) use forgetting::retire_managed_file;
pub(crate) use forgetting::forget_resource_memories;
pub(crate) mod indexing;
pub(crate) use indexing::documents::document_wakeup;
mod item_router;
mod items;
pub(crate) use items::independent_note;
mod lab_recall;
pub(crate) use lab_recall::lab_recall;
mod legacy_cleanup;
mod library_state;
mod link_reconciliation;
mod managed_cleanup;
mod metrics;
mod models;
mod privileges;
pub(crate) mod goal_source;
mod projection;
pub(crate) use projection::sources::process::project_process;
#[cfg(test)]
pub(crate) use projection::stage_index;
pub(crate) use projection::stage_goal_projections;
pub(crate) use projection::{enqueue_document_projections, enqueue_document_projection, stage_document_structure};
pub(crate) use projection::{DUE_DOCUMENT_PROJECTIONS, consume_document_projections};
mod recall;
mod rebuild;
pub(crate) use rebuild::rebuild;
pub(crate) mod realtime;
mod reference_integrity;
mod router;
mod storage_retention;
pub(crate) mod topic_projection;
pub(crate) mod media_analysis;

#[cfg(target_os = "linux")]
pub(crate) use cleanup_runtime::CleanupRoots;
pub(crate) use forgetting::{ContactForgetError, ContactForgetOutcome, forget_contact_memories, forget_personal};
#[cfg(target_os = "linux")]
pub(crate) use legacy_cleanup::LegacyCleanup;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use legacy_cleanup::process_legacy_cleanup;
#[cfg(target_os = "linux")]
pub(crate) use managed_cleanup::{ManagedCleanup, process_managed_cleanup};
#[cfg(target_os = "linux")]
pub(crate) use storage_retention::{protect_document_cleanup, protect_storage_orphan};

pub(crate) fn routes() -> Router<AppState> {
    item_router::routes()
        .merge(finding_router::apply_routes())
        .merge(library_state::routes())
        .merge(link_reconciliation::routes())
        .merge(router::routes())
        .merge(metrics::routes())
        .merge(browse::routes())
        .merge(graph_state::routes())
        .merge(link_router::routes())
        .merge(finding_router::routes())
        .merge(graph_roots::routes())
        .merge(graph_expand::routes())
        .merge(browse::agenda::routes())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&reference_integrity::PREPARE],
    reconcilers: &[&cleanup_journal::STORAGE_CLEANUP],
    ..Module::new("app.memory")
};

pub(crate) fn subscribe_to_agents() {
    use crate::app::agent::lifecycle::{
        ARCHIVED, CHANGES, MEMBERSHIP_CHANGED, MEMBERSHIPS, PROFILES, PROFILES_CHANGED,
        TEAM_RETIRED, TEAMS, UPDATED,
    };
    static SUBSCRIBED: std::sync::Once = std::sync::Once::new();
    SUBSCRIBED.call_once(|| {
        let _ = PROFILES.on(PROFILES_CHANGED, |event| {
            event.apply(|db, ids| Box::pin(async move {
                projection::stage_agent_profiles(db, &ids).await
            }));
        });
        let _ = CHANGES.on(UPDATED, |event| {
            event.apply(|db, id| Box::pin(async move {
                projection::stage_agent_profiles(db, &[id]).await
            }));
        });
        let _ = CHANGES.on(ARCHIVED, |event| {
            event.apply(|db, id| Box::pin(projection::stage_agent_archive(db, id)));
        });
        let _ = MEMBERSHIPS.on(MEMBERSHIP_CHANGED, |event| {
            event.apply(|db, ()| Box::pin(realtime::invalidate_team_access(db)));
        });
        let _ = TEAMS.on(TEAM_RETIRED, |event| {
            event.apply(|db, _| Box::pin(realtime::invalidate_team_access(db)));
        });
    });
}

pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");

#[cfg(test)]
#[path = "tests/recall_fixture.rs"]
pub(crate) mod recall_fixture;

pub(crate) mod execution_port;
