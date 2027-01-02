//! VS Code integration for embedded and SSH-hosted editors.
mod editor;
mod gateway;
mod deployment;
mod legacy;

pub(crate) use editor::EditorEndpoint;
pub(crate) use deployment::{archive, prepare};
pub(crate) use legacy::{managed as managed_legacy, remove as remove_legacy};

use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.vscode");
#[cfg(any(test, galaris_coverage))]
pub(crate) mod path;
#[cfg(not(any(test, galaris_coverage)))]
use galaris_bridge_vscode::path;
