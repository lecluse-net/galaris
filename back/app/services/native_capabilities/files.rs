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
            "Replace file content where write is available. Pass expected_etag from the last read. For document:// HTML or data:// JSON pass expected_revision instead. Work can only amend its own native documents.",
            false,
        );
        const APPEND: Tool = action(
            "file_append",
            "Append text where append is available using expected_etag. For document:// HTML blocks and data:// JSON use expected_revision. Work can only amend its own native documents.",
            false,
        );
        const EDIT: Tool = action(
            "file_edit",
            "Replace an inclusive one-based range of text lines using expected_etag from the last read. For document:// HTML blocks or data:// JSON lines use expected_revision. Work can only amend its own native documents.",
            false,
        );
        const RENAME: Tool = action(
            "file_rename",
            "Rename a file or folder using its expected_etag and a sibling name. For document:// or data:// use expected_lock_version. Work can only rename its own native documents.",
            false,
        );
        const COPY: Tool = action(
            "file_copy",
            "Copy a file at expected_etag to a folder on the same account. Supply destination, optional name and overwrite=false. For document:// and data:// omit expected_etag and use the empty destination collection. Work only copies its own native documents.",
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
