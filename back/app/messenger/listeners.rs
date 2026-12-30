//! Central ownership of pull-based Messenger bridges. A single dedicated
//! PostgreSQL socket elects one supervisor across standalone server replicas.
//! Bridges still fence the exact account when persisting each remote cursor.
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use sqlx::{Connection, PgConnection, PgPool};
use tokio::{
    task::JoinHandle,
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;

use super::external_ingress::Scope;
use crate::{
    bridge::{matrix, telegram},
    core::{http::AppState, params::crypto::Encryption},
};

const INTERVAL: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(60);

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
         WHERE connection_id=$1 AND (NOT $2 OR available IS DISTINCT FROM $2 OR last_error IS NOT NULL)",
    )
    .bind(scope.connection_id)
    .bind(available)
    .execute(db)
    .await?;
    Ok(())
}

/// An archive may predate the first Telegram poll. Callers must still prove
/// the live credentials for every account, even those without a saved bot.
pub(crate) async fn telegram_bots(
    db: &mut PgConnection,
    connections: &[i32],
) -> Result<BTreeMap<i32, String>, sqlx::Error> {
    let rows = sqlx::query_as(
        "SELECT connection_id,protocol_cursors->>'telegram_bot'
         FROM public.messenger_listener_state
         WHERE connection_id=ANY($1) AND protocol_cursors->>'telegram_bot' IS NOT NULL",
    )
    .bind(connections)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Pin the first account that received an attachment. Repeated deliveries
/// by the same account keep their evidence without rewriting the cursor.
pub(crate) async fn pin_one_bot(
    db: &mut PgConnection,
    scope: Scope,
    identity: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "WITH pinned AS MATERIALIZED (
           SELECT protocol_cursors->>'one_bot_archive' AS identity
           FROM public.messenger_listener_state
           WHERE connection_id=$1 AND protocol_cursors ? 'one_bot_archive' FOR UPDATE
         ), saved AS (
           INSERT INTO public.messenger_listener_state AS s(connection_id,platform,protocol_cursors,available)
           SELECT $1,'one_bot',jsonb_build_object('one_bot_archive',$2::text),true
           WHERE NOT EXISTS(SELECT FROM pinned)
           ON CONFLICT(connection_id) DO UPDATE SET protocol_cursors=s.protocol_cursors||excluded.protocol_cursors
           WHERE NOT s.protocol_cursors ? 'one_bot_archive' OR s.protocol_cursors->>'one_bot_archive'=$2
           RETURNING connection_id
         )
         SELECT EXISTS(SELECT FROM pinned WHERE identity=$2) OR EXISTS(SELECT FROM saved)",
    )
    .bind(scope.connection_id)
    .bind(identity)
    .fetch_one(db)
    .await
}

async fn discover(db: &mut PgConnection) -> Result<Accounts, sqlx::Error> {
    // Hash encrypted values in PostgreSQL. Never retain credentials in the
    // supervisor or restart a receiver for cursor/last-success changes.
    let rows = sqlx::query_as::<_, (i32, i32, i32, String, Vec<u8>)>(
        "WITH config AS (
            SELECT jsonb_object_agg(name,value) AS settings FROM public.params
            WHERE name IN ('MESSENGER_ENABLED_CHANNELS','MESSENGER_MATRIX_SYNC_TIMEOUT_MS',
                'MESSENGER_CONTENT_MAX_MB','MESSENGER_TELEGRAM_POLL_TIMEOUT_S',
                'MESSENGER_TELEGRAM_UPDATE_MAX_AGE_SECONDS')
         ), enabled AS MATERIALIZED (
            SELECT kind,CASE kind
                WHEN 'matrix' THEN settings->'MESSENGER_MATRIX_SYNC_TIMEOUT_MS'
                ELSE jsonb_build_array(settings->'MESSENGER_CONTENT_MAX_MB',
                    settings->'MESSENGER_TELEGRAM_POLL_TIMEOUT_S',
                    settings->'MESSENGER_TELEGRAM_UPDATE_MAX_AGE_SECONDS')
                END AS policy
            FROM config CROSS JOIN (VALUES ('matrix'),('telegram')) bridge(kind)
            WHERE CASE WHEN pg_input_is_valid(settings->>'MESSENGER_ENABLED_CHANNELS','jsonb')
                THEN (settings->>'MESSENGER_ENABLED_CHANNELS')::jsonb @> jsonb_build_array(kind)
                ELSE false END
         )
         SELECT c.id,c.service_id,c.agent_id,enabled.kind,
            sha256(convert_to(jsonb_build_array(
                c.service_id,c.agent_id,s.messenger_config,s.global_params,s.connection_schema,
                enabled.policy,(SELECT jsonb_object_agg(p.param_name,p.param_value)
                  FROM public.connection_params p WHERE p.connection_id=c.id)
            )::text,'UTF8'))
         FROM enabled
         JOIN public.services s ON lower(trim(s.messenger_config->>'service'))
              IN (enabled.kind,'messenger.'||enabled.kind)
         JOIN public.connections c ON c.service_id=s.id AND c.active
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE jsonb_typeof(s.messenger_config->'service')='string'
         ORDER BY c.id",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(connection_id, service_id, agent_id, kind, fingerprint)| {
            let protocol = super::catalogue::protocol(&kind)?;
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

// A stalled election socket can no longer prove ownership. Return to serve
// so it retires the receivers before dropping the socket and re-electing.
async fn election_probe<T>(
    operation: impl Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, sqlx::Error> {
    let seconds = crate::core::settings::db_probe_seconds(
        std::env::var("DB_PROBE_TIMEOUT_SECONDS").ok().as_deref(), 10,
    );
    crate::core::settings::db_probe(seconds, operation)
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)?
}

async fn elect(state: &AppState) -> Result<PgConnection, sqlx::Error> {
    let mut db = election_probe(PgConnection::connect_with(&state.pool.connect_options())).await?;
    while !election_probe(claim(&mut db)).await? {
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
    let mut heartbeat = tokio::time::interval(INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = ticks.tick() => {}
            _ = heartbeat.tick(), if !running.is_empty() => {
                // Check the election socket and worker exits at the old
                // cadence without hashing every account on quiet ticks.
                if !running.values().any(|listener| match &listener.task {
                    Some(task) => task.is_finished(),
                    None => listener.retry <= Instant::now(),
                }) {
                    election_probe(db.ping()).await?;
                    continue;
                }
            }
        }
        let accounts = election_probe(discover(db)).await?;
        reconcile(running, accounts, |scope| {
            tokio::spawn(receive(state.clone(), scope))
        })
        .await;
        heartbeat.reset();
        ticks.scanned(false);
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
#[path = "tests/listeners/mod.rs"]
mod tests;
