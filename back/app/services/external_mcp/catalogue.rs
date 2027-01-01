//! Tool lists use the time spent resolving native tools to discover each
//! remote independently. A later list can pick up an unfinished discovery.
//! Only definitions survive the HTTP session; invocation always starts fresh.
use super::*;
use crate::core::http::AppState;
use sqlx::postgres::PgConnectOptions;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::task::AbortHandle;

type Stamp = [u8; 32];
type Output = Arc<OnceLock<Option<(Stamp, Vec<Value>)>>>;

struct Pending {
    service: i32,
    pool: Weak<PgConnectOptions>,
    agent: i32,
    connection: i32,
    stamp: Stamp,
    output: Output,
    task: AbortHandle,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

fn stamp(key: &Encryption, account: &Account) -> Stamp {
    let binding = json!([
        account.agent, account.manager, account.version, account.service, account.connection,
        account.code, account.identity, account.permissions, account.protected,
        account.grant.as_ref().map(|grant| grant.fingerprint())
    ]);
    key.authenticate(b"galaris:mcp:tool-list:v1:", binding.to_string().as_bytes())
}

async fn fetch(state: &AppState, mut account: Account) -> Option<(Stamp, Vec<Value>)> {
    let key = state.encryption.as_deref()?;
    if let Some(grant) = &account.grant && !grant.live() {
        grant.refresh(&state.pool, key).await?;
        let mut tx = state.pool.begin().await.ok()?;
        let current = accounts(&mut tx, account.agent, key, Kind::Tool).await.ok()?;
        tx.commit().await.ok()?;
        account = current.into_iter().find(|a| a.connection == account.connection
            && a.service == account.service && a.current())?;
    }
    let (_, tools) = http::Session::discover(&state.pool, &account, false, None).await?;
    Some((stamp(key, &account), tools))
}

pub(crate) struct Batch(Vec<(i32, Output)>);

pub(crate) fn start(state: &AppState, agent: i32, requests: &[Account]) -> Batch {
    let Some(key) = state.encryption.as_deref() else { return Batch(Vec::new()) };
    let pool = Arc::downgrade(&state.pool.connect_options());
    let stamps: BTreeMap<_, _> = requests.iter().filter_map(|a| Some((a.connection?, stamp(key, a)))).collect();
    let mut pending = PENDING.lock().unwrap();
    pending.retain(|p| {
        if p.pool.strong_count() == 0 { return false; }
        if !pool.ptr_eq(&p.pool) || p.agent != agent { return true; }
        let Some(current) = stamps.get(&p.connection) else { return false };
        match p.output.get() {
            Some(Some((completed, _))) => completed == current,
            Some(None) => false,
            None => !p.task.is_finished() && p.stamp == *current,
        }
    });
    let mut batch = Vec::new();
    for account in requests {
        let Some(connection) = account.connection else { continue };
        if let Some(p) = pending.iter().find(|p| p.connection == connection
            && p.agent == agent && pool.ptr_eq(&p.pool)) {
            batch.push((connection, p.output.clone()));
            continue;
        }
        let state = state.clone();
        let account = account.clone();
        let service = account.service;
        let output = Output::default();
        let result = output.clone();
        let task = tokio::spawn(async move {
            let outcome = tokio::select! {
                biased;
                _ = state.shutdown.cancelled() => None,
                _ = state.pool.close_event() => None,
                fetched = fetch(&state, account) => fetched,
            };
            let _ = result.set(outcome);
        });
        batch.push((connection, output.clone()));
        pending.push(Pending {
            service,
            pool: pool.clone(), agent, connection, stamp: stamps[&connection],
            output, task: task.abort_handle(),
        });
    }
    Batch(batch)
}

impl Batch {
    pub(crate) fn ready(self, key: &Encryption, current: &[Account]) -> (Vec<Value>, usize) {
        let mut ready = Vec::new();
        let mut consumed = Vec::new();
        for (connection, output) in &self.0 {
            let Some(result) = output.get() else { continue };
            consumed.push(output);
            if let Some((saved, tools)) = result
                && let Some(account) = current.iter().find(|a| a.connection == Some(*connection))
                && account.current() && stamp(key, account) == *saved
            {
                ready.push((account, tools.as_slice()));
            }
        }
        // Remove only the exact jobs observed here. A concurrent caller can
        // still read the same result or already have started a newer job.
        PENDING.lock().unwrap().retain(|p| !consumed.iter().any(|o| Arc::ptr_eq(o, &p.output)));
        let count = ready.len();
        (offers(ready.into_iter(), current), count)
    }
}

pub(crate) const TOOLS_CHANGED: &str = "service.tools_changed";
pub(crate) struct ToolsChanged {
    pub pool: sqlx::PgPool,
    pub service: i32,
}

pub(crate) static CHANGES: std::sync::LazyLock<crate::core::events::Events<ToolsChanged>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn tools_changed(pool: &sqlx::PgPool, service: i32) {
    CHANGES.emit(TOOLS_CHANGED, &ToolsChanged { pool: pool.clone(), service });
}

// Stop sharing stale discoveries with subsequent lists. Do not interrupt a
// discovery that received the notification while reading its own response.
pub(crate) fn invalidate_service(change: &ToolsChanged) {
    let pool = Arc::downgrade(&change.pool.connect_options());
    PENDING.lock().unwrap().retain(|p| {
        !pool.ptr_eq(&p.pool) || p.service != change.service || p.output.get().is_none()
    });
}

pub(crate) fn invalidate_connection(pool: &sqlx::PgPool, connection: i32) {
    let pool = Arc::downgrade(&pool.connect_options());
    PENDING.lock().unwrap().retain(|p| !pool.ptr_eq(&p.pool) || p.connection != connection);
}

#[cfg(test)]
#[path = "../tests/external_mcp/catalogue.rs"]
mod tests;
