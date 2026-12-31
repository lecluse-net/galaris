use crate::{core::http::AppState, modules::Module};
use axum::Router;

mod agent_library;
mod attachment_metadata;
#[cfg(target_os = "linux")]
pub(crate) use attachment_metadata::upload::media as validate_attachment_media;
#[cfg(target_os="linux")]
pub(crate) use attachment_metadata::changes::detach_for_agent;
mod browse_references;
mod chat;
mod classification;
mod create;
#[cfg(target_os = "linux")]
mod deletion;
#[cfg(target_os = "linux")]
mod resource_cleanup;
#[cfg(target_os = "linux")]
pub(crate) use resource_cleanup::serve as serve_resource_cleanup;
pub(crate) mod data_lifecycle;
mod export_pdf;
pub(crate) mod file_change;
mod folder_collections;
#[cfg(target_os = "linux")]
pub(crate) use folder_collections::message_folder;
mod formats;
mod plugin_content;
pub(crate) mod file_browser;
mod file_search;
mod goal_tracking;
mod human_memory;
mod import;
pub(crate) use import::markdown_for_print;
pub(crate) use human_memory::human_memory_access;
mod library;
mod library_facets;
mod library_keywords;
#[cfg(target_os = "linux")]
mod link_card;
mod live_acl;
pub(crate) mod work_files;
pub(crate) mod mcp_reads;
mod chart;
mod data_query;
pub(crate) mod mcp_share;
pub(crate) use chat::{chat_readers, room_documents, may_display};
#[cfg(target_os = "linux")]
pub(crate) use chat::{message_document_preview, message_html_attachment};
mod format_migration;
mod logical_folder;
mod managed_write;
mod manager_projection;
mod mindmap_summary;
mod models;
mod owner_options;
mod ownership;
mod privilege_migration;
mod privileges;
pub(crate) mod projection;
pub(crate) mod realtime;
mod references;
mod safety;
mod sharing_level;
mod sharing_reads;
mod source;
pub(crate) use source::diff::line_changes;
mod summary;
mod summary_http;
mod summary_source;
pub(crate) use summary_source::canonical_data;
#[cfg(target_os = "linux")]
mod text_attachments;
#[cfg(all(test, target_os = "linux"))]
#[path = "tests/support/text_attachments_test.rs"]
mod text_attachments_test;
mod text_edit;
#[cfg(target_os = "linux")]
mod thumbnail;
pub(crate) use text_edit::{rename_goal_tracking_system, update_goal_tracking_as};
mod topic_assignment;
mod topic_catalogue;

pub(crate) use attachment_metadata::Entry as AttachmentEntry;
pub(crate) use attachment_metadata::{lock_owned_attachments, lock_owned_image, lock_owned_image_with_digest};
pub(crate) use manager_projection::reconcile_folder_placements;
#[cfg(target_os="linux")]
pub(crate) use attachment_metadata::readable_attachment;
pub(crate) use browse_references::{AGENT_BROWSE_ITEM_SQL, agent_browse_documents_sql};
pub(crate) use create::{create_goal_tracking_as, create_room_document};
pub(crate) use goal_tracking::{GoalTrackingSnapshot, load_goal_tracking_for_judgement, transfer_goal_tracking};
pub(crate) use live_acl::{agent_browse_graph_references_sql, agent_graph_references_sql};
pub(crate) use manager_projection::{project_agent_archive, project_agent_manager_transfer};
pub(crate) use summary::generate_summary;
pub(crate) use topic_assignment::{
    TopicAssignment, TopicAssignmentError, TopicKeywordMove, TopicResourceKind,
    change_topic_assignment, change_topic_assignments, topic_assignment_manual,
};
pub(crate) use topic_catalogue::{TopicResource, agent_topic_resources, list_topic_resources, reassign_retired_topic};

/// Verify one Document or Data resource from `source.uri` and `source.digest`.
/// The caller supplies `document_refs` for the selected Agent's current ACLs.
/// Decisions distinguish denied (0), verified (1), and pending provider (2).
pub(crate) fn agent_media_source_sql() -> &'static str {
    include_str!("agent_media_source.sql")
}

/// Live rights for a usage candidate. Bind viewer, acting agent, Process
/// administration, global agent management and managed-agent inclusion as $2–$6.
pub(crate) fn candidate_read_sql() -> String {
    live_acl::candidate_subquery()
}

