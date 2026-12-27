//! An authenticated, visible inbox renews a short lease. All tabs share it.
//! The lease contains no credentials, session tokens or message contents.
use super::{Account, AppState, cache};
use crate::{bridge::mail::imap, core::health::rollout};
use std::{collections::BTreeMap, sync::Mutex, time::{Duration, Instant}};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(75);
const RENEW: Duration = Duration::from_secs(25 * 60);
static WATCHES: Mutex<BTreeMap<i32, Watch>> = Mutex::new(BTreeMap::new());

struct Watch {
    fingerprint: [u8;32],
    expires: Instant,
    epoch: Option<Uuid>,
}

struct Lease(i32);
impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut entries) = WATCHES.lock() { entries.remove(&self.0); }
    }
}

pub(super) fn observe(state: &AppState, id: i32, account: &Account) -> Option<Uuid> {
    if !rollout::active() || state.shutdown.is_cancelled() { return None }
    let now = Instant::now();
    let mut entries = WATCHES.lock().ok()?;
    if let Some(entry) = entries.get_mut(&id) {
        if entry.fingerprint != account.fingerprint {
            entry.expires = now;
            return None;
        }
        entry.expires = now + LEASE;
        return entry.epoch;
    }
    entries.insert(
        id,
        Watch {
            fingerprint: account.fingerprint,
            expires: now + LEASE,
            epoch: None,
        },
    );
    let state = state.clone();
    let settings = account.settings.clone();
    let lease = Lease(id);
    tokio::spawn(async move {
        let _lease = lease;
        tokio::select! {
            _ = state.shutdown.cancelled() => (),
            _ = listen(&state, id, settings) => (),
        }
    });
    None
}

fn alive(id: i32, rotate: bool) -> bool {
    if !rollout::active() { return false }
    let Ok(mut entries) = WATCHES.lock() else { return false };
    let Some(entry) = entries.get_mut(&id) else { return false };
    if entry.expires <= Instant::now() { return false }
    if rotate { entry.epoch = Some(Uuid::new_v4()); }
    true
}

async fn listen(state: &AppState, id: i32, settings: imap::Settings) -> Option<()> {
    // A failed or unsupported IDLE connection must not disable later
    // attempts on the next authenticated browser heartbeat.
    let mut subscription = imap::idle::open(settings).await.ok()??;
    if !alive(id, true) { return None }
    let mut expiry = tokio::time::interval(Duration::from_secs(15));
    expiry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let renewal = tokio::time::sleep(RENEW);
    tokio::pin!(renewal);
    loop {
        tokio::select! {
            _ = &mut renewal => return None,
            _ = expiry.tick() => if !alive(id, false) { return None },
            event = subscription.events.recv() => {
                if event.is_none() { return None }
                // Rotate immediately, so even a missed WebSocket notification
                // causes the next browser heartbeat to fetch actual changes.
                if !alive(id, true) { return None }
                tokio::time::sleep(Duration::from_millis(750)).await;
                let _ = subscription.events.try_recv();
                let _permit = rollout::enter()?;
                if !alive(id, true) { return None }
                let mut db = state.pool.acquire().await.ok()?;
                if cache::notify(&mut db, id).await.is_err() { return None }
            }
        }
    }
}
