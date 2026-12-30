use super::*;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};

fn assert_report(runtime: &Runtime, db_up: bool, code: StatusCode, status: &str) -> Value {
    let report = runtime.report(db_up);
    assert_eq!(report.status_code(), code);
    let body = serde_json::to_value(report).unwrap();
    assert_eq!(body["status"], status);
    assert!(body["loop_lag_seconds"].as_f64().unwrap() >= 0.0);
    assert!(body["monitor_age_seconds"].as_f64().unwrap() >= 0.0);
    body
}

// Detached test tasks mirror the existing root handles owned by bootstrap.
#[tokio::test]
async fn readiness_reports_actual_worker_exit_without_owning_domain_recovery() {
    let shutdown = CancellationToken::new();
    let (runtime, monitor) = Runtime::start(shutdown.clone());
    let critical = tokio::spawn(std::future::pending::<()>());
    let optional = tokio::spawn(std::future::pending::<()>());
    runtime.watch("synthetic_critical", true, &critical);
    runtime.watch("synthetic_optional", false, &optional);

    // A delayed tick is diagnostic. A stopped supervisor is a real failure.
    runtime.observed.tick.write().unwrap().at = Instant::now() - Duration::from_secs(31);
    let healthy = assert_report(&runtime, true, StatusCode::OK, "ready");
    assert!(healthy["monitor_age_seconds"].as_f64().unwrap() >= 31.0);
    assert_eq!(
        healthy["checks"],
        json!({
            "database": {"status":"ok","critical":true,"restarts":0},
            "runtime_supervisor": {"status":"ok","critical":true,"restarts":0},
            "synthetic_critical": {"status":"ok","critical":true,"restarts":0},
            "synthetic_optional": {"status":"ok","critical":false,"restarts":0},
        })
    );

    optional.abort();
    assert!(optional.await.unwrap_err().is_cancelled());
    let degraded = assert_report(&runtime, true, StatusCode::OK, "degraded");
    assert_eq!(degraded["checks"]["synthetic_optional"]["status"], "error");
    assert_eq!(degraded["checks"]["synthetic_critical"]["status"], "ok");

    critical.abort();
    assert!(critical.await.unwrap_err().is_cancelled());
    let unready = assert_report(&runtime, true, StatusCode::SERVICE_UNAVAILABLE, "not_ready");
    assert_eq!(unready["checks"]["synthetic_critical"]["status"], "error");
    assert_eq!(unready["checks"]["database"]["status"], "ok");

    shutdown.cancel();
    monitor.await.unwrap();
    let stopped = assert_report(&runtime, true, StatusCode::SERVICE_UNAVAILABLE, "not_ready");
    assert_eq!(stopped["checks"]["runtime_supervisor"]["status"], "error");
}

fn deterministic_policy(initial: Duration) -> restart::Policy {
    restart::Policy {
        initial,
        maximum: initial.saturating_mul(2),
        jitter: std::convert::identity,
        ..restart::Policy::default()
    }
}

#[test]
fn restart_backoff_doubles_caps_and_resets_after_stability() {
    let policy = restart::Policy {
        jitter: std::convert::identity,
        ..restart::Policy::default()
    };
    assert_eq!(
        (1..=7)
            .map(|failures| policy.delay(failures).as_secs())
            .collect::<Vec<_>>(),
        [1, 2, 4, 8, 16, 30, 30]
    );
    assert_eq!(policy.delay(u32::MAX), Duration::from_secs(30));
    assert_eq!(policy.failures_after(3, None), 4);
    assert_eq!(policy.failures_after(3, Some(Duration::from_secs(59))), 4);
    assert_eq!(policy.failures_after(3, Some(Duration::from_secs(60))), 1);
    assert_eq!(policy.failures_after(u32::MAX, None), u32::MAX);

    let production = restart::Policy::default();
    assert!(
        (Duration::from_millis(800)..=Duration::from_millis(1200)).contains(&production.delay(1))
    );
    assert!((Duration::from_secs(24)..=Duration::from_secs(30)).contains(&production.delay(100)));
}

#[derive(Default)]
struct Generations {
    started: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
}

struct Active(Arc<Generations>);

impl Active {
    fn enter(generations: Arc<Generations>) -> Self {
        let active = generations.active.fetch_add(1, Ordering::SeqCst) + 1;
        generations.peak.fetch_max(active, Ordering::SeqCst);
        Self(generations)
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy)]
enum Exit {
    Return,
    Panic,
}

