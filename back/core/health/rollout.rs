//! A candidate can answer HTTP while the previous container owns the queues.
//! Only the deployment controller writes the read-only, host-local selector.
use std::{
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const OWNER: &str = "/run/galaris-rollout/owner";
const DRAIN: &str = "/run/galaris-rollout/drain";
static GATE: OnceLock<Gate> = OnceLock::new();

#[derive(Default)]
struct Admissions {
    draining: bool,
    active: usize,
}

#[derive(Default)]
struct Gate {
    activated: CancellationToken,
    admissions: Mutex<Admissions>,
    reopened: Notify,
}

impl Gate {
    fn enter(&self) -> Option<Permit<'_>> {
        self.reserve(false)
    }

    async fn admitted(&self) -> Permit<'_> {
        self.activated.cancelled().await;
        loop {
            // Register before examining the gate. A cancelled drain may
            // reopen it between the failed reservation and the first poll.
            let reopened = self.reopened.notified();
            if let Some(permit) = self.enter() {
                return permit;
            }
            reopened.await;
        }
    }

    fn set_draining(&self, draining: bool) {
        let mut state = self.admissions.lock().expect("rollout admissions");
        let reopen = state.draining && !draining;
        state.draining = draining;
        drop(state);
        if reopen {
            self.reopened.notify_waiters();
        }
    }

    fn reserve(&self, transport: bool) -> Option<Permit<'_>> {
        let mut state = self.admissions.lock().expect("rollout admissions");
        if state.draining || (!transport && !self.activated.is_cancelled()) {
            return None;
        }
        state.active += 1;
        Some(Permit(Some(self)))
    }

    fn role(&self) -> &'static str {
        let state = self.admissions.lock().expect("rollout admissions");
        match (self.activated.is_cancelled(), state.draining, state.active) {
            (false, _, _) => "standby",
            (true, false, _) => "active",
            (true, true, 0) => "drained",
            _ => "draining",
        }
    }
}

// A client connected to the new HTTP server can start a call before
// background ownership moves. Keep it alive until transport teardown.
pub fn transport() -> Option<Permit<'static>> {
    GATE.get().map_or(Some(Permit(None)), |gate| gate.reserve(true))
}

#[must_use]
pub struct Permit<'a>(Option<&'a Gate>);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if let Some(gate) = self.0 {
            gate.admissions.lock().expect("rollout admissions").active -= 1;
        }
    }
}

/// Hold across reservation, execution and receipt, including detached children.
pub fn enter() -> Option<Permit<'static>> {
    GATE.get().map_or(Some(Permit(None)), Gate::enter)
}

/// Wait outside any transaction or prior reservation. Race with shutdown
/// since a successful handover leaves this instance permanently drained.
pub async fn admitted() -> Permit<'static> {
    match GATE.get() {
        Some(gate) => gate.admitted().await,
        None => Permit(None),
    }
}

/// A standby server can serve HTTP before all earlier writers have drained.
/// Defer populating reference stores until this instance owns the queues.
pub fn active() -> bool {
    GATE.get().is_none_or(|gate| gate.activated.is_cancelled() && !gate.admissions.lock().expect("rollout admissions").draining)
}

pub(super) fn role() -> Option<&'static str> {
    GATE.get().map(Gate::role)
}

pub fn configure() -> Result<Option<String>, &'static str> {
    if std::env::var_os("GALARIS_ROLLOUT").is_none() {
        return Ok(None);
    }
    let id = std::env::var("HOSTNAME").map_err(|_| "Missing container identity")?;
    if id.len() != 12 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Invalid container identity");
    }
    GATE.set(Gate::default()).map_err(|_| "Duplicate rollout controller")?;
    Ok(Some(id))
}

pub async fn selected(id: &str) -> bool {
    tokio::fs::read_to_string(OWNER).await.is_ok_and(|s| s.trim() == "bootstrap" || s.trim() == id)
}

pub fn activate() {
    if let Some(gate) = GATE.get() {
        gate.activated.cancel();
    }
}

pub async fn worker(shutdown: CancellationToken, future: impl Future<Output = ()>) {
    if let Some(gate) = GATE.get() {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = gate.activated.cancelled() => {}
        }
    }
    future.await;
}

pub async fn monitor(
    id: String,
    shutdown: CancellationToken,
    io: socketioxide::SocketIo,
    reconcile: impl Future<Output = Result<(), sqlx::Error>>,
) {
    let gate = GATE.get().expect("managed rollout");
    let mut reconcile = Some(reconcile);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
        if !gate.activated.is_cancelled() {
            if selected(&id).await {
                if let Err(error) = reconcile.take().expect("single activation").await {
                    tracing::error!(%error, "Could not activate candidate workers");
                    shutdown.cancel();
                    return;
                }
                activate();
            }
            continue;
        }
        let draining = tokio::fs::read_to_string(DRAIN).await.is_ok_and(|s| s.trim() == id);
        gate.set_draining(draining);
        if draining {
            // The new route has already been tested. Rejoin rooms on the new
            // server while unrelated streaming HTTP connections finish here.
            for socket in io.sockets() {
                socket.close_connection();
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/unit/rollout/mod.rs"]
mod tests;
