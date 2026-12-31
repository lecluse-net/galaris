//! Direct Talk calls share an OCS session until both media legs have stopped.
use super::Account;
use crate::core::http::AppState;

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
#[path = "tests/voice/mod.rs"]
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

pub(crate) async fn listen<C: Session>(
    state: AppState,
    scope: C::Scope,
    account: Arc<C::Account>,
    stop: CancellationToken,
) {
    let Some(login) = account.value("login") else {
        return;
    };
    LISTENERS
        .lock()
        .unwrap()
        .insert(account.connection_id(), (account.base().to_owned(), login));
    let _registration = Registration(account.connection_id());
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
            result=ocs::ringing(account.as_ref())=>match result{Ok(r)=>r,Err(())=>continue}
        };
        handled.retain(|id| rings.iter().any(|r| &r.external == id));
        for ring in rings {
            if handled.contains(&ring.external)
                || LISTENERS
                    .lock()
                    .unwrap()
                    .values()
                    .any(|(base, actor)| base == account.base() && actor == &ring.remote)
            {
                continue;
            }
            if stop.is_cancelled() {
                break;
            }
            let Some(mut call) = C::start(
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
                let failed = connect(&state, scope, account.as_ref(), &stop, &ring, &mut call, None).await;
                call.finish(failed).await;
            });
        }
    }
    while calls.join_next().await.is_some() {}
}

async fn connect<C: Session>(
    state: &AppState,
    scope: C::Scope,
    account: &C::Account,
    stop: &CancellationToken,
    ring: &ocs::Ring,
    call: &mut C,
    dial: Option<&C::Dial>,
) -> bool {
    let direction = if dial.is_some() {
        ocs::Direction::Outgoing
    } else {
        ocs::Direction::Incoming
    };
    let authorized = || C::authorized(state, scope, account, dial);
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
        let mut link = hpb::Link::<C::Peer>::open(
            account.base(),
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

pub(crate) fn valid_room(room: &str) -> bool {
    ocs::token(room)
}

pub(crate) async fn dial<C: Session>(
    state: &AppState,
    scope: C::Scope,
    account: &C::Account,
    stop: &CancellationToken,
    room: &str,
    local: &str,
    remote: &str,
    dial: &C::Dial,
    call: &mut C,
) -> bool {
    let ring = ocs::Ring {
        room: room.into(),
        external: String::new(),
        local: local.into(),
        remote: remote.into(),
    };
    connect(state, scope, account, stop, &ring, call, Some(dial)).await
}

pub(crate) const PROTOCOL: &str = super::talk::PROTOCOL;
pub(crate) const LABEL: &str = super::talk::LABEL;

// The application admits and owns the session. The adapter owns signaling and media.
pub(crate) trait Session: Send + Sized + 'static {
    type Account: Account + 'static;
    type Scope: Copy + Send + Sync + 'static;
    type Peer: MediaPeer;
    type Dial: Sync;
    fn start(
        state: &AppState, scope: Self::Scope, account: &Self::Account, room: &str,
        external: &str, local: &str, remote: &str,
    ) -> impl Future<Output = Option<Self>> + Send;
    fn authorized(
        state: &AppState, scope: Self::Scope, account: &Self::Account, dial: Option<&Self::Dial>,
    ) -> impl Future<Output = bool> + Send;
    fn revoked(&mut self) -> impl Future<Output = ()> + Send;
    fn run(&mut self, peer: &Self::Peer, audio: <Self::Peer as MediaPeer>::Audio) -> impl Future<Output = bool> + Send;
    fn finish(self, failed: bool) -> impl Future<Output = ()> + Send;
}

pub(crate) struct IceServer {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

/// Media belongs to the host. Signaling never selects or opens a Chat session.
pub(crate) trait MediaPeer: Clone + Send + Sync + 'static {
    type Audio: Send + 'static;
    fn publish(servers: Vec<IceServer>) -> impl Future<Output=Result<(Self,String,Self::Audio),()>> + Send;
    fn subscribe(sdp: &str, servers: Vec<IceServer>) -> impl Future<Output=Result<(Self,String,Self::Audio),()>> + Send;
    fn duplex(output: Self::Audio, input: Self::Audio) -> Self::Audio;
    fn apply_answer(&self, sdp: &str) -> impl Future<Output=Result<(),()>> + Send;
    fn candidate(&self, value: Option<&str>, mid: Option<String>, line: Option<u16>) -> impl Future<Output=()> + Send;
    fn connected(&self) -> impl Future<Output=bool> + Send;
    fn ended(&self) -> impl Future<Output=()> + Send;
    fn close(&self) -> impl Future<Output=()> + Send;
}