type Started = (usize, oneshot::Sender<Exit>);

fn controlled_root(
    generations: Arc<Generations>,
    started: mpsc::UnboundedSender<Started>,
) -> impl Fn(CancellationToken) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
    move |shutdown| {
        let generations = Arc::clone(&generations);
        let started = started.clone();
        Box::pin(async move {
            let _active = Active::enter(Arc::clone(&generations));
            let generation = generations.started.fetch_add(1, Ordering::SeqCst) + 1;
            let (exit, mut decision) = oneshot::channel();
            started.send((generation, exit)).unwrap();
            let outcome = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                outcome = &mut decision => outcome.unwrap(),
            };
            if matches!(outcome, Exit::Panic) {
                panic!("synthetic root panic");
            }
        })
    }
}

async fn next_start(
    started: &mut mpsc::UnboundedReceiver<Started>,
    expected: usize,
) -> oneshot::Sender<Exit> {
    let (generation, request_exit) = timeout(Duration::from_secs(5), started.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(generation, expected);
    request_exit
}

async fn wait_for_exit(generations: &Generations) {
    timeout(Duration::from_secs(5), async {
        while generations.active.load(Ordering::SeqCst) != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn supervised_root_is_replaced_once_after_return_and_panic() {
    let shutdown = CancellationToken::new();
    let (runtime, monitor) = Runtime::start(shutdown.clone());
    let generations = Arc::new(Generations::default());
    let (starts, mut started) = mpsc::unbounded_channel();
    let delay = Duration::from_millis(180);
    let worker = runtime.supervise_with_policy(
        "synthetic_root",
        false,
        deterministic_policy(delay),
        controlled_root(generations.clone(), starts),
    );

    let duplicate_started = Arc::new(AtomicUsize::new(0));
    let duplicate = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let duplicate_started = Arc::clone(&duplicate_started);
        runtime.supervise("synthetic_root", false, move |_| {
            duplicate_started.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<()>()
        })
    }));
    assert!(duplicate.is_err());

    let first = next_start(&mut started, 1).await;
    let ready = assert_report(&runtime, true, StatusCode::OK, "ready");
    assert_eq!(ready["checks"]["synthetic_root"]["restarts"], 0);
    let returned_at = Instant::now();
    first
        .send(Exit::Return)
        .unwrap_or_else(|_| panic!("first root already stopped"));
    wait_for_exit(&generations).await;
    let degraded = assert_report(&runtime, true, StatusCode::OK, "degraded");
    assert_eq!(degraded["checks"]["synthetic_root"]["restarts"], 0);

    let second = next_start(&mut started, 2).await;
    assert!(returned_at.elapsed() >= delay);
    let ready = assert_report(&runtime, true, StatusCode::OK, "ready");
    assert_eq!(ready["checks"]["synthetic_root"]["restarts"], 1);
    let panicked_at = Instant::now();
    second
        .send(Exit::Panic)
        .unwrap_or_else(|_| panic!("second root already stopped"));
    wait_for_exit(&generations).await;
    let degraded = assert_report(&runtime, true, StatusCode::OK, "degraded");
    assert_eq!(degraded["checks"]["synthetic_root"]["restarts"], 1);

    let _third = next_start(&mut started, 3).await;
    assert!(panicked_at.elapsed() >= delay.saturating_mul(2));
    let ready = assert_report(&runtime, true, StatusCode::OK, "ready");
    assert_eq!(ready["checks"]["synthetic_root"]["restarts"], 2);

    shutdown.cancel();
    worker.await.unwrap();
    monitor.await.unwrap();
    assert_eq!(generations.started.load(Ordering::SeqCst), 3);
    assert_eq!(generations.active.load(Ordering::SeqCst), 0);
    assert_eq!(generations.peak.load(Ordering::SeqCst), 1);
    assert_eq!(duplicate_started.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn shutdown_cancels_pending_restart_and_aborts_a_noncooperative_root() {
    let shutdown = CancellationToken::new();
    let (runtime, monitor) = Runtime::start(shutdown.clone());
    let generations = Arc::new(Generations::default());
    let (starts, mut started) = mpsc::unbounded_channel();
    let delay = Duration::from_millis(250);
    let policy = restart::Policy {
        stop_timeout: Duration::from_millis(20),
        ..deterministic_policy(delay)
    };
    let retrying = runtime.supervise_with_policy(
        "retrying",
        true,
        policy,
        controlled_root(generations.clone(), starts),
    );
    let stubborn = Arc::new(Generations::default());
    let (stubborn_ready, mut stubborn_started) = mpsc::unbounded_channel();
    let stubborn_root = runtime.supervise_with_policy("stubborn", false, policy, {
        let stubborn = Arc::clone(&stubborn);
        move |_| {
            let stubborn = Arc::clone(&stubborn);
            let stubborn_ready = stubborn_ready.clone();
            async move {
                let _active = Active::enter(stubborn.clone());
                stubborn.started.fetch_add(1, Ordering::SeqCst);
                stubborn_ready.send(()).unwrap();
                std::future::pending::<()>().await;
            }
        }
    });
    let first = next_start(&mut started, 1).await;
    timeout(Duration::from_secs(5), stubborn_started.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(first.send(Exit::Return).is_ok());
    wait_for_exit(&generations).await;
    let unready = assert_report(&runtime, true, StatusCode::SERVICE_UNAVAILABLE, "not_ready");
    assert_eq!(unready["checks"]["retrying"]["restarts"], 0);

    shutdown.cancel();
    timeout(Duration::from_secs(5), retrying)
        .await
        .unwrap()
        .unwrap();
    timeout(Duration::from_secs(5), stubborn_root)
        .await
        .unwrap()
        .unwrap();
    monitor.await.unwrap();
    let late_start = Arc::new(AtomicUsize::new(0));
    runtime
        .supervise("registered_after_shutdown", false, {
            let late_start = late_start.clone();
            move |_| {
                late_start.fetch_add(1, Ordering::SeqCst);
                std::future::ready(())
            }
        })
        .await
        .unwrap();
    sleep(delay.saturating_mul(2)).await;
    assert_eq!(generations.started.load(Ordering::SeqCst), 1);
    assert_eq!(stubborn.started.load(Ordering::SeqCst), 1);
    assert_eq!(stubborn.active.load(Ordering::SeqCst), 0);
    assert_eq!(late_start.load(Ordering::SeqCst), 0);
    let stopped = assert_report(&runtime, true, StatusCode::SERVICE_UNAVAILABLE, "not_ready");
    assert_eq!(stopped["checks"]["retrying"]["restarts"], 0);
    assert_eq!(stopped["checks"]["stubborn"]["restarts"], 0);
}

async fn request(address: std::net::SocketAddr, path: &str) -> (String, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    let response = String::from_utf8(response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    (
        headers.lines().next().unwrap().to_owned(),
        serde_json::from_str(body).unwrap(),
    )
}

#[tokio::test]
async fn readiness_returns_on_a_stalled_database_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pool = PgPoolOptions::new()
        .connect_lazy(&format!("postgres://test:test@{}/synthetic", listener.local_addr().unwrap()))
        .unwrap();
    assert!(!timeout(Duration::from_secs(3), check_database(&pool, 1)).await.unwrap());
}

#[tokio::test]
async fn health_http_liveness_does_not_depend_on_the_pool_but_readiness_does() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://test:test@127.0.0.1/runtime_health_synthetic")
        .unwrap();
    // A genuinely closed pool is deterministic and performs no network lookup.
    pool.close().await;

    let shutdown = CancellationToken::new();
    let (runtime, monitor) = Runtime::start(shutdown.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = {
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            axum::serve(listener, routes(pool, runtime))
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
                .unwrap();
        })
    };

    for path in ["/api/health", "/api/health/live"] {
        assert_eq!(
            request(address, path).await,
            ("HTTP/1.1 200 OK".into(), json!({"status":"ok"}))
        );
    }
    let (code, body) = request(address, "/api/health/ready").await;
    assert_eq!(code, "HTTP/1.1 503 Service Unavailable");
    assert_eq!(body["status"], "not_ready");
    assert_eq!(
        body["checks"]["database"],
        json!({"status":"error","critical":true,"restarts":0})
    );
    assert_eq!(body["checks"]["runtime_supervisor"]["status"], "ok");
    assert!(!body.to_string().contains("runtime_health_synthetic"));

    shutdown.cancel();
    server.await.unwrap();
    monitor.await.unwrap();
}
