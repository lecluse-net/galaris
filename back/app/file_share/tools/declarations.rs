use crate::app::tools::{State, Tool, action, read};

pub(crate) const FILE_CREATE: Tool = Tool {
    name: "file_create",
    description: "Create a new file using an available create_path from file_schemes. Use a folder's create_path for a new file without overwriting existing files, file:// for immutable UTF-8 text or binary content with encoding=base64, document:// for editable HTML fragments or data:// for complete JSON. Supply name separately. Read the returned URI with file_read.",
    default: State::Ask,
    conversation: false,
};
pub(crate) const FILE_READ: Tool = read(
    "file_read",
    "Read an authorized resource by its exact URI. For visual analysis, pass the exact image URI (including avatar_uri) to image_read when available. Use file_read on an image only when its raw base64 bytes are needed. Packaged documentation also requires documentation_catalog.",
);
pub(crate) const FILE_INFO: Tool = read(
    "file_info",
    "Inspect metadata for an authorized resource or collection. Packaged documentation also requires documentation_catalog.",
);
pub(crate) const FILE_LIST: Tool = read(
    "file_list",
    "Browse galaris:// and its authorized collections. Follow next_cursor to continue in the same collection.",
);

pub(crate) const FILE_SEARCH: Tool = read(
    "file_search",
    "Search mounted folders by name or by UTF-8 text with read access. Search file:// or document://folders/ by name. Search a returned document folder by name or text, including subfolders unless recursive=false. Search galaris:// collections, document:// or data:// by name or text. Use memory:// for private recall only when listed by file_schemes. Search UTF-8 text files by exact file://<uuid> or document://<uuid>/attachments/<uuid> URI. Check retrieval_mode for lexical fallback. Data passages include JSON pointers. Follow next_cursor with the same query.",
);
pub(crate) const FILE_SCHEMES: Tool = read(
    "file_schemes",
    "Start here when the user gives a filename or describes a resource. Use list_uri for browsing, search_uri for search, and create_path for new files. Check each target before editing.",
);
pub(crate) const DATASET_QUERY: Tool = read(
    "dataset_query",
    "Query an accessible data:// UUID using RFC 6901 paths, filters, ordering and projection. Aggregates cover all matching rows. Use expected_revision to reject changes. Numeric totals are decimal strings.",
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FileChange {
    Copy,
    Write,
    Append,
    Edit,
    Rename,
}
impl FileChange {
    pub(crate) fn tool(self) -> &'static Tool {
        const WRITE: Tool = action(
            "file_write",
            "Replace file content where write is available. For in-place replacements pass expected_etag from file_read or file_info. For document:// HTML or data:// JSON pass expected_revision instead. For mind maps, replace one branch with selector set to its ID or '<id>/body_html'.",
            false,
        );
        const APPEND: Tool = action(
            "file_append",
            "Append text where append is available with optional expected_etag. For document:// HTML blocks and data:// JSON use expected_revision.",
            false,
        );
        const EDIT: Tool = action(
            "file_edit",
            "Replace an inclusive one-based range of text lines. For in-place edits pass expected_etag from file_read or file_info. For document:// HTML blocks or data:// JSON lines use expected_revision. For mind maps, pass selector='/nodes' and an array of add, edit, move or remove commands encoded as JSON.",
            false,
        );
        const RENAME: Tool = action(
            "file_rename",
            "Rename a file or folder using a sibling name and optional expected_etag. For document:// or data:// use expected_lock_version.",
            false,
        );
        const COPY: Tool = action(
            "file_copy",
            "Copy a file to an authorized folder or file URI. Supply destination and optionally name, expected_etag and overwrite. Overwrite defaults to false. For document:// and data:// omit expected_etag and use a destination collection, including file:// for a private copy.",
            false,
        );
        match self {
            Self::Copy => &COPY,
            Self::Write => &WRITE,
            Self::Append => &APPEND,
            Self::Edit => &EDIT,
            Self::Rename => &RENAME,
        }
    }
}
