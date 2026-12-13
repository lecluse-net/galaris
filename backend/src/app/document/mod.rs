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
mod formats;
pub(crate) mod file_browser;
mod file_search;
mod goal_tracking;
mod human_memory;
mod import;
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
mod text_attachments_test;
mod text_edit;
#[cfg(target_os = "linux")]
mod thumbnail;
pub(crate) use text_edit::{rename_goal_tracking_system, update_goal_tracking_as};
mod topic_assignment;
mod topic_catalogue;

pub(crate) use attachment_metadata::lock_owned_image;
pub(crate) use attachment_metadata::Entry as AttachmentEntry;
pub(crate) use manager_projection::reconcile_folder_placements;
#[cfg(target_os="linux")]
pub(crate) use attachment_metadata::readable_attachment;
pub(crate) use browse_references::agent_browse_documents_sql;
pub(crate) use create::{create_goal_tracking, create_goal_tracking_as, create_room_document};
pub(crate) use goal_tracking::{GoalTrackingSnapshot, load_goal_tracking_for_judgement, transfer_goal_tracking};
pub(crate) use live_acl::{agent_browse_graph_references_sql, agent_graph_references_sql};
pub(crate) use manager_projection::{project_agent_archive, project_agent_manager_transfer};
pub(crate) use summary::generate_summary;
pub(crate) use topic_assignment::{
    TopicAssignment, TopicAssignmentError, TopicKeywordMove, TopicResourceKind,
    change_topic_assignment, topic_assignment_manual,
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

pub(crate) fn coexist_routes() -> Router<AppState> {
    let routes = folder_collections::routes()
        .merge(owner_options::routes())
        .merge(agent_library::routes())
        .merge(library::routes())
        .merge(library_keywords::routes())
        .merge(library_facets::routes())
        .merge(sharing_reads::routes())
        .merge(classification::coexist_routes())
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
    routes
}

pub(crate) fn routes() -> Router<AppState> {
    let routes = coexist_routes()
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
        .merge(attachment_metadata::changes::standalone())
        .merge(attachment_metadata::upload::routes());
    routes
}

pub(crate) fn project_account_access(
    db: &mut sqlx::PgConnection,
    user: i32,
    active: bool,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        if active {
            sqlx::query(include_str!("project_account_access.sql"))
                .bind(user)
                .execute(db)
                .await?;
        } else {
            sqlx::query("DELETE FROM share_effective_access e USING share_configs c WHERE e.user_id=$1 AND e.share_id=c.id AND c.resource_kind='document'")
                .bind(user).execute(db).await?;
        }
        Ok(())
    })
}

/// Seed the new Agent's globally readable/writable Documents in the same
/// transaction as creation. The caller holds the shared resource-policy lock.
pub(crate) fn initialize_agent_document_access(
    db: &mut sqlx::PgConnection,
    agent: i32,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        sqlx::query(
            "INSERT INTO public.share_effective_access AS e(share_id,agent_id,can_write)
             SELECT d.share_id,a.id,c.global_access=2
             FROM public.documents d JOIN public.share_configs c ON c.id=d.share_id
             JOIN public.agents a ON a.id=$1 AND a.deleted_at IS NULL
             WHERE d.deleted_at IS NULL AND c.deleted_at IS NULL
               AND c.resource_kind='document' AND c.global_access>0
             ON CONFLICT(agent_id,share_id) DO UPDATE SET can_write=true
             WHERE excluded.can_write AND NOT e.can_write",
        )
        .bind(agent)
        .execute(db)
        .await?;
        Ok(())
    })
}

/// Refresh document permissions changed by a team mutation under the caller's
/// sharing lock. PostgreSQL delivers the invalidation only after commit.
pub(crate) fn project_team_access(
    db: &mut sqlx::PgConnection,
    team: i32,
    member: Option<i32>,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    project_team_rules(db, team, member, None)
}

pub(crate) fn project_agent_team_access(
    db: &mut sqlx::PgConnection,
    team: i32,
    agent: i32,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    project_team_rules(db, team, None, Some(agent))
}

fn project_team_rules(
    db: &mut sqlx::PgConnection,
    team: i32,
    user: Option<i32>,
    agent: Option<i32>,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        sqlx::query(concat!(
            include_str!("project_team_access.sql"),
            include_str!("project_effective_access.sql")
        ))
        .bind(team)
        .bind(user)
        .bind(agent)
        .execute(&mut *db)
        .await?;
        invalidate_team_access(db).await
    })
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
