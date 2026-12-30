//! Direct Talk calls share an OCS session until both media legs have stopped.
use super::{Account, AppState, Call, Scope, current};
use crate::app::chat::incoming::transport;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

mod hpb;
mod ocs;
#[cfg(test)]
#[path = "../tests/listeners/talk/mod.rs"]
mod tests;
mod wire;

// Do not let two opted-in accounts pick up each other's ringing calls.
static LISTENERS: LazyLock<Mutex<HashMap<i32, (String, String)>>> = LazyLock::new(Default::default);

struct Registration(i32);

// Remote teardown must not hold the local call, microphone or listener open.
fn finalize(timeout: Duration, cleanup: impl Future<Output = ()> + Send + 'static) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if timeout.is_zero() {
            cleanup.await;
        } else if tokio::time::timeout(timeout, cleanup).await.is_err() {
            tracing::warn!("Talk remote cleanup timed out");
        }
    })
}

impl Drop for Registration {
    fn drop(&mut self) {
        LISTENERS.lock().unwrap().remove(&self.0);
    }
}

pub(super) async fn listen(
    state: AppState,
    scope: Scope,
    account: Arc<Account>,
    stop: CancellationToken,
) {
    let Some(login) = account.value("login") else {
        return;
    };
    LISTENERS
        .lock()
        .unwrap()
        .insert(scope.connection_id, (account.base.clone(), login));
    let _registration = Registration(scope.connection_id);
    let mut handled = HashSet::new();
    let mut calls = tokio::task::JoinSet::new();
    let mut ticks = interval(Duration::from_secs(5));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            _ = calls.join_next(), if !calls.is_empty() => continue,
            _ = ticks.tick() => {}
        }
        let rings = tokio::select! {
            biased;
            _=stop.cancelled()=>break,
            result=ocs::ringing(&account)=>match result{Ok(r)=>r,Err(())=>continue}
        };
        handled.retain(|id| rings.iter().any(|r| &r.external == id));
        for ring in rings {
            if handled.contains(&ring.external)
                || LISTENERS
                    .lock()
                    .unwrap()
                    .values()
                    .any(|(base, actor)| base == &account.base && actor == &ring.remote)
            {
                continue;
            }
            if stop.is_cancelled() {
                break;
            }
            let Some(mut call) = Call::start(
                &state,
                scope,
                &account,
                &ring.room,
                &ring.external,
                &ring.local,
                &ring.remote,
            )
            .await
            else {
                continue;
            };
            handled.insert(ring.external.clone());
            let (state, account, stop) = (state.clone(), account.clone(), stop.clone());
            calls.spawn(async move {
                let failed = connect(&state, scope, &account, &stop, &ring, &mut call, None).await;
                call.finish(failed).await;
            });
        }
    }
    while calls.join_next().await.is_some() {}
}

async fn connect(
    state: &AppState,
    scope: Scope,
    account: &Account,
    stop: &CancellationToken,
    ring: &ocs::Ring,
    call: &mut Call,
    dial: Option<&super::outgoing::Dial>,
) -> bool {
    let direction = if dial.is_some() {
        ocs::Direction::Outgoing
    } else {
        ocs::Direction::Incoming
    };
    let authorized = || async {
        match dial {
            Some(d) => d.current(state, account).await,
            None => current(state, scope, account).await,
        }
    };
    if !authorized().await || stop.is_cancelled() {
        return false;
    }
    let timeout = crate::core::params::remote_finalization_timeout(&state.pool).await;
    let joined = ocs::join(account, &ring.room, &ring.remote, direction, timeout, async {
        tokio::select! { _ = stop.cancelled() => {}, _ = call.revoked() => {} }
    })
    .await;
    let mut joined = match joined {
        Ok(Some(joined)) => joined,
        Ok(None) => return false,
        Err(()) => return true,
    };
    let settings = std::mem::take(&mut joined.settings);
    let setup = async {
        if joined.user != ring.local {
            return Err(());
        }
        if direction == ocs::Direction::Outgoing {
            if !authorized().await {
                return Err(());
            }
            ocs::enter(&mut joined).await?;
        }
        let mut link = hpb::Link::open(
            &account.base,
            &ring.room,
            &ring.remote,
            &joined.session,
            &joined.user,
            &settings,
        )
        .await?;
        if !authorized().await {
            return Err(());
        }
        let audio = if direction == ocs::Direction::Incoming {
            ocs::enter(&mut joined).await?;
            link.audio().await?
        } else {
            let mut media = Box::pin(link.audio());
            tokio::select! {
                result=&mut media=>result?,
                notified=ocs::notify_until_answer(&joined)=>{notified?;media.await?},
            }
        };
        Ok::<_, ()>((link, audio))
    };
    let established = tokio::select! {
        biased;
        _=stop.cancelled()=>Ok(None),
        _=call.revoked()=>Ok(None),
        result=setup=>result.map(Some),
    };
    let failed = match established {
        Err(()) => true,
        Ok(None) => false,
        Ok(Some((mut link, audio))) => {
            let publisher = link.publisher.clone();
            let check = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    if ocs::ping(&joined).await.is_err() {
                        return;
                    }
                }
            };
            let failed = tokio::select! {
                biased;
                _=stop.cancelled()=>false,
                _=check=>false,
                _=link.monitor()=>false,
                failed=call.run(&publisher,audio)=>failed,
            };
            link.close(timeout).await;
            failed
        }
    };
    ocs::leave(joined, timeout);
    failed
}

pub(super) fn valid_room(room: &str) -> bool {
    ocs::token(room)
}

pub(super) async fn dial(
    state: &AppState,
    scope: Scope,
    account: &Account,
    stop: &CancellationToken,
    room: &str,
    local: &str,
    remote: &str,
    dial: &super::outgoing::Dial,
    call: &mut Call,
) -> bool {
    let ring = ocs::Ring {
        room: room.into(),
        external: String::new(),
        local: local.into(),
        remote: remote.into(),
    };
    connect(state, scope, account, stop, &ring, call, Some(dial)).await
}
