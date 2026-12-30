//! VS Code integration for embedded and SSH-hosted editors.
mod editor;
mod gateway;
pub(crate) use gateway::encode_path;
mod deployment;
mod legacy;

pub(crate) use editor::{EditorEndpoint, navigation};
pub(crate) use deployment::{archive, prepare};
pub(crate) use legacy::{managed as managed_legacy, remove as remove_legacy};

use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.vscode");
