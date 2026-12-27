use super::{Tool, action};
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
