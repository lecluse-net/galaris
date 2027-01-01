#[cfg(test)]
pub const CONTACT_CASE: &str = include_str!("tests/contact.json");

pub const SERVICE: &str = include_str!("service.yaml");
mod directory;
pub mod history;
pub mod talk;
pub mod voice;
pub use directory::{query, download, unread_counts};
mod webdav;
pub use webdav::{Entry, WebDav};

pub const MODULE_NAME: &str = "bridge.nextcloud";

/// Credentials remain in the manager. The bridge only borrows a bound account.
pub trait Account: Send + Sync {
    fn client(&self) -> &reqwest::Client;
    fn base(&self) -> &str;
    fn value(&self, name: &str) -> Option<String>;
    fn connection_id(&self) -> i32;
}
