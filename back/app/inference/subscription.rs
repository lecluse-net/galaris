//! An admitted OAuth session is single-use. The bridge retains the credentials
//! and the exact rejected bearer binding across a permitted refresh.
use super::{contracts::InferenceError, rig::RigDriver};
use crate::core::{crypto::Encryption, events::Reply};
use reqwest::Client;
use sqlx::{PgConnection, PgPool};
use std::sync::{Arc, OnceLock};

type SessionResult<'a> = Reply<'a, Result<CodexSession, InferenceError>>;
pub(crate) type CodexCredentialBinding =
    Arc<dyn for<'a> Fn(&'a PgPool, &'a Client, &'a Encryption) -> SessionResult<'a> + Send + Sync>;

pub(crate) struct CodexSession {
    pub revision: [u8; 32],
    pub rejected: Option<CodexCredentialBinding>,
    pub driver: Box<dyn FnOnce(&str, String) -> Result<RigDriver, InferenceError> + Send + Sync>,
}

pub(crate) struct Subscription {
    pub pinned: fn(&str) -> bool,
    pub load:
        for<'a> fn(&'a PgPool, &'a Client, &'a Encryption, i32, i32, bool) -> SessionResult<'a>,
    pub revision:
        for<'a> fn(&'a mut PgConnection, i32, i32) -> Reply<'a, Result<[u8; 32], InferenceError>>,
}

pub(crate) static SUBSCRIPTION: OnceLock<Subscription> = OnceLock::new();
fn adapter() -> &'static Subscription {
    #[cfg(test)]
    crate::bind_domain_adapters();
    SUBSCRIPTION
        .get()
        .expect("subscription transport bound at startup")
}

pub(super) fn is_pinned_endpoint(endpoint: &str) -> bool {
    (adapter().pinned)(endpoint)
}

pub(super) async fn load_session(
    pool: &PgPool,
    client: &Client,
    key: &Encryption,
    provider: i32,
    owner: i32,
    refresh: bool,
) -> Result<CodexSession, InferenceError> {
    (adapter().load)(pool, client, key, provider, owner, refresh).await
}

pub(super) async fn current_credential_revision(
    db: &mut PgConnection,
    provider: i32,
    owner: i32,
) -> Result<[u8; 32], InferenceError> {
    (adapter().revision)(db, provider, owner).await
}

#[cfg(test)]
pub(crate) use crate::app::llm::codex_accounts::FIXTURE_LOCK;
