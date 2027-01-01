pub const MODULE_NAME: &str = "bridge.samba";

mod client;
pub use client::Client;

pub struct Entry {
    pub path: String,
    pub directory: bool,
    pub size: u64,
    pub modified: Option<String>,
    pub mime: String,
    pub etag: Option<String>,
}