pub(crate) fn routes() -> Router<AppState> {
    let routes = folder_collections::routes()
        .merge(owner_options::routes())
        .merge(agent_library::routes())
        .merge(library::routes())
        .merge(library_keywords::routes())
        .merge(library_facets::routes())
        .merge(sharing_reads::routes())
        .merge(source::routes())
        .merge(summary_http::read_routes())
        .merge(classification::routes())
        .merge(ownership::routes())
        .merge(logical_folder::routes())
        .merge(sharing_level::routes())
        .merge(attachment_metadata::routes())
        .merge(references::routes())
        .merge(sharing_level::owner::routes())
        .merge(source::diff::routes())
        .merge(data_lifecycle::applications::routes())
        .merge(attachment_metadata::changes::routes());
    #[cfg(target_os = "linux")]
    let routes = routes
        .merge(attachment_metadata::bundle::routes())
        .merge(text_attachments::routes());
    let routes = routes
        .merge(formats::routes())
        .merge(create::routes())
        .merge(import::routes())
        .merge(export_pdf::routes())
        .merge(summary_http::routes())
        .merge(data_lifecycle::native_edit_routes());
    #[cfg(target_os = "linux")]
    let routes = routes
        .merge(deletion::routes())
        .merge(link_card::routes())
        .merge(thumbnail::routes())
        .merge(attachment_metadata::upload::routes());
    routes
}

// Share triggers have already updated the cache. Publish only after commit.
pub(crate) fn project_account_access(
    db: &mut sqlx::PgConnection,
    _user: i32,
    _active: bool,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(invalidate_team_access(db))
}

pub(crate) fn initialize_agent_document_access(
    db: &mut sqlx::PgConnection,
    _agent: i32,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(invalidate_team_access(db))
}

pub(crate) fn project_team_access(
    db: &mut sqlx::PgConnection,
    _team: i32,
    _member: Option<i32>,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(invalidate_team_access(db))
}

pub(crate) fn project_agent_team_access(
    db: &mut sqlx::PgConnection,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(invalidate_team_access(db))
}

pub(crate) async fn invalidate_team_access(db: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "document.invalidate", None, serde_json::json!({})).await
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[
        &privilege_migration::PRESERVE,
        &privilege_migration::RESTORE,
        &format_migration::TRANSFER,
    ],
    ..Module::new("app.document")
};

/// Live canonical sources for the internal text index. Does not confer read access.
pub(crate) fn memory_projection_sources_sql() -> &'static str {
    include_str!("memory_projection.sql")
}

pub(crate) async fn after_document_updates(pool: &sqlx::PgPool, ids: &[uuid::Uuid], user: i32) {
    // The Document is final. Observer failures must not make the
    // client retry a successful write against an obsolete lock version.
    let goals = crate::app::goal::tracking_documents_changed(pool, ids, user)
        .await
        .unwrap_or_else(|_| {
            tracing::warn!(documents = ids.len(), "Goal Document observer failed");
            Vec::new()
        });
    if crate::app::memory::enqueue_document_projections(pool, ids, &goals)
        .await
        .is_err()
    {
        tracing::warn!(documents = ids.len(), "Memory Document observer failed");
    }
}

#[cfg(test)]
#[path = "tests/team_tests.rs"]
mod team_tests;

pub(crate) fn subscribe_to_agents() {
    use crate::app::agent::lifecycle::{
        ARCHIVED, CHANGES, CREATED, CREATIONS, MANAGER_CHANGED, MEMBERSHIP_CHANGED,
        MEMBERSHIPS, TEAM_RETIRING, TEAMS, TRANSFERS,
    };
    static SUBSCRIBED: std::sync::Once = std::sync::Once::new();
    SUBSCRIBED.call_once(|| {
        let _ = CREATIONS.on(CREATED, |event| {
            event.apply(|tx, created, _| Box::pin(async move {
                initialize_agent_document_access(tx, created.id).await?;
                Ok(())
            }));
        });
        let _ = CHANGES.on(ARCHIVED, |event| event.apply(project_agent_archive));
        let _ = MEMBERSHIPS.on(MEMBERSHIP_CHANGED, |event| {
            event.apply(|db, ()| project_agent_team_access(db));
        });
        let _ = TRANSFERS.on(MANAGER_CHANGED, |event| {
            event.apply(|db, transfer| project_agent_manager_transfer(
                db, transfer.agent, transfer.previous, transfer.next,
            ));
        });
        let _ = TEAMS.on(TEAM_RETIRING, |event| {
            event.apply(|db, team| project_team_access(db, team, None));
        });
    });
}
