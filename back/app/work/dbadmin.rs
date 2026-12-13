//! Preserve Work identities when moving from the former Task domain.

use sqlx::{Executor, PgConnection};

use crate::core::dbadmin::{
    DbAdminError,
    module_actions::{ModuleAction, Phase},
    schema_projection::{RenameOwned, SchemaProjection},
};

const RENAME: RenameOwned = RenameOwned {
    tables: &[
        ("tasks", "work"),
        ("task_amendments", "work_amendments"),
        ("task_attempts", "work_attempts"),
        ("task_file_link_repairs", "work_file_link_repairs"),
        ("conversation_task_links", "conversation_work_links"),
        ("lab_tasks", "lab_work_items"),
        ("lab_task_diagnoses", "lab_work_diagnoses"),
        ("service_task_mcp_receipts", "service_work_mcp_receipts"),
    ],
    columns: &[
        ("agents", "task_harness_id", "work_harness_id"),
        ("calendar_triggers", "task_id", "work_id"),
        ("code_conversation_links", "task_id", "work_id"),
        ("code_display_requests", "task_id", "work_id"),
        ("conversation_notification_resolutions", "task_link_id", "work_link_id"),
        ("conversation_work_links", "task_id", "work_id"),
        ("conversation_work_links", "notification_task_attempt_count", "notification_work_attempt_count"),
        ("document_revisions", "task_id", "work_id"),
        ("document_sources", "task_id", "work_id"),
        ("failure_incidents", "task_id", "work_id"),
        ("failure_incidents", "task_attempt_id", "work_attempt_id"),
        ("goal_cycles", "task_id", "work_id"),
        ("goal_cycles", "task_cost", "work_cost"),
        ("goal_cycles", "task_finished_at", "work_finished_at"),
        ("lab_agent_reviews", "task_id", "work_id"),
        ("lab_commands", "task_id", "work_id"),
        ("lab_evaluation_cases", "source_task_id", "source_work_id"),
        ("lab_evaluation_cases", "source_task_revision", "source_work_revision"),
        ("lab_evaluation_runs", "requester_task_id", "requester_work_id"),
        ("lab_operations", "task_id", "work_id"),
        ("lab_work_diagnoses", "task_id", "work_id"),
        ("lab_work_diagnoses", "task_revision", "work_revision"),
        ("lab_work_items", "task_id", "work_id"),
        ("llm_calls", "task_id", "work_id"),
        ("llm_calls", "task_attempt_id", "work_attempt_id"),
        ("llm_document_analyses", "task_id", "work_id"),
        ("memory_revisions", "task_id", "work_id"),
        ("memory_sources", "task_id", "work_id"),
        ("memory_usages", "task_id", "work_id"),
        ("multimedia_generations", "task_id", "work_id"),
        ("process_node_attempts", "task_id", "work_id"),
        ("process_runs", "task_id", "work_id"),
        ("process_runs", "await_task_id", "await_work_id"),
        ("service_work_mcp_receipts", "task_id", "work_id"),
        ("services", "task_config", "work_config"),
        ("work", "source_task_id", "source_work_id"),
        ("work_amendments", "task_id", "work_id"),
        ("work_attempts", "task_id", "work_id"),
        ("work_file_link_repairs", "task_id", "work_id"),
    ],
    indexes: &[
        ("agents", "ix_agents_task_harness_id", "ix_agents_work_harness_id"),
        ("code_conversation_links", "ix_code_conversation_links_task_id", "ix_code_conversation_links_work_id"),
        ("conversation_work_links", "ix_conversation_task_links_notification_lease_expires_at", "ix_conversation_work_links_notification_lease_expires_at"),
        ("conversation_work_links", "ix_conversation_task_links_notification_lease_token", "ix_conversation_work_links_notification_lease_token"),
        ("conversation_work_links", "ix_conversation_task_links_notification_message_id", "ix_conversation_work_links_notification_message_id"),
        ("conversation_work_links", "ix_conversation_task_links_round_id", "ix_conversation_work_links_round_id"),
        ("conversation_work_links", "ix_conversation_task_links_task_id", "ix_conversation_work_links_work_id"),
        ("document_revisions", "ix_document_revisions_task_id", "ix_document_revisions_work_id"),
        ("document_sources", "ix_document_sources_task_id", "ix_document_sources_work_id"),
        ("failure_incidents", "ix_failure_incidents_task_attempt_id", "ix_failure_incidents_work_attempt_id"),
        ("failure_incidents", "ix_failure_incidents_task_id", "ix_failure_incidents_work_id"),
        ("goal_cycles", "ix_goal_cycles_task_finished_at", "ix_goal_cycles_work_finished_at"),
        ("goal_cycles", "ix_goal_cycles_task_id", "ix_goal_cycles_work_id"),
        ("lab_evaluation_cases", "ix_lab_evaluation_cases_source_task_id", "ix_lab_evaluation_cases_source_work_id"),
        ("lab_operations", "ix_lab_operations_task_id", "ix_lab_operations_work_id"),
        ("lab_work_diagnoses", "ix_lab_task_diagnoses_task_created", "ix_lab_work_diagnoses_work_created"),
        ("llm_calls", "ix_llm_calls_task_attempt_id", "ix_llm_calls_work_attempt_id"),
        ("llm_calls", "ix_llm_calls_task_id", "ix_llm_calls_work_id"),
        ("llm_document_analyses", "ix_llm_document_analyses_task_id", "ix_llm_document_analyses_work_id"),
        ("memory_revisions", "ix_memory_revisions_task_id", "ix_memory_revisions_work_id"),
        ("memory_sources", "ix_memory_sources_task_id", "ix_memory_sources_work_id"),
        ("memory_usages", "ix_memory_usages_task_id", "ix_memory_usages_work_id"),
        ("multimedia_generations", "ix_multimedia_generations_task_id", "ix_multimedia_generations_work_id"),
        ("process_runs", "ix_process_runs_await_task_id", "ix_process_runs_await_work_id"),
        ("process_runs", "ix_process_runs_task_id", "ix_process_runs_work_id"),
        ("service_work_mcp_receipts", "ix_service_task_mcp_receipts_agent_id", "ix_service_work_mcp_receipts_agent_id"),
        ("work_amendments", "ix_task_amendments_task_id", "ix_work_amendments_work_id"),
        ("work_attempts", "ix_task_attempts_lease_token", "ix_work_attempts_lease_token"),
        ("work_attempts", "ix_task_attempts_task_id", "ix_work_attempts_work_id"),
        ("work_file_link_repairs", "ix_task_file_link_repairs_available_at", "ix_work_file_link_repairs_available_at"),
        ("work_file_link_repairs", "ix_task_file_link_repairs_task_id", "ix_work_file_link_repairs_work_id"),
        ("work", "ix_tasks_agent_id", "ix_work_agent_id"),
        ("work", "ix_tasks_agent_recent", "ix_work_items_agent_recent"),
        ("work", "ix_tasks_contact_memory_item_id", "ix_work_contact_memory_item_id"),
        ("work", "ix_tasks_goal_id", "ix_work_goal_id"),
        ("work", "ix_tasks_id", "ix_work_id"),
        ("work", "ix_tasks_lease_expires_at", "ix_work_lease_expires_at"),
        ("work", "ix_tasks_lease_token", "ix_work_lease_token"),
        ("work", "ix_tasks_messenger_connection_id", "ix_work_messenger_connection_id"),
        ("work", "ix_tasks_messenger_message_id", "ix_work_messenger_message_id"),
        ("work", "ix_tasks_next_attempt_at", "ix_work_next_attempt_at"),
        ("work", "ix_tasks_parent_id", "ix_work_parent_id"),
        ("work", "ix_tasks_recent", "ix_work_items_recent"),
        ("work", "ix_tasks_requester_agent_id", "ix_work_requester_agent_id"),
        ("work", "ix_tasks_requester_user_id", "ix_work_requester_user_id"),
        ("work", "ix_tasks_source_task_id", "ix_work_source_work_id"),
        ("work", "ix_tasks_topic_id", "ix_work_topic_id"),
    ],
    enum_name: ("taskstatus", "workstatus"),
};

