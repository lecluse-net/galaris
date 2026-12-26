//! Project canonical Document rows for Memory without storing their content again.

/// Read Document candidates under the selected Agent's live Document rights.
///
/// The caller binds the Agent as $1 in a preceding `document_refs` CTE built
/// from `agent_browse_graph_references_sql`. A candidate with unverified derived
/// evidence must not enter the page without source admission.
/// The vector expression operates on title, keywords and search_text.
pub(crate) fn agent_browse_documents_sql(folded_vector: &'static str) -> String {
    include_str!("browse_references.sql").replace("/* folded vector */", folded_vector)
}

/// Project a selected Document using the rights and matching companion from
/// the same statement's authorized candidate (`s`).
pub(crate) const AGENT_BROWSE_ITEM_SQL: &str = include_str!("browse_item.sql");
