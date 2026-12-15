use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
    time::Duration,
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::{
    task::{AbortHandle, JoinHandle},
    time::{Instant, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

mod restart;
pub(crate) mod rollout;

const MONITOR_INTERVAL: Duration = Duration::from_secs(2);
const MAX_MONITOR_AGE: Duration = Duration::from_secs(30);
const DATABASE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

#[derive(Clone)]
pub(crate) struct Runtime {
    observed: Arc<Observed>,
    monitor: AbortHandle,
}

struct Observed {
    shutdown: CancellationToken,
    workers: RwLock<BTreeMap<&'static str, Worker>>,
    tick: RwLock<Tick>,
}

struct Worker {
    critical: bool,
    task: RootTask,
}

enum RootTask {
    Observed(AbortHandle),
    Supervised {
        runner: AbortHandle,
        state: Arc<RwLock<restart::State>>,
    },
}

impl Worker {
    fn check(&self) -> Check {
        match &self.task {
            RootTask::Observed(task) => Check::new(!task.is_finished(), self.critical),
            RootTask::Supervised { runner, state } => {
                let state = state.read().expect("runtime generation");
                Check {
                    restarts: state.restarts,
                    ..Check::new(!runner.is_finished() && state.running(), self.critical)
                }
            }
        }
    }
}

struct Tick {
    at: Instant,
    lag: Duration,
}

impl Runtime {
    /// Do not infer the health of unregistered roots or their durable work.
    pub(crate) fn start(shutdown: CancellationToken) -> (Self, JoinHandle<()>) {
        let observed = Arc::new(Observed {
            shutdown,
            workers: RwLock::default(),
            tick: RwLock::new(Tick {
                at: Instant::now(),
                lag: Duration::ZERO,
            }),
        });
        let monitor = tokio::spawn(observe(Arc::clone(&observed)));
        (
            Self {
                observed,
                monitor: monitor.abort_handle(),
            },
            monitor,
        )
    }

    pub(crate) fn watch(&self, name: &'static str, critical: bool, task: &JoinHandle<impl Send>) {
        self.register(name, critical, || {
            (RootTask::Observed(task.abort_handle()), ())
        })
    }

    /// Run one restartable root. The factory must return an async root that owns
    /// its child work and honors cancellation. A restart is not a domain retry.
    pub(crate) fn supervise<F, Fut>(
        &self,
        name: &'static str,
        critical: bool,
        factory: F,
    ) -> JoinHandle<()>
    where
        F: Fn(CancellationToken) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.supervise_with_policy(name, critical, restart::Policy::default(), move |stop| {
            rollout::worker(stop.clone(), factory(stop))
        })
    }

    fn supervise_with_policy<F, Fut>(
        &self,
        name: &'static str,
        critical: bool,
        policy: restart::Policy,
        factory: F,
    ) -> JoinHandle<()>
    where
        F: Fn(CancellationToken) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let state = Arc::new(RwLock::new(restart::State::default()));
        self.register(name, critical, || {
            let runner = tokio::spawn(restart::run(
                name,
                Arc::clone(&state),
                self.observed.shutdown.clone(),
                policy,
                factory,
            ));
            let task = RootTask::Supervised {
                runner: runner.abort_handle(),
                state,
            };
            (task, runner)
        })
    }

    fn register<T>(
        &self,
        name: &'static str,
        critical: bool,
        create: impl FnOnce() -> (RootTask, T),
    ) -> T {
        let mut workers = self.observed.workers.write().expect("runtime workers");
        if matches!(name, "runtime_supervisor" | "database") || workers.contains_key(name) {
            drop(workers);
            panic!("duplicate runtime check: {name}");
        }
        let (task, owner) = create();
        workers.insert(name, Worker { critical, task });
        owner
    }

    fn report(&self, database_healthy: bool) -> Readiness {
        let tick = self.observed.tick.read().expect("runtime clock");
        let monitor_age = tick.at.elapsed();
        let mut checks: BTreeMap<_, _> = self
            .observed
            .workers
            .read()
            .expect("runtime workers")
            .iter()
            .map(|(&name, worker)| (name.to_owned(), worker.check()))
            .collect();
        checks.insert(
            "runtime_supervisor".into(),
            Check::new(
                !self.observed.shutdown.is_cancelled()
                    && !self.monitor.is_finished()
                    && monitor_age <= MAX_MONITOR_AGE,
                true,
            ),
        );
        checks.insert("database".into(), Check::new(database_healthy, true));
        let status = if checks.values().any(|check| check.critical && !check.ok()) {
            Status::NotReady
        } else if checks.values().any(|check| !check.ok()) {
            Status::Degraded
        } else {
            Status::Ready
        };
        Readiness {
            rollout: rollout::role().map(str::to_owned),
            status,
            checks,
            loop_lag_seconds: tick.lag.as_secs_f64(),
            monitor_age_seconds: monitor_age.as_secs_f64(),
        }
    }
}

