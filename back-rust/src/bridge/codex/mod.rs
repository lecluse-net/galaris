use crate::modules::Module;

pub(crate) mod catalog;
mod oauth;

pub(crate) use oauth::{
    CodexCredentialBinding, CodexSession, current_credential_revision, is_pinned_endpoint,
    load_session, refresh_after_rejection,
};

pub(crate) const MODULE: Module = Module::new("bridge.codex");

#[cfg(test)]
pub(crate) static FIXTURE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
