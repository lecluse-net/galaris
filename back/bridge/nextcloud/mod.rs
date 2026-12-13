use crate::modules::Module;
mod directory;
pub(crate) mod history;
pub(crate) mod talk;
pub(crate) use directory::{query, download, unread_counts};
mod webdav;
pub(crate) use webdav::{Entry, WebDav};

pub(crate) const MODULE: Module = Module::new("bridge.nextcloud");
