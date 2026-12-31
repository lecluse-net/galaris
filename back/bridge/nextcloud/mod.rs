use crate::modules::Module;
#[cfg(test)]
pub(crate) const CONTACT_CASE: &str = include_str!("tests/contact.json");

pub(crate) const SERVICE: &str = include_str!("service.yaml");
mod directory;
pub(crate) mod history;
pub(crate) mod talk;
pub(crate) mod voice;
pub(crate) use directory::{query, download, unread_counts};
mod webdav;
pub(crate) use webdav::{Entry, WebDav};

pub(crate) const MODULE: Module = Module::new("bridge.nextcloud");

/// Credentials remain in the manager. The bridge only borrows a bound account.
pub(crate) trait Account: Send + Sync {
    fn client(&self) -> &reqwest::Client;
    fn base(&self) -> &str;
    fn value(&self, name: &str) -> Option<String>;
    fn connection_id(&self) -> i32;
}
