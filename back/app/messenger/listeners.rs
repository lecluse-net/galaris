//! Central ownership of pull-based Messenger bridges. A single dedicated
//! PostgreSQL socket elects one supervisor across standalone server replicas.
//! Bridges still fence the exact account when persisting each remote cursor.
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use sqlx::{Connection, PgConnection, PgPool};
use tokio::{
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use super::external_ingress::Scope;
use crate::{
    app::connection::messenger_account::matches_protocol,
    bridge::{matrix, telegram},
    core::{http::AppState, params::crypto::Encryption},
};

const INTERVAL: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(60);
const DATABASE_TIMEOUT: Duration = Duration::from_secs(10);

struct Account {
    scope: Scope,
    fingerprint: Vec<u8>,
}

type Accounts = BTreeMap<i32, Account>;
type Running = BTreeMap<i32, Listener>;

/// A checked receiver can report an empty poll or an outage without changing
/// the committed cursor, the bot binding, or another protocol's offsets.
pub(crate) async fn record_poll_health(
    db: &mut PgConnection,
    scope: Scope,
    available: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.messenger_listener_state SET available=$2,
            last_error=CASE WHEN $2 THEN NULL ELSE 'Polling failed' END,
            reconnect_count=reconnect_count+CASE WHEN $2 THEN 0 ELSE 1 END,
            updated_at=clock_timestamp()
         WHERE connection_id=$1",
    )
    .bind(scope.connection_id)
    .bind(available)
    .execute(db)
    .await?;
    Ok(())
}

async fn discover(db: &mut PgConnection) -> Result<Accounts, sqlx::Error> {
    let channels = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS'",
    )
    .fetch_optional(&mut *db)
    .await?
    .flatten()
    .and_then(|raw| serde_json::from_str::<Vec<serde_json::Value>>(&raw).ok())
    .unwrap_or_default();
    let enabled = ["telegram", "matrix"]
        .into_iter()
        .filter(|kind| channels.iter().any(|entry| entry.as_str() == Some(*kind)))
        .collect::<Vec<_>>();
    if enabled.is_empty() {
        return Ok(Accounts::new());
    }
    // Hash encrypted values in PostgreSQL. Never retain credentials in the
    // supervisor or restart a receiver for cursor/last-success changes.
    let rows = sqlx::query_as::<_, (i32, i32, i32, String, Vec<u8>)>(
        "WITH config AS (
            SELECT jsonb_object_agg(name,value) AS settings FROM public.params
            WHERE starts_with(name,'MESSENGER_')
         )
         SELECT c.id,c.service_id,c.agent_id,s.messenger_config->>'service',
            sha256(convert_to(jsonb_build_array(
                c.service_id,c.agent_id,s.messenger_config,s.global_params,s.connection_schema,
                config.settings,(SELECT jsonb_object_agg(p.param_name,p.param_value)
                  FROM public.connection_params p WHERE p.connection_id=c.id)
            )::text,'UTF8'))
         FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=c.service_id
         CROSS JOIN config
         WHERE c.active AND jsonb_typeof(s.messenger_config->'service')='string'
            AND lower(trim(s.messenger_config->>'service')) IN
                ('telegram','messenger.telegram','matrix','messenger.matrix')
         ORDER BY c.id",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(connection_id, service_id, agent_id, kind, fingerprint)| {
            let protocol = enabled
                .iter()
                .copied()
                .find(|p| matches_protocol(&kind, p))?;
            Some((
                connection_id,
                Account {
                    scope: Scope {
                        connection_id,
                        service_id,
                        agent_id,
                        protocol,
                    },
                    fingerprint,
                },
            ))
        })
        .collect())
}

