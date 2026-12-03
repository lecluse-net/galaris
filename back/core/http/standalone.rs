use std::collections::BTreeMap;
use std::ffi::OsString;
use std::future::{Future, IntoFuture};
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::Json;
use galaris_database::{PgPool, PoolLifecycle, Settings, query_scalar};
use galaris_socket::{ChatCallEvents, ChatEventProjections, DocumentEventProjection, GoalEventProjection, MountedAvatarStream, TaskEventProjections};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

use crate::readiness::{Check, HttpError, Readiness, router};

const HEALTHCHECK_ADDRESS: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 8000);
const DATABASE_PROBE_DEADLINE: Duration = Duration::from_secs(2);
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(5);

fn listener_options(arguments: &[OsString]) -> Result<(SocketAddr, bool), &'static str> {
    const USAGE: &str = "usage: galaris-runtime serve-native-http [--socket-avatar] [--container-network | loopback-address:port]";
    let mut socket_avatar = false;
    let mut container_network = false;
    let mut address = None;
    for argument in arguments {
        if argument == "--socket-avatar" && !socket_avatar && address.is_none() {
            socket_avatar = true;
        } else if argument == "--container-network" && !container_network && address.is_none() {
            container_network = true;
        } else if argument.to_str().is_some_and(|argument| argument.starts_with("--"))
            || container_network || address.is_some()
        {
            return Err(USAGE);
        } else {
            address = Some(argument.to_str()
                .and_then(|value| value.parse::<SocketAddr>().ok())
                .filter(|address| address.ip().is_loopback())
                .ok_or("native HTTP qualification requires a loopback socket address")?);
        }
    }
    let address = match (container_network, address) {
        (true, _) => SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), HEALTHCHECK_ADDRESS.port()),
        (false, address) => address.unwrap_or(HEALTHCHECK_ADDRESS),
    };
    Ok((address, socket_avatar))
}

/// Replace the Python healthcheck process without changing the existing local HTTP check.
pub fn healthcheck() -> i32 {
    let result = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .and_then(|client| {
            client
                .get(format!("http://{HEALTHCHECK_ADDRESS}/api/health/ready"))
                .send()
        });
    match result {
        Ok(response) if response.status() == StatusCode::OK => 0,
        Ok(response) => {
            eprintln!("Healthcheck failed: {}", response.status());
            1
        }
        Err(error) => {
            eprintln!("Healthcheck exception: {error}");
            1
        }
    }
}

/// Run only the ported HTTP surface. Do not select this entry point for the hybrid application.
pub fn serve_standalone(arguments: Vec<OsString>) -> i32 {
    serve_standalone_with(arguments, |_| Ok(axum::Router::new()))
}

pub fn serve_standalone_with(
    arguments: Vec<OsString>,
    mount: fn(galaris_database::PgPool) -> Result<axum::Router, String>,
) -> i32 {
    serve_standalone_with_pools(arguments, |reader, _| mount(reader), |_| async { Ok(()) })
}

/// Mount application routes on separately bounded read and write pools after preparation.
pub fn serve_standalone_with_pools<F: Future<Output = Result<(), String>>>(
    arguments: Vec<OsString>,
    mount: impl FnOnce(galaris_database::PgPool, galaris_database::PgPool) -> Result<axum::Router, String>,
    prepare: impl FnOnce(Settings) -> F,
) -> i32 {
    serve_standalone_with_worker(arguments, |reader, writer, _| {
        mount(reader, writer).map(ApplicationRoutes::new)
    }, prepare, |_| async { Ok(None) }, None, None, None, None, None)
}

type Shutdown = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()>>>>;

/// Application routes and the resources that must drain while their pools are open.
pub struct ApplicationRoutes {
    router: axum::Router,
    shutdown: Option<Shutdown>,
}

impl ApplicationRoutes {
    pub fn new(router: axum::Router) -> Self {
        Self { router, shutdown: None }
    }

    pub fn with_shutdown<F: Future<Output = ()> + 'static>(mut self, shutdown: impl FnOnce() -> F + 'static) -> Self {
        self.shutdown = Some(Box::new(move || Box::pin(shutdown())));
        self
    }
}

/// Application work that must be stopped before the server drops its runtime.
pub struct ApplicationWorker {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Result<(), String>>,
    drain: Duration,
}

impl ApplicationWorker {
    pub fn spawn<F: Future<Output = Result<(), String>> + Send + 'static>(
        drain: Duration,
        work: impl FnOnce(oneshot::Receiver<()>) -> F,
    ) -> Self {
        let (stop, signal) = oneshot::channel();
        Self {
            stop: Some(stop),
            task: tokio::spawn(work(signal)),
            drain,
        }
    }

    fn signal_stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

