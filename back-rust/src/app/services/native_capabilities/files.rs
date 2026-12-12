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
            "Replace an owned document:// HTML fragment or data:// JSON document. Supply expected_revision. In Work only the current Work's creations are eligible.",
            false,
        );
        const APPEND: Tool = action(
            "file_append",
            "Append complete HTML blocks to document:// or extend valid JSON at data:// using expected_revision. Work can only amend its own creations.",
            false,
        );
        const EDIT: Tool = action(
            "file_edit",
            "Replace an inclusive, one-based range of document:// HTML blocks or data:// JSON lines at expected_revision. Work can only edit its own creations.",
            false,
        );
        const RENAME: Tool = action(
            "file_rename",
            "Rename an owned document:// or data:// resource at expected_lock_version without changing its content revision. Work can only rename its own creations.",
            false,
        );
        const COPY: Tool = action(
            "file_copy",
            "Create an independent private copy of an owned document:// or data:// URI. Use the empty destination collection and overwrite=false. Work only copies its own creations.",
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
