//! Evidence interpretation belongs to Dream. Source owners supply live facts.

use crate::app::{file_share, inference, messenger, services};
use std::sync::LazyLock;

/// Evaluate one source as a lateral relation. The containing query binds the
/// selected Agent as $1 and exposes its provenance envelope as `source.metadata`.
/// `decision` is 0 for denied, 1 for admitted, 2 for still needing provider I/O.
pub(crate) fn evidence_source_sql() -> &'static str {
    static SOURCE: LazyLock<String> = LazyLock::new(|| {
        include_str!("source_admission.sql")
            .replace("/* canonical conversation part */", messenger::conversation_evidence_part_sql())
            .replace("/* retained document analysis */", inference::document_evidence_identity_sql())
            .replace("/* live Document delegation */ false", services::document_administration_sql())
            .replace("/* configured external provider */ false", file_share::configured_document_provider_sql())
            .replace("/* archived Messenger attachment */", messenger::agent_archived_attachment_sql())
            .replace("/* live Chat attachment */", messenger::agent_chat_attachment_sql())
    });
    &SOURCE
}