pub(super) const RENAME_PREVIEW: SchemaProjection = SchemaProjection::RenameOwned(RENAME);

pub(super) const RENAME_PERSISTED_DOMAIN: ModuleAction = ModuleAction {
    key: "app.work.rename_persisted_domain",
    phase: Phase::BeforeExpand,
    checksum: "rename-work-domain-v3",
    compatible_checksums: &["rename-work-domain-v1", "rename-work-domain-v2"],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[],
    predicate: |delta| {
        RENAME.tables.iter().any(|(from, _)| delta.table_removed(from))
            || RENAME.columns.iter().any(|(table, from, _)| delta.column_removed(table, from))
            || delta.enum_changed(RENAME.enum_name.0)
    },
    apply: |connection, _| Box::pin(rename_persisted_domain(connection)),
    postcondition: |connection, _| Box::pin(RENAME.complete(connection)),
};

async fn rename_persisted_domain(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    sqlx::query("SET LOCAL lock_timeout = '5s'").execute(&mut *connection).await?;
    RENAME.apply(&mut *connection).await?;
    let row_security: String = sqlx::query_scalar("SELECT current_setting('row_security')")
        .fetch_one(&mut *connection).await?;
    sqlx::query("SET LOCAL row_security=off").execute(&mut *connection).await?;
    connection.execute(include_str!("rename_persisted_domain.sql")).await?;
    sqlx::query("SELECT set_config('row_security',$1,true)")
        .bind(row_security).execute(connection).await?;
    Ok(())
}
