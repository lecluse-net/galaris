//! Evidence interpretation belongs to Dream. Source owners supply live facts.

use crate::app::{llm, messenger};

/// Evaluate one source as a lateral relation. The containing query binds the
/// selected Agent as $1 and exposes its provenance envelope as `source.metadata`.
/// `decision` is 0 for denied, 1 for admitted, 2 for still needing provider I/O.
pub(crate) fn evidence_source_sql() -> String {
    include_str!("source_admission.sql")
        .replace("/* canonical conversation part */", messenger::conversation_evidence_part_sql())
        .replace("/* local analysis identity */ false", llm::document_evidence_identity_sql())
}