struct Listener {
    fingerprint: Vec<u8>,
    task: Option<JoinHandle<()>>,
    retry: Instant,
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn reconcile(
    running: &mut Running,
    accounts: Accounts,
    spawn: impl Fn(Scope) -> JoinHandle<()>,
) {
    // Cancel all stale network waits before launching any replacement.
    let mut retired = Vec::new();
    running.retain(|id, listener| {
        if accounts
            .get(id)
            .is_some_and(|a| a.fingerprint == listener.fingerprint)
        {
            return true;
        }
        if let Some(task) = listener.task.take() {
            task.abort();
            retired.push(task);
        }
        false
    });
    for task in retired {
        let _ = task.await;
    }
    for (id, account) in accounts {
        let listener = running.entry(id).or_insert_with(|| Listener {
            fingerprint: account.fingerprint,
            task: None,
            retry: Instant::now(),
        });
        if listener.task.as_ref().is_some_and(JoinHandle::is_finished) {
            if let Some(task) = listener.task.take() {
                let _ = task.await;
            }
            tracing::warn!(
                connection_id = id,
                protocol = account.scope.protocol,
                "Messenger listener stopped; retry scheduled"
            );
            listener.retry = Instant::now() + RETRY;
        }
        if listener.task.is_none() && listener.retry <= Instant::now() {
            listener.task = Some(spawn(account.scope));
        }
    }
}

async fn receive(state: AppState, scope: Scope) {
    match scope.protocol {
        "telegram" => {
            let _ = telegram::live::receive_connection(&state, scope).await;
        }
        "matrix" => {
            let _ = matrix::receive_connection(&state, scope).await;
        }
        _ => {}
    }
}

async fn claim(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT pg_try_advisory_lock(hashtextextended('messenger:listeners:'||current_database(),0))"
    ).fetch_one(db).await
}

async fn elect(state: &AppState) -> Result<PgConnection, sqlx::Error> {
    let mut db = timeout(
        DATABASE_TIMEOUT,
        PgConnection::connect_with(&state.pool.connect_options()),
    )
    .await
    .map_err(|_| sqlx::Error::PoolTimedOut)??;
    while !timeout(DATABASE_TIMEOUT, claim(&mut db))
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)??
    {
        sleep(INTERVAL).await;
    }
    Ok(db)
}

async fn supervise(
    state: &AppState,
    db: &mut PgConnection,
    running: &mut Running,
) -> Result<(), sqlx::Error> {
    let mut ticks = crate::app::signals::LISTENERS.clock(INTERVAL);
    loop {
        ticks.tick().await;
        let accounts = timeout(DATABASE_TIMEOUT, discover(db))
            .await
            .map_err(|_| sqlx::Error::PoolTimedOut)??;
        reconcile(running, accounts, |scope| {
            tokio::spawn(receive(state.clone(), scope))
        })
        .await;
        // Keep the original revocation and failure detection delay while
        // a receiver owns an account. Idle elections also recheck the socket.
        ticks.after(if running.is_empty() { Duration::from_secs(30) } else { INTERVAL });
    }
}

pub(crate) async fn serve(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    shutdown: CancellationToken,
) {
    if encryption.is_none() {
        shutdown.cancelled().await;
        return;
    }
    let state = AppState {
        pool,
        encryption,
        secure_cookies: true,
        shutdown,
    };
    loop {
        let election = tokio::select! {
            biased;
            _=state.shutdown.cancelled()=>return,
            result=elect(&state)=>result,
        };
        if let Ok(mut db) = election {
            let mut running = Running::new();
            tokio::select! {
                biased;
                _=state.shutdown.cancelled()=>{},
                _=supervise(&state,&mut db,&mut running)=>{},
            }
            // End polling while still holding the election lock.
            reconcile(&mut running, Accounts::new(), |_| unreachable!()).await;
        }
        if state.shutdown.is_cancelled() {
            return;
        }
        tracing::warn!("Messenger discovery interrupted; reacquiring ownership");
        tokio::select! {
            _=state.shutdown.cancelled()=>return,
            _=sleep(INTERVAL)=>{}
        }
    }
}

#[cfg(test)]
mod tests;
