//! Memory-owned persistence operations.

pub mod agent_change_jobs;
pub mod dbadmin;
pub mod catalogue_publication;
pub mod document_updates;
pub mod goal_change_jobs;
mod agent_source_projection;
mod goal_source_projection;
mod catalogue_descriptions;
mod document_structure;
mod document_structure_sources;
mod editorial_text;
mod editorial_migration;
mod text_source;
mod contact_reconciliation;
mod contact_casefold;
pub mod contact_display;
pub mod contact_email;
pub mod messenger_contact_projection;
pub mod topic_catalogue_projection;
pub mod topic_source_projection;
mod metadata_reconciliation;
mod source_projection_retention;
pub mod standalone_conversation_context;
mod semantic_reconciliation;
pub use semantic_reconciliation::enqueue_embedding_reconciliation;
mod url_migration;
mod file_attributes_migration;

/// Redact model-derived labels before projecting them into user messages.
/// A private-key block cannot be rendered safely as part of the original text.
pub fn redact_generated_text(value: &str) -> Option<String> {
    agent_source_projection::redact(value)
}
