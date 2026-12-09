use crate::{core::http::AppState, modules::Module};
use axum::Router;

mod agent_library;
mod attachment_metadata;
mod browse_references;
mod classification;
mod create;
pub(crate) mod data_lifecycle;
mod goal_tracking;
mod library;
mod library_facets;
mod library_keywords;
mod live_acl;
mod logical_folder;
mod managed_write;
mod format_migration;
mod mindmap_summary;
mod manager_projection;
mod models;
mod owner_options;
mod ownership;
mod privilege_migration;
mod privileges;
pub(crate) mod realtime;
mod safety;
mod sharing_level;
mod sharing_reads;
mod source;
mod summary;
mod summary_http;
mod summary_source;
mod text_edit;
#[cfg(target_os = "linux")]
mod text_attachments;
mod topic_catalogue;
mod topic_assignment;
#[cfg(all(test, target_os = "linux"))]
mod text_attachments_test;

pub(crate) use summary::generate_summary;
pub(crate) use browse_references::agent_browse_documents_sql;
pub(crate) use create::create_goal_tracking;
pub(crate) use goal_tracking::{GoalTrackingSnapshot, load_goal_tracking_for_judgement};
pub(crate) use live_acl::{agent_browse_graph_references_sql, agent_graph_references_sql};
pub(crate) use manager_projection::{project_agent_archive, project_agent_manager_transfer};
pub(crate) use topic_catalogue::{TopicResource, list_topic_resources, reassign_retired_topic};
pub(crate) use topic_assignment::{
    TopicAssignment, TopicAssignmentError, TopicKeywordMove, TopicResourceKind,
    change_topic_assignment,
};

/// Verify one Document or Data resource from `source.uri` and `source.digest`.
/// The caller supplies `document_refs` for the selected Agent's current ACLs.
/// Decisions distinguish denied (0), verified (1), and pending provider (2).
pub(crate) fn agent_media_source_sql() -> &'static str {
    include_str!("agent_media_source.sql")
}

pub(crate) fn routes() -> Router<AppState> {
    let routes = source::routes()
        .merge(create::routes())
        .merge(classification::routes())
        .merge(owner_options::routes())
        .merge(ownership::routes())
        .merge(summary_http::routes())
        .merge(data_lifecycle::native_edit_routes())
        .merge(agent_library::routes())
        .merge(library::routes())
        .merge(library_keywords::routes())
        .merge(logical_folder::routes());
    let routes = routes.merge(library_facets::routes()).merge(sharing_reads::routes())
        .merge(sharing_level::routes())
        .merge(attachment_metadata::routes());
    #[cfg(target_os = "linux")]
    let routes = routes.merge(text_attachments::routes());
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
        crate::core::websocket::notify(db, "document.invalidate", None, serde_json::json!({})).await
    })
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