async fn observe(observed: Arc<Observed>) {
    let mut reported = BTreeSet::new();
    loop {
        let expected = Instant::now() + MONITOR_INTERVAL;
        tokio::select! {
            biased;
            _ = observed.shutdown.cancelled() => return,
            _ = sleep_until(expected) => {},
        }
        let at = Instant::now();
        *observed.tick.write().expect("runtime clock") = Tick {
            at,
            lag: at.saturating_duration_since(expected),
        };
        // A supervised root reports its own transitions. Report a stopped
        // observation-only root once without claiming it can be restarted.
        for (&name, worker) in observed.workers.read().expect("runtime workers").iter() {
            if matches!(&worker.task, RootTask::Observed(task) if task.is_finished())
                && reported.insert(name)
            {
                tracing::warn!(
                    component = name,
                    critical = worker.critical,
                    "Runtime root stopped"
                );
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Ready,
    Degraded,
    NotReady,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum CheckStatus {
    Ok,
    Error,
}

#[derive(Clone, Deserialize, Serialize)]
struct Check {
    status: CheckStatus,
    critical: bool,
    restarts: u64,
}

impl Check {
    fn new(ok: bool, critical: bool) -> Self {
        Self {
            status: if ok {
                CheckStatus::Ok
            } else {
                CheckStatus::Error
            },
            critical,
            restarts: 0,
        }
    }

    fn ok(&self) -> bool {
        matches!(self.status, CheckStatus::Ok)
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Readiness {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollout: Option<String>,
    status: Status,
    checks: BTreeMap<String, Check>,
    loop_lag_seconds: f64,
    monitor_age_seconds: f64,
}

impl Readiness {
    fn status_code(&self) -> StatusCode {
        if self.status == Status::NotReady {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::OK
        }
    }
}

pub(crate) fn routes(pool: PgPool, runtime: Runtime) -> Router {
    public_routes()
        // The same Vite and Nginx builds can front either server. Their
        // readiness rewrite must never probe Python on a standalone server.
        .route("/internal/health/coexist/ready", get(ready))
        .with_state((pool, runtime))
}

fn public_routes() -> Router<(PgPool, Runtime)> {
    Router::new()
        .route("/api/health", get(live))
        .route("/api/health/live", get(live))
        .route("/api/health/ready", get(ready))
}

async fn live() -> Json<Health> {
    Json(Health { status: "ok" })
}

async fn ready(State((pool, runtime)): State<(PgPool, Runtime)>) -> (StatusCode, Json<Readiness>) {
    let report = runtime.report(database_ready(&pool).await);
    (report.status_code(), Json(report))
}

async fn database_ready(pool: &PgPool) -> bool {
    match timeout(DATABASE_TIMEOUT, sqlx::query("SELECT 1").execute(pool)).await {
        Ok(Ok(_)) => true,
        Ok(Err(error)) => {
            // Driver messages may contain operator configuration. Keep the error class and SQLSTATE.
            match &error {
                sqlx::Error::Database(cause) => {
                    tracing::warn!(sqlstate = ?cause.code(), "PostgreSQL readiness query failed")
                }
                sqlx::Error::Io(cause) => {
                    tracing::warn!(kind = ?cause.kind(), "PostgreSQL connection failed")
                }
                sqlx::Error::PoolTimedOut => {
                    tracing::warn!("PostgreSQL pool acquisition timed out")
                }
                _ => tracing::warn!("PostgreSQL readiness failed"),
            }
            false
        }
        Err(_) => {
            tracing::warn!("PostgreSQL readiness deadline exceeded");
            false
        }
    }
}

#[cfg(test)]
mod tests;
