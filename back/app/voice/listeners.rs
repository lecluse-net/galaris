//! Incoming and outgoing audio calls. Recheck account authority independently of
//! protocol traffic so silence and blocked remote servers cannot hide revocation.
pub(crate) mod outgoing;
mod session;
pub(crate) mod matrix;
#[cfg(room_polling)]
use crate::bridge::room_polling::voice as room_voice;
pub(super) const PROTOCOLS: [&str; 1 + cfg!(room_polling) as usize] = ["matrix", #[cfg(room_polling)] room_voice::PROTOCOL];

use super::browser::profile;
use crate::{
    app::{
        connection::messenger_account::matches_protocol,
        messenger::{external_ingress::Scope, remote::Account},
    },
    core::http::AppState,
};
pub(crate) use session::Call;
use sqlx::{Postgres, Transaction};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::task::{AbortHandle, JoinSet};
use tokio_util::sync::CancellationToken;

const ELIGIBLE: &str = "
 SELECT c.id,c.service_id,a.id,s.messenger_config->>'service'
 FROM public.connections c JOIN public.services s ON s.id=c.service_id
 JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
 JOIN public.users manager ON manager.id=a.user_id AND manager.is_active
 JOIN public.connections local ON local.agent_id=a.id AND local.active
 JOIN public.services chat ON chat.id=local.service_id AND chat.code='chat'
 JOIN public.connection_params opt ON opt.connection_id=local.id
   AND opt.param_name='voice.auto_answer' AND opt.param_value='true'
 JOIN public.params enabled ON enabled.name='VOICE_ENABLED' AND enabled.value='true'
 JOIN public.params answer ON answer.name='VOICE_AUTO_ANSWER_ENABLED' AND answer.value='true'
 WHERE c.active AND s.messenger_config->>'service' IS NOT NULL AND a.voice IS NOT NULL
 AND ($1::integer IS NULL OR c.id=$1)";

type Binding = (i32, i32, i32, String);

async fn admitted(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    scope: Scope,
    account: &Account,
) -> bool {
    let bound = account.scope();
    if bound.connection_id != scope.connection_id
        || bound.agent_id != scope.agent_id
        || bound.service_id != scope.service_id
        || bound.protocol != scope.protocol
        || !account.current(tx).await
    {
        return false;
    }
    let query = format!("{ELIGIBLE} FOR SHARE OF local,chat,opt,enabled,answer,manager");
    matches!(sqlx::query_as::<_,Binding>(sqlx::AssertSqlSafe(query.as_str())).bind(scope.connection_id)
        .fetch_optional(&mut **tx).await,Ok(Some((_,service,agent,protocol)))
        if agent==scope.agent_id && service==scope.service_id && matches_protocol(&protocol,scope.protocol))
        && profile::available(tx, scope.agent_id, state.encryption.as_deref())
            .await
            .unwrap_or(false)
}

pub(crate) async fn current(state: &AppState, scope: Scope, account: &Account) -> bool {
    super::ownership::probe(async {
        let Ok(mut tx) = state.pool.begin().await else {
            return false;
        };
        admitted(&mut tx, state, scope, account).await && tx.commit().await.is_ok()
    }).await.unwrap_or(false)
}

async fn monitor(state: AppState, scope: Scope, stop: CancellationToken) {
    let Some(account) = Account::load(&state, scope).await.map(Arc::new) else {
        return;
    };
    if !current(&state, scope, &account).await || stop.is_cancelled() {
        return;
    }
    let token = stop.child_token();
    let listener = async {
        if scope.protocol == "matrix" {
            #[cfg(test)]
            crate::bind_domain_adapters();
            matrix::LISTEN.emit((state.clone(), scope, account.clone(), token.clone()))
                .await.expect("Matrix listener registered");
        } else {
            #[cfg(room_polling)]
            room_voice::listen::<Call>(state.clone(), scope, account.clone(), token.clone()).await;
        }
    };
    tokio::pin!(listener);
    let watch = async {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if !current(&state, scope, &account).await {
                return;
            }
        }
    };
    tokio::select! {
        _=stop.cancelled()=>{},
        _=watch=>{},
        _=&mut listener=>return,
    }
    token.cancel();
    listener.await;
}

struct Worker {
    stop: CancellationToken,
    task: AbortHandle,
}

pub(crate) async fn serve(state: AppState) {
    let mut calls = JoinSet::new();
    let mut dialing = HashMap::new();
    let mut monitors = JoinSet::new();
    let mut workers = HashMap::<i32, Worker>::new();
    let mut timer = crate::app::signals::LISTENERS.clock(Duration::from_secs(2));
    let mut dial = crate::app::signals::DIAL.clock(Duration::from_secs(2));
    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => break,
            _ = calls.join_next(), if !calls.is_empty() => {
                dial.retry();
                continue;
            }
            _ = monitors.join_next(), if !monitors.is_empty() => {
                // Retry a stopped or failed transport even without a settings write.
                timer.retry();
                continue;
            }
            _ = dial.tick() => {
                let poll = outgoing::poll(&state, &mut calls, &mut dialing);
                if let Err(error) = super::ownership::probe(poll).await.unwrap_or(Err(sqlx::Error::PoolTimedOut)) {
                    dial.retry();
                    tracing::warn!(%error, "Outbound voice queue unavailable");
                }
                continue;
            }
            _ = timer.tick() => {}
        }
        workers.retain(|_, worker| !worker.task.is_finished());
        let query = sqlx::query_as::<_, Binding>(ELIGIBLE)
            .bind(None::<i32>)
            .fetch_all(&state.pool);
        let rows = match super::ownership::probe(query).await {
            Ok(Ok(rows)) => rows,
            _ => {
                timer.retry();
                tracing::warn!("Voice listener configuration unavailable");
                continue;
            }
        };
        let mut active = HashSet::new();
        for (connection_id, service_id, agent_id, configured) in rows {
            let Some(protocol) = PROTOCOLS
                .into_iter()
                .find(|p| matches_protocol(&configured, p))
            else {
                continue;
            };
            active.insert(connection_id);
            workers.entry(connection_id).or_insert_with(|| {
                let stop = state.shutdown.child_token();
                let scope = Scope {
                    connection_id,
                    service_id,
                    agent_id,
                    protocol,
                };
                let task = monitors.spawn(monitor(state.clone(), scope, stop.clone()));
                Worker { stop, task }
            });
        }
        // Each live monitor independently verifies authority every two seconds.
        // Discovery only needs committed changes and a reconciliation scan.
        timer.scanned(false);
        for (id, worker) in &workers {
            if !active.contains(id) {
                worker.stop.cancel();
            }
        }
    }
    while calls.join_next().await.is_some() {}
    for worker in workers.into_values() {
        worker.stop.cancel();
    }
    while monitors.join_next().await.is_some() {}
}

#[cfg(test)]
#[path = "tests/listeners/mod.rs"]
mod tests;
