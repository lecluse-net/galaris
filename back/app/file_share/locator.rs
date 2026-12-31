pub(crate) use crate::core::util::decode_path as decode;

pub(crate) const MUTABLE: &[&str] = &[
    "append", "copy", "create", "delete", "edit", "info", "list", "move", "rename",
    "read", "search", "write",
];
pub(crate) const NAMED_FILES: &[&str] = &["copy", "info", "list", "read"];

/// The adapter owns the operations supported by this entry. The browser
/// and agent can both intersect them with the operations for its kind.
pub(crate) struct Entry {
    pub capabilities: &'static [&'static str],
    pub path: String,
    pub directory: bool,
    pub size: u64,
    pub modified: Option<String>,
    pub mime: String,
    pub etag: Option<String>,
}
