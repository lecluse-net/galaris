//! A candidate can answer HTTP while the previous container owns the queues.
//! Only the deployment controller writes the read-only, host-local selector.
use std::{
    sync::{Mutex, OnceLock},
    time::Duration,
};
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
}

impl Gate {
    fn enter(&self) -> Option<Permit<'_>> {
        self.reserve(false)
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
pub(crate) fn transport() -> Option<Permit<'static>> {
    GATE.get().map_or(Some(Permit(None)), |gate| gate.reserve(true))
}

#[must_use]
pub(crate) struct Permit<'a>(Option<&'a Gate>);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if let Some(gate) = self.0 {
            gate.admissions.lock().expect("rollout admissions").active -= 1;
        }
    }
}

/// Hold across reservation, execution and receipt, including detached children.
pub(crate) fn enter() -> Option<Permit<'static>> {
    GATE.get().map_or(Some(Permit(None)), Gate::enter)
}

pub(super) fn role() -> Option<&'static str> {
    GATE.get().map(Gate::role)
}

pub(crate) fn configure() -> Result<Option<String>, &'static str> {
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

pub(crate) async fn selected(id: &str) -> bool {
    tokio::fs::read_to_string(OWNER).await.is_ok_and(|s| s.trim() == "bootstrap" || s.trim() == id)
}

pub(crate) fn activate() {
    if let Some(gate) = GATE.get() {
        gate.activated.cancel();
    }
}

pub(crate) async fn worker(shutdown: CancellationToken, future: impl Future<Output = ()>) {
    if let Some(gate) = GATE.get() {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = gate.activated.cancelled() => {}
        }
    }
    future.await;
}

pub(crate) async fn monitor(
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
        gate.admissions.lock().expect("rollout admissions").draining = draining;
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
mod tests {
    use super::*;

    #[test]
    fn standby_and_drain_exclude_admissions_until_the_last_receipt() {
        let gate = Gate::default();
        assert!(gate.enter().is_none());
        gate.activated.cancel();
        let first = gate.enter().unwrap();
        let second = gate.enter().unwrap();
        gate.admissions.lock().unwrap().draining = true;
        drop(first);
        assert!(gate.enter().is_none());
        assert_eq!(gate.role(), "draining");
        drop(second);
        assert_eq!(gate.role(), "drained");
        gate.admissions.lock().unwrap().draining = false;
        assert!(gate.enter().is_some());
    }
}