/// Start an application worker before serving and supervise it until shutdown.
pub fn serve_standalone_with_worker<
    P: Future<Output = Result<(), String>>,
    W: Future<Output = Result<Option<ApplicationWorker>, String>>,
>(
    arguments: Vec<OsString>,
    mount: impl FnOnce(PgPool, PgPool, &Settings) -> Result<ApplicationRoutes, String>,
    prepare: impl FnOnce(Settings) -> P,
    start_worker: impl FnOnce(PgPool) -> W,
    document_events: Option<DocumentEventProjection>,
    task_events: Option<TaskEventProjections>,
    goal_events: Option<GoalEventProjection>,
    chat_events: Option<ChatEventProjections>,
    call_events: Option<ChatCallEvents>,
) -> i32 {
    let result = (|| {
        let (address, socket_avatar) = listener_options(&arguments)?;
        let database = Settings::from_environment()?;
        // Validate the HTTP database policy before bootstrapping any data.
        let lifecycle = PoolLifecycle::from_environment()?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?
            .block_on(async {
                prepare(database.clone()).await?;
                serve(address, database, lifecycle, socket_avatar, mount, start_worker, document_events, task_events, goal_events, chat_events, call_events).await
            })
    })();
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("Native HTTP server failed: {error}");
            1
        }
    }
}

