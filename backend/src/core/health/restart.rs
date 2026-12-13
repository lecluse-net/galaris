use std::{
    sync::{Arc, OnceLock, RwLock},
    time::Duration,
};

use tokio::{
    task::{AbortHandle, JoinSet},
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
pub(super) struct Policy {
    pub(super) initial: Duration,
    pub(super) maximum: Duration,
    pub(super) stable_after: Duration,
    pub(super) stop_timeout: Duration,
    pub(super) jitter: fn(Duration) -> Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            initial: Duration::from_secs(1),
            maximum: Duration::from_secs(30),
            stable_after: Duration::from_secs(60),
            stop_timeout: Duration::from_secs(5),
            jitter: jitter_delay,
        }
    }
}

impl Policy {
    pub(super) fn delay(self, failures: u32) -> Duration {
        let exponent = failures.saturating_sub(1).min(20);
        let base = self.initial.saturating_mul(1 << exponent).min(self.maximum);
        (self.jitter)(base).min(self.maximum)
    }

    pub(super) fn failures_after(self, previous: u32, uptime: Option<Duration>) -> u32 {
        if uptime.is_some_and(|time| time >= self.stable_after) {
            1
        } else {
            previous.saturating_add(1)
        }
    }
}

fn jitter_delay(delay: Duration) -> Duration {
    let mut random = [0; 4];
    if getrandom::fill(&mut random).is_err() {
        return delay;
    }
    let fraction = f64::from(u32::from_ne_bytes(random)) / f64::from(u32::MAX);
    delay.mul_f64(0.8 + 0.4 * fraction)
}

#[derive(Default)]
pub(super) struct State {
    active: Option<Generation>,
    pub(super) restarts: u64,
}

struct Generation {
    task: AbortHandle,
    lifetime: Arc<Lifetime>,
}

#[derive(Default)]
struct Lifetime {
    started: OnceLock<Instant>,
    finished: OnceLock<Instant>,
}

impl Lifetime {
    fn uptime(&self) -> Option<Duration> {
        Some(
            self.finished
                .get()?
                .saturating_duration_since(*self.started.get()?),
        )
    }
}

struct Finish(Arc<Lifetime>);

impl Drop for Finish {
    fn drop(&mut self) {
        let _ = self.0.finished.set(Instant::now());
    }
}

impl State {
    pub(super) fn running(&self) -> bool {
        self.active.as_ref().is_some_and(|generation| {
            generation.lifetime.started.get().is_some() && !generation.task.is_finished()
        })
    }
}

pub(super) async fn run<F, Fut>(
    name: &'static str,
    state: Arc<RwLock<State>>,
    shutdown: CancellationToken,
    policy: Policy,
    factory: F,
) where
    F: Fn(CancellationToken) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let factory = Arc::new(factory);
    // Drop cancels this set if the owner aborts the runner. Never detach a
    // worker while handling its panic or cancellation.
    let mut tasks = JoinSet::new();
    let mut failures: u32 = 0;
    let mut restarting = false;
    while !shutdown.is_cancelled() {
        let lifetime = Arc::new(Lifetime::default());
        let task = tasks.spawn({
            let lifetime = Arc::clone(&lifetime);
            let state = Arc::clone(&state);
            let shutdown = shutdown.child_token();
            let factory = Arc::clone(&factory);
            async move {
                if shutdown.is_cancelled() {
                    return;
                }
                let _guard = shutdown.clone().drop_guard();
                let _finished = Finish(Arc::clone(&lifetime));
                if restarting {
                    let mut state = state.write().expect("runtime generation");
                    state.restarts = state.restarts.saturating_add(1);
                }
                // Invoke the factory inside the child too, so a panic before
                // producing its future remains a failure of this generation.
                let root = factory(shutdown);
                let _ = lifetime.started.set(Instant::now());
                root.await;
            }
        });
        state.write().expect("runtime generation").active = Some(Generation {
            task,
            lifetime: Arc::clone(&lifetime),
        });

        let outcome = tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                state.write().expect("runtime generation").active = None;
                if timeout(policy.stop_timeout, tasks.join_next()).await.is_err() {
                    tracing::warn!(component = name, "Runtime root did not stop before its deadline");
                    tasks.shutdown().await;
                }
                return;
            }
            outcome = tasks.join_next() => outcome.expect("one runtime generation"),
        };
        state.write().expect("runtime generation").active = None;
        if shutdown.is_cancelled() {
            return;
        }
        failures = policy.failures_after(failures, lifetime.uptime());
        let delay = policy.delay(failures);
        let reason = match outcome {
            Ok(()) => "returned",
            Err(error) if error.is_panic() => "panicked",
            Err(_) => "cancelled",
        };
        tracing::warn!(
            component = name,
            reason,
            retry_seconds = delay.as_secs_f64(),
            "Runtime root stopped; restart scheduled"
        );
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = sleep(delay) => {},
        }
        restarting = true;
    }
}
