//! Native Document reads and their File Sharing projections.
use crate::app::{file_share::tools as files, tools::{State, Tool}};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DocumentRead { List, Compare, Sharing, Chart, Query, Schemes, Search }
impl DocumentRead {
    pub(crate) const ALL: [Self; 7] = [
        Self::List, Self::Compare, Self::Sharing, Self::Chart, Self::Query, Self::Schemes, Self::Search,
    ];
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::List => &Tool {
                name: "document_revision_list",
                description: "List saved document versions newest first, with their exact revision numbers.",
                default: State::Enabled,
                conversation: true,
            },
            Self::Compare => &Tool {
                name: "document_revision_compare",
                description: "Compare two saved native text document revisions by content hash. This reports whether the content changed.",
                default: State::Enabled,
                conversation: true,
            },
            Self::Sharing => &Tool {
                name: "document_sharing",
                description: "Inspect the current grants, lock_version and paginated recipients of an agent-owned document. Requires ownership or delegated write access.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Schemes => &files::FILE_SCHEMES,
            Self::Search => &files::FILE_SEARCH,
            Self::Query => &files::DATASET_QUERY,
            Self::Chart => &Tool {
                name: "document_chart",
                description: "Prepare an editable bar, line or pie chart for a Text document or mind map node. Provide 1–20 labelled numeric values. Insert the returned HTML verbatim. This call does not save anything.",
                default: State::Enabled,
                conversation: true,
            },
        }
    }
}
pub(crate) const ANALYSIS_GET: Tool = Tool {
    name: "document_analysis_get",
    description: "Read a document analysis in your delegated Document scope after rechecking source access and version.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) const DOCUMENT_SHOW: Tool = Tool {
    name: "document_show",
    description: "Request display in the current Chat of an existing document accessible to both participants. Pass document://<UUID>, UUID or a local document URL. No sharing, editing or confirmation of viewing.",
    default: State::Enabled,
    conversation: true,
};
