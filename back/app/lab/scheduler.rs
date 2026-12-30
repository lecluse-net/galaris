//! Each queue keeps its own cadence. A committed notice is only a hint:
//! PostgreSQL claims still decide who can execute or recover a job.
use crate::core::websocket::Wakeup;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Notify, time::Instant};
use tokio_util::sync::CancellationToken;

pub(crate) const EVALUATIONS: &str = "lab.wake";
pub(crate) const CAMPAIGNS: &str = "lab.campaign_wake";
pub(crate) const OPERATIONS: &str = "lab.operation_wake";

pub(crate) struct Schedule(Arc<Notify>);

impl Schedule {
    pub(crate) fn register(wakeups: &mut Vec<Wakeup>, name: &'static str) -> Self {
        let signal = Arc::new(Notify::new());
        wakeups.push(Wakeup::Notice(name, signal.clone()));
        Self(signal)
    }

    pub(super) async fn changed(&self) {
        self.0.notified().await;
    }

    pub(super) async fn run(self, shutdown: CancellationToken, tick: impl AsyncFn() -> bool) {
        let mut seconds = 1;
        loop {
            let started = Instant::now();
            let active = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                active = tick() => active,
            };
            if active {
                seconds = 1;
            }
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                _ = self.changed(), if !active => seconds = 1,
                _ = tokio::time::sleep_until(started + Duration::from_secs(seconds)) => {
                    if !active {
                        seconds = (seconds * 2).min(30);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/scheduler/mod.rs"]
mod tests;
