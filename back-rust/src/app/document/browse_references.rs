//! Project canonical Document rows for Memory without storing their content again.

/// Read Document candidates under the selected Agent's live Document rights.
///
/// The caller binds the Agent as $1 in a preceding `document_refs` CTE built
/// from `agent_browse_graph_references_sql`. A candidate with unverified derived
/// evidence must not enter the page without source admission.
pub(crate) fn agent_browse_documents_sql() -> &'static str {
    include_str!("browse_references.sql")
}