async fn serve<W: Future<Output = Result<Option<ApplicationWorker>, String>>>(
    address: SocketAddr,
    settings: Settings,
    lifecycle: PoolLifecycle,
    socket_avatar: bool,
    mount: impl FnOnce(PgPool, PgPool, &Settings) -> Result<ApplicationRoutes, String>,
    start_worker: impl FnOnce(PgPool) -> W,
    document_events: Option<DocumentEventProjection>,
    task_events: Option<TaskEventProjections>,
    goal_events: Option<GoalEventProjection>,
    chat_events: Option<ChatEventProjections>,
    call_events: Option<ChatCallEvents>,
) -> Result<(), String> {
    let mut terminate = signal(SignalKind::terminate()).map_err(|error| error.to_string())?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(|error| error.to_string())?;
    // Keep readiness isolated from concurrent business requests.
    let database = settings.read_only_pool("galaris-http-readiness", 1, DATABASE_PROBE_DEADLINE)?;
    let (api_database, write_database) = settings.traffic_pools(4, 4, &lifecycle)?;
    let encryption = crate::protected_routes::deployment_encryption();
    let (avatar_routes, mut avatar_stream) = if socket_avatar {
        let (routes, stream) = crate::avatar_stream::router(&settings, document_events, task_events, goal_events, chat_events, call_events).await?;
        (Some(routes), Some(stream))
    } else {
        (None, None)
    };
    let avatar_status = avatar_stream
        .as_ref()
        .map(MountedAvatarStream::listener_status);
    let memory_status = avatar_stream
        .as_ref()
        .map(MountedAvatarStream::memory_listener_status);
    let document_status = avatar_stream
        .as_ref()
        .and_then(MountedAvatarStream::document_listener_status);
    let task_status = avatar_stream.as_ref().and_then(MountedAvatarStream::task_listener_status);
    let task_archival_status = avatar_stream.as_ref().and_then(MountedAvatarStream::task_archival_listener_status);
    let goal_status = avatar_stream.as_ref().and_then(MountedAvatarStream::goal_listener_status);
    let chat_status = avatar_stream.as_ref().and_then(MountedAvatarStream::chat_listener_status);
    let chat_choice_status = avatar_stream.as_ref().and_then(MountedAvatarStream::chat_choice_listener_status);

    let (ticks, heartbeat) = watch::channel((Instant::now(), Duration::ZERO));
    let monitor = tokio::spawn(async move {
        let mut clock = interval(Duration::from_secs(2));
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let expected = clock.tick().await;
            let now = Instant::now();
            if ticks
                .send((now, now.saturating_duration_since(expected)))
                .is_err()
            {
                break;
            }
        }
    });

    let routes = router({
        let database = database.clone();
        move || {
            let database = database.clone();
            let heartbeat = heartbeat.clone();
            let avatar_status = avatar_status.clone();
            let memory_status = memory_status.clone();
            let document_status = document_status.clone();
            let task_status = task_status.clone();
            let task_archival_status = task_archival_status.clone();
            let goal_status = goal_status.clone();
            let chat_status = chat_status.clone();
            let chat_choice_status = chat_choice_status.clone();
            async move {
                let healthy = matches!(
                    timeout(
                        DATABASE_PROBE_DEADLINE,
                        query_scalar::<_, i32>("SELECT 1").fetch_one(&database)
                    )
                    .await,
                    Ok(Ok(1)),
                );
                let (last_tick, loop_lag) = *heartbeat.borrow();
                let monitor_age = last_tick.elapsed();
                let http_healthy =
                    heartbeat.has_changed().is_ok() && monitor_age <= Duration::from_secs(30);
                let mut checks: BTreeMap<String, Check> = [
                    ("database".into(), Check::new(healthy, true, 0)),
                    ("http_listener".into(), Check::new(http_healthy, true, 0)),
                ]
                .into();
                if let Some(avatar_status) = avatar_status {
                    let status = *avatar_status.borrow();
                    checks.insert(
                        "socket_avatar_listener".into(),
                        Check::new(
                            status.connected && avatar_status.has_changed().is_ok(),
                            false,
                            status.restarts,
                        ),
                    );
                }
                if let Some(memory_status) = memory_status {
                    let status = *memory_status.borrow();
                    checks.insert(
                        "socket_memory_listener".into(),
                        Check::new(
                            status.connected && memory_status.has_changed().is_ok(),
                            false,
                            status.restarts,
                        ),
                    );
                }
                if let Some(document_status) = document_status {
                    let status = *document_status.borrow();
                    checks.insert(
                        "socket_document_listener".into(),
                        Check::new(
                            status.connected && document_status.has_changed().is_ok(),
                            false,
                            status.restarts,
                        ),
                    );
                }
                if let Some(task_status) = task_status {
                    let status = *task_status.borrow();
                    checks.insert(
                        "socket_task_listener".into(),
                        Check::new(
                            status.connected && task_status.has_changed().is_ok(),
                            false,
                            status.restarts,
                        ),
                    );
                }
                if let Some(task_archival_status) = task_archival_status {
                    let status = *task_archival_status.borrow();
                    checks.insert(
                        "socket_task_archival_listener".into(),
                        Check::new(
                            status.connected && task_archival_status.has_changed().is_ok(),
                            false,
                            status.restarts,
                        ),
                    );
                }
                if let Some(goal_status) = goal_status {
                    let status = *goal_status.borrow();
                    checks.insert(
                        "socket_goal_listener".into(),
                        Check::new(
                            status.connected && goal_status.has_changed().is_ok(),
                            false,
                            status.restarts,
                        ),
                    );
                }
                if let Some(chat_status) = chat_status {
                    let status = *chat_status.borrow();
                    checks.insert(
                        "socket_chat_listener".into(),
                        Check::new(
                            status.connected && chat_status.has_changed().is_ok(),
                            false,
                            status.restarts,
                        ),
                    );
                }
                if let Some(chat_choice_status) = chat_choice_status {
                    let status = *chat_choice_status.borrow();
                    checks.insert(
                        "socket_chat_choice_listener".into(),
                        Check::new(
                            status.connected && chat_choice_status.has_changed().is_ok(),
                            false,
                            status.restarts,
                        ),
                    );
                }
                Readiness {
                    checks,
                    loop_lag,
                    monitor_age,
                }
            }
        }
    })
    .merge(crate::registration::router(api_database.clone()))
    .merge(crate::protected_routes::router(api_database.clone(), write_database.clone(), encryption.clone()))
    .merge(crate::browser_sessions::router(api_database.clone(), write_database.clone(), encryption.clone()))
    .merge(crate::user_avatar::router(api_database.clone(), write_database.clone(), encryption.clone()))
    .merge(crate::user_directory::router(api_database.clone(), encryption.clone()))
    .merge(crate::user_account_removal::router(
        crate::ApplicationReads::with_encryption(api_database.clone(), encryption.clone()),
        write_database.clone(),
    ))
    .merge(crate::authorize_administration_read::router(api_database.clone(), encryption.clone()))
    .merge(crate::authorize_privilege_write::router(
        crate::ApplicationReads::with_encryption(api_database.clone(), encryption.clone()),
        write_database.clone(),
    ))
    .merge(crate::authorize_assignment_reads::router(api_database.clone(), encryption.clone()))
    .merge(crate::authorize_assignment_default::router(
        api_database.clone(), write_database.clone(), encryption.clone(),
    ))
    .merge(crate::authorize_switch_role::router(
        api_database.clone(), write_database.clone(), encryption.clone(),
    ))
    .merge(crate::user_help::router(api_database.clone(), write_database.clone(), encryption.clone()))
    .merge(crate::user_mfa::router(api_database.clone(), write_database.clone(), encryption.clone()))
    .merge(crate::user_profile::router(api_database.clone(), encryption.clone()))
    .merge(crate::user_tokens::router(api_database.clone(), write_database.clone(), encryption.clone()))
    .merge(crate::browser_login::router(api_database.clone(), write_database.clone(), encryption));
    let ApplicationRoutes { router: application_routes, mut shutdown } =
        mount(api_database.clone(), write_database.clone(), &settings)?;
    let routes = routes.merge(application_routes);
    let routes = if let Some(avatar_routes) = avatar_routes {
        routes.merge(avatar_routes)
    } else {
        routes
    };
    let routes = routes.fallback(|| async {
        (
            StatusCode::NOT_FOUND,
            Json(HttpError {
                detail: "Not Found",
            }),
        )
    });
    let routes = crate::browser_policy::apply(crate::host_policy::apply(routes, api_database.clone()));

    let listener = TcpListener::bind(address).await
        .map_err(|error| format!("bind native HTTP listener: {error}"))?;
    let local_address = listener.local_addr().map_err(|error| error.to_string())?;
    let mut worker = start_worker(write_database.clone()).await?;
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = axum::serve(
        listener,
        routes.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = stopped.await;
    });
    let serving = serving.into_future();
    tokio::pin!(serving);
    eprintln!("Native HTTP listening on {local_address}");
    let result = tokio::select! {
        ended = &mut serving => ended.map_err(|error| error.to_string()),
        outcome = wait_for_worker(&mut worker) => {
            // The handle has already been joined by wait_for_worker.
            worker = None;
            outcome.and(Err("native HTTP application worker stopped unexpectedly".into()))
        },
        () = async {
            tokio::select! {
                _ = terminate.recv() => (),
                _ = interrupt.recv() => (),
            }
        } => {
            if let Some(worker) = &mut worker {
                worker.signal_stop();
            }
            let _ = stop.send(());
            let (http, application) = tokio::join!(
                timeout(SHUTDOWN_DEADLINE, &mut serving),
                async {
                    let application = stop_application(shutdown.take()).await;
                    application.and(stop_avatar_stream(avatar_stream.take()).await)
                },
            );
            http
                .map_err(|_| "native HTTP shutdown deadline elapsed".to_owned())
                .and_then(|result| result.map_err(|error| error.to_string()))
                .and(application)
        }
    };
    monitor.abort();
    let (worker_closed, application_closed) = tokio::join!(stop_worker(worker), async {
        let application = stop_application(shutdown).await;
        application.and(stop_avatar_stream(avatar_stream.take()).await)
    });
    let closed = timeout(DATABASE_PROBE_DEADLINE, async {
        tokio::join!(database.close(), api_database.close(), write_database.close());
    })
    .await;
    result
        .and(worker_closed)
        .and(application_closed)
        .and(closed.map_err(|_| "native HTTP database pool shutdown deadline elapsed".to_owned()))
}

