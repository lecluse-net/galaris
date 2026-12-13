//! Direct Talk calls share an OCS session until both media legs have stopped.
use super::{Account, AppState, Call, Scope, current};
use crate::app::chat::incoming::transport;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;

mod hpb;
mod ocs;
#[cfg(test)]
mod tests;
mod wire;

// Do not let two opted-in accounts pick up each other's ringing calls.
static LISTENERS: LazyLock<Mutex<HashMap<i32, String>>> = LazyLock::new(Default::default);

struct Registration(i32);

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
    LISTENERS.lock().unwrap().insert(scope.connection_id, login);
    let _registration = Registration(scope.connection_id);
    let mut handled = HashSet::new();
    let mut ticks = interval(Duration::from_secs(5));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {biased;_=stop.cancelled()=>return,_=ticks.tick()=>{}}
        let rings = tokio::select! {
            biased;
            _=stop.cancelled()=>return,
            result=ocs::ringing(&account)=>match result{Ok(r)=>r,Err(())=>continue}
        };
        handled.retain(|id| rings.iter().any(|r| &r.external == id));
        for ring in rings {
            if handled.contains(&ring.external)
                || LISTENERS
                    .lock()
                    .unwrap()
                    .values()
                    .any(|actor| actor == &ring.remote)
            {
                continue;
            }
            if stop.is_cancelled() {
                return;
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
            let failed = connect(&state, scope, &account, &stop, &ring, &mut call, None).await;
            call.finish(failed).await;
            break;
        }
    }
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
    // Do not cancel a partially completed active-session POST. join handles
    // its own timeout and rollback, then we own the cleanup on every exit.
    let Ok(mut joined) = ocs::join(account, &ring.room, &ring.remote, direction).await else {
        return true;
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
        result=timeout(Duration::from_secs(45),setup)=>result.unwrap_or(Err(())).map(Some),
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
            link.close().await;
            failed
        }
    };
    ocs::leave(&joined).await;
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