async fn stop_application(shutdown: Option<Shutdown>) -> Result<(), String> {
    if let Some(shutdown) = shutdown {
        timeout(SHUTDOWN_DEADLINE, shutdown()).await
            .map_err(|_| "native HTTP application resources shutdown deadline elapsed".to_owned())?;
    }
    Ok(())
}

async fn wait_for_worker(worker: &mut Option<ApplicationWorker>) -> Result<(), String> {
    if let Some(worker) = worker {
        (&mut worker.task).await.map_err(|error| error.to_string())?
    } else {
        std::future::pending().await
    }
}

async fn stop_worker(worker: Option<ApplicationWorker>) -> Result<(), String> {
    let Some(mut worker) = worker else {
        return Ok(());
    };
    worker.signal_stop();
    match timeout(worker.drain, &mut worker.task).await {
        Ok(result) => result.map_err(|error| error.to_string())?,
        Err(_) => {
            worker.task.abort();
            let _ = worker.task.await;
            Err("native application worker shutdown deadline elapsed".into())
        }
    }
}

async fn stop_avatar_stream(stream: Option<MountedAvatarStream>) -> Result<(), String> {
    if let Some(stream) = stream {
        timeout(SHUTDOWN_DEADLINE, stream.shutdown())
            .await
            .map_err(|_| "native Socket.IO shutdown deadline elapsed".to_owned())?;
    }
    Ok(())
}
