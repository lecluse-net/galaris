mod app;
mod installation_assistant;
mod bridge;
mod core;
mod modules;
#[path = "migrations/signing_key.rs"]
mod signing_key;
#[path = "migrations/internal_secrets.rs"]
mod internal_secrets;

use std::{env, error::Error, io::Read, net::Ipv4Addr, path::Path, process::ExitCode, sync::Arc};

use sqlx::{Connection, PgConnection, PgPool};
use tokio::{net::TcpListener, signal};
use tokio_util::sync::CancellationToken;

use crate::core::{
    authorize, database, dbadmin, health,
    http::{AppState, rate_limit::RateLimit},
    crypto::Encryption, params,
    settings::Settings,
    user, websocket,
};

#[cfg(composed_parameters)]
const PARAMETER_CATALOGUE: &str = include_str!(concat!(env!("OUT_DIR"), "/catalogue.json"));
#[cfg(all(not(composed_parameters), any(test, galaris_coverage)))]
const PARAMETER_CATALOGUE: &str = include_str!("core/params/catalogue.json");

fn configure_runtime(log_level: tracing::Level) {
    // Any worker can be the first to construct a rustls-no-provider client.
    crate::core::tls::install_default();
    tracing_subscriber::fmt()
        .with_max_level(log_level)
        .with_writer(std::io::stderr)
        .init();
}

// Compose resource-owned authorization policies for the shared transport.
static WEBSOCKET_POLICIES: websocket::Registry = websocket::Registry {
    rooms: &[
        app::chat::realtime::ROOM,
        app::document::realtime::ROOM,
        app::dream::ROOM,
        app::orchestration::work::realtime::ROOM,
    ],
    events: &[
        app::connection::resources::MAIL_EVENTS,
        app::chat::realtime::EVENTS,
        app::document::realtime::EVENTS,
        app::file_share::EVENTS,
        app::goal::EVENTS,
        app::project::EVENTS,
        app::memory::realtime::EVENTS,
        app::process::realtime::EVENTS,
        app::voice::history_notice::EVENTS,
        app::orchestration::work::realtime::EVENTS,
        app::inference::CALL_EVENTS,
    ],
    // Accept the existing client's full subscription vocabulary. No subject
    // without an installed policy can deliver a resource notice.
    other_subjects: &[
        "goal_settings",
        "goal_runtime",
        "user_avatar",
    ],
    notification_subjects: &[("task", "work")],
    private_notices: &["process.wake", "work_control.wake", "task.wake", "work.wake", "submission.wake"],
};

#[cfg(test)]
include!("tests/backend/startup.rs");
#[cfg(test)]
#[path = "tests/backend/signals.rs"]
mod signal_integration;
#[cfg(test)]
#[path = "tests/backend/websocket.rs"]
mod websocket_tests;
#[cfg(test)]
#[path = "tests/backend/parameter_routes.rs"]
mod parameter_routes;
#[cfg(test)]
#[path = "tests/backend/provider_fixtures.rs"]
mod provider_fixtures;
#[cfg(test)]
#[path = "bridge/n8n/tests/settings.rs"]
mod external_provider_fixture;
#[cfg(test)]
#[path = "tests/backend/signed_provider.rs"]
mod signed_provider;
#[cfg(test)]
#[path = "tests/backend/workspace_fixtures.rs"]
mod workspace_fixtures;
#[cfg(test)]
#[path = "tests/backend/dispatch.rs"]
mod dispatch_integration;
#[cfg(test)]
#[path = "tests/backend/plugin_documents.rs"]
mod plugin_documents;
#[cfg(test)]
#[path = "tests/backend/chat_fixture.rs"]
mod chat_fixture;

#[tokio::main]
async fn main() -> Result<ExitCode, Box<dyn Error>> {
    #[cfg(composed_parameters)]
    params::definitions::install_catalogue(PARAMETER_CATALOGUE);
    bind_connection_sources();
    modules::bind_tool_access();
    let arguments: Vec<String> = env::args().skip(1).collect();
    if arguments == ["build-dbadmin-reference"] {
        modules::database::build_reference().await?;
        return Ok(ExitCode::SUCCESS);
    }
    if let [command, options @ ..] = arguments.as_slice()
        && command == "generate-accessors"
    {
        // Each bridge ships its own frontend policies. Validate the same
        // privilege pairs as the main catalogue before writing either output.
        let owner = match options {
            [target] => target.strip_prefix("parameters-ts:"),
            _ => None,
        };
        let parameters = [String::from("parameters-ts")];
        authorize::accessors::run(
            if owner.is_some() { &parameters } else { options },
            modules::ACTIVE.iter().flat_map(|module| module.privileges.iter().copied()),
            params::access_policies().filter(|(name, _)| {
                bridge::PARAMETER_OWNERS.iter().find(|(_, key)| key == name)
                    .map(|(bridge, _)| *bridge) == owner
            }),
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    if let [command, backup @ ..] = arguments.as_slice()
        && command == "backup"
    {
        core::backup::run(backup)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(result) = database::preflight::command(
        &arguments,
        || read_json("-"),
        signing_key::verify_identity,
    ).await {
        result?;
        return Ok(ExitCode::SUCCESS);
    }
    if arguments.first().map(String::as_str) == Some("documentation")
        && arguments.get(1).map(String::as_str) != Some("refresh")
    {
        let output = app::documentation::command(&arguments[1..], None)
            .await
            .map_err(|error| error.to_string())?;
        println!("{output}");
        return Ok(ExitCode::SUCCESS);
    }
    if let [command, group, operation, filename, options @ ..] = arguments.as_slice()
        && command == "dbadmin"
        && group == "ddl"
        && operation == "compare"
    {
        let (sql, prune) = match options.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            [] => (false, false),
            ["--prune"] => (false, true),
            ["--sql"] => (true, false),
            ["--sql", "--prune"] | ["--prune", "--sql"] => (true, true),
            _ => return Err("Usage: galaris-backend dbadmin ddl compare FILE|- [--prune] [--sql]".into()),
        };
        let comparison: dbadmin::ddl::SnapshotComparison = read_json(filename)?;
        if sql {
            print!("{}", comparison.postgresql_script(prune).map_err(|error| error.to_string())?);
            return Ok(ExitCode::SUCCESS);
        }
        let plan = comparison.plan(prune).map_err(|error| error.to_string())?;
        println!("{}", serde_json::to_string_pretty(&plan)?);
        return Ok(if plan.blockers.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE });
    }
    if let [command, group, operation, filename, filters_file] = arguments.as_slice()
        && command == "dbadmin"
        && group == "ddl"
        && operation == "filter"
    {
        if filename == "-" && filters_file == "-" {
            return Err("Only one DDL filter input can read standard input".into());
        }
        let ddl = read_ddl(filename)?.filter_snapshot(read_json(filters_file)?)?;
        println!("{}", serde_json::to_string_pretty(&ddl)?);
        return Ok(ExitCode::SUCCESS);
    }
    if let [command, group, operation, filename] = arguments.as_slice()
        && command == "dbadmin"
        && group == "ddl"
        && operation == "suggest-renames"
    {
        let comparison: dbadmin::ddl::SnapshotComparison = read_json(filename)?;
        println!("{}", serde_json::to_string_pretty(&comparison.suggest_renames())?);
        return Ok(ExitCode::SUCCESS);
    }

    let settings = Settings::from_env().map_err(|error| error.to_string())?;
    configure_runtime(settings.log_level);

    let pool = database::pool(&settings.database);
    if !arguments.is_empty() {
        return command(&pool, &settings, &arguments)
            .await
            .map_err(Into::into);
    }

    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 8000)).await?;
    let mut stop = signal::unix::signal(signal::unix::SignalKind::terminate())?;
    tracing::info!(app = %settings.app_name, environment = %settings.app_env, development = settings.is_dev(), "Starting Galaris Rust on port 8000");
    let encryption = settings
        .encryption_master_key
        .as_deref()
        .filter(|key| !key.is_empty())
        .map(|key| Encryption::from_master_key(Some(key), settings.is_dev()).map(Arc::new))
        .transpose()?;
    let chat_push = if let Some(key) = encryption.clone() {
        params::auth_key(&pool, &key).await?;
        let worker = app::chat::PushWorker::new(pool.clone(), key);
        app::chat::install_native_commit_observer()?;
        Some(worker)
    } else {
        None
    };
    let shutdown = CancellationToken::new();
    let rollout_id = health::rollout::configure()?;
    let replacing_owner = match &rollout_id {
        Some(id) => !health::rollout::selected(id).await,
        None => false,
    };
    let rate_limit = RateLimit::load(&pool, &settings).await?;
    let (runtime, runtime_monitor) = health::Runtime::start(shutdown.clone());
    let rate_refresh = tokio::spawn(rate_limit.clone().refresh(pool.clone(), shutdown.clone()));
    runtime.watch("http_rate_refresh", true, &rate_refresh);
    let (memory_storage, memory_cleanup) =
        storage_routes(&pool, &settings, &runtime).await?;
    bind_domain_adapters();
    bind_administration();
    subscribe_process_events();
    subscribe_response_events();
    // Internal chat has no remote listener to redeliver interrupted admissions.
    let admissions_pool = pool.clone();
    let admissions_key = encryption.clone();
    let (handover, interrupted) = tokio::sync::oneshot::channel();
    let reconcile = async move {
        let recovered = app::messenger::native_input::reconcile_internal_admissions(
            &admissions_pool,
            admissions_key.as_deref(),
        )
        .await?;
        if recovered > 0 {
            tracing::info!(recovered, "Recovered internal chat admissions");
        }
        // Snapshot the old attempts before any replacement worker can claim a job.
        if replacing_owner {
            let _ = handover.send(app::inference::worker::interrupted_attempts(&admissions_pool).await?);
        }
        Ok::<(), sqlx::Error>(())
    };
    let mut activation = Some(reconcile);
    if rollout_id.is_none() {
        activation.take().unwrap().await?;
    }
    let maintenance_pool = pool.clone();
    let session_retention = runtime.supervise("session_retention", false, move |shutdown| {
        user::serve_session_retention(maintenance_pool.clone(), shutdown)
    });
    let desktop_pool = pool.clone();
    let desktop_retention = runtime.supervise("chat_desktop_expiry", false, move |shutdown| {
        app::chat::desktop_screen::serve_expiry(desktop_pool.clone(), shutdown)
    });
    // Every HTTP producer tracks rules, including a server without worker ownership.
    subscribe_agent_events();
    subscribe_scheduled_events();
    let definition_subscription = app::dream::subscribe();
    let maintenance = standalone_maintenance(&runtime, &pool, encryption.clone());
    let rest_pool = pool.clone();
    let rest_key = encryption.clone();
    let rest_activities = runtime.supervise("process_rest_recovery", false, move |shutdown| {
        app::process::rest_activities::serve(rest_pool.clone(), shutdown, rest_key.clone())
    });
    let incident_retention = tokio::spawn(health::rollout::worker(shutdown.clone(), app::incident::serve_retention(
        pool.clone(),
        shutdown.clone(),
    )));
    let data_revisions = tokio::spawn(health::rollout::worker(shutdown.clone(), app::document::data_lifecycle::serve(
        pool.clone(),
        shutdown.clone(),
    )));
    let index_pool = pool.clone();
    let memory_pool = pool.clone();
    let memory_encryption = encryption.clone();
    let voice_pool = pool.clone();
    let voice_deletions = runtime.supervise("voice_deletions", false, move |shutdown| {
        app::voice::resume_deletions(voice_pool.clone(), shutdown)
    });
    let memory_index = runtime.supervise("memory_index", false, move |shutdown| {
        app::memory::indexing::serve(memory_pool.clone(), memory_encryption.clone(), shutdown)
    });
    let contact_pool = pool.clone();
    let contact_key = encryption.clone();
    let contact_capture = runtime.supervise("contact_discovery", false, move |shutdown| {
        app::contact::acquisition::serve(contact_pool.clone(), contact_key.clone(), shutdown)
    });
    let index_encryption = encryption.clone();
    let documentation_snapshots = app::documentation::Snapshots::new(settings.is_dev());
    app::mcp::native::set_documentation(documentation_snapshots.clone())?;
    let index_snapshots = documentation_snapshots.clone();
    let documentation_index = runtime.supervise("documentation_index", false, move |shutdown| {
        app::documentation::serve_indexing(
            index_pool.clone(),
            index_encryption.clone(),
            index_snapshots.clone(),
            shutdown,
        )
    });
    let inference_pool = pool.clone();
    let inference_key = encryption.clone();
    let inference_shutdown = shutdown.clone();
    let worker = tokio::spawn(health::rollout::worker(shutdown.clone(), async move {
        if let Ok(attempts) = interrupted.await {
            app::inference::worker::resume_after_update(&inference_pool, attempts).await;
        }
        app::orchestration::scheduler::serve(inference_pool, inference_key, inference_shutdown).await;
    }));
    let claude_worker = encryption.clone().map(|encryption| {
        tokio::spawn(health::rollout::worker(shutdown.clone(), app::conversation::execution::serve_claude_deep(
            pool.clone(),
            encryption,
            shutdown.clone(),
        )))
    });
    let deep_pool = pool.clone();
    let deep_key = encryption.clone();
    let external_deep = runtime.supervise("external_deep_worker", true, move |shutdown| {
        app::conversation::execution::serve_external_deep(deep_pool.clone(), deep_key.clone(), shutdown)
    });
    let admission_pool = pool.clone();
    let admission_key = encryption.clone();
    let admissions = runtime.supervise("work_admissions", true, move |shutdown| {
        app::orchestration::work::native_text::serve_initial(
            admission_pool.clone(),
            admission_key.clone(),
            shutdown,
        )
    });
    let recovery_pool = pool.clone();
    let recovery_key = encryption.clone();
    let recovery = runtime.supervise("work_legacy_recovery", true, move |shutdown| {
        app::orchestration::work::legacy_recovery::serve(recovery_pool.clone(), recovery_key.clone(), shutdown)
    });
    let dispatch_pool = pool.clone();
    let dispatch_key = encryption.clone();
    let dispatch = runtime.supervise("work_legacy_dispatch", true, move |shutdown| {
        app::orchestration::work::legacy_dispatch::serve(dispatch_pool.clone(), dispatch_key.clone(), shutdown)
    });
    let work_worker = tokio::spawn(health::rollout::worker(shutdown.clone(), app::orchestration::work::native_text::serve(
        pool.clone(),
        encryption.clone(),
        shutdown.clone(),
    )));
    let goal_manual_worker = encryption.clone().map(|encryption| {
        let goal_pool = pool.clone();
        runtime.supervise("goal_manual_runs", true, move |shutdown| {
            app::goal::serve_manual_runs(goal_pool.clone(), encryption.clone(), shutdown)
        })
    });
    let work_notifications = tokio::spawn(health::rollout::worker(shutdown.clone(), app::conversation::work_notifications::serve(
        pool.clone(),
        shutdown.clone(),
    )));
    let state = AppState {
        pool: pool.clone(),
        encryption,
        secure_cookies: settings
            .app_host
            .to_ascii_lowercase()
            .starts_with("https://"),
        shutdown: shutdown.clone(),
    };
    let catalogue = state.clone();
    let file_index = runtime.supervise("file_index", false, move |shutdown| {
        app::file_share::serve_index_maintenance(catalogue.clone(), shutdown)
    });
    let listeners_pool = pool.clone();
    let listeners_key = state.encryption.clone();
    let listeners = runtime.supervise("messenger_listeners", false, move |shutdown| {
        app::messenger::listeners::serve(listeners_pool.clone(), listeners_key.clone(), shutdown)
    });
    let acquisition_pool = pool.clone();
    let acquisition_key = state.encryption.clone();
    let acquisition = runtime.supervise("memory_acquisition", false, move |shutdown| {
        app::memory::acquisition::serve(acquisition_pool.clone(), acquisition_key.clone(), shutdown)
    });
    let external_text = state.encryption.as_ref().map(|_| {
        let channel = state.clone();
        runtime.supervise("external_text_conversations", false, move |shutdown| {
            app::conversation::execution::serve_external_text(channel.clone(), shutdown)
        })
    });
    let voice_state = state.clone();
    let voice_listeners = runtime.supervise("voice_listeners", false, move |shutdown| {
        app::voice::listeners::serve(AppState {
            shutdown,
            ..voice_state.clone()
        })
    });
    let multimedia = state.encryption.clone().map(|key| {
        let media_pool = pool.clone();
        let callback_base = settings.app_host.clone();
        runtime.supervise("multimedia_generations", false, move |shutdown| {
            app::multimedia::serve_generations(
                media_pool.clone(),
                key.clone(),
                callback_base.clone(),
                shutdown,
            )
        })
    });
    let authorization_notifications = state.encryption.as_ref().map(|_| {
        let notifier = state.clone();
        runtime.supervise("authorization_notifications", false, move |shutdown| {
            app::services::authorization_read::notifications::serve(AppState {
                shutdown,
                ..notifier.clone()
            })
        })
    });
    let scheduled_mail = tokio::spawn(health::rollout::worker(shutdown.clone(), app::messenger::mail::serve_scheduled(state.clone(), shutdown.clone())));
    let inbox_sync = tokio::spawn(health::rollout::worker(shutdown.clone(), app::messenger::mail::serve_inboxes(state.clone(), shutdown.clone())));
    let editor_sessions = tokio::spawn(health::rollout::worker(shutdown.clone(), app::code::serve(state.clone())));
    runtime.watch("editor_sessions", false, &editor_sessions);
    let pricing_worker = tokio::spawn(health::rollout::worker(shutdown.clone(), app::llm::provider_pricing::serve(state.clone())));
    // Lab's sequential generators borrow their per-case accounting across
    // awaits. Keep that task on the server thread while Tokio drives HTTP.
    let local = tokio::task::LocalSet::new();
    use app::lab::scheduler::{self, Schedule};
    use app::services::external_mcp::catalogue as remote_tools;
    let tools_subscription = remote_tools::CHANGES.on(remote_tools::TOOLS_CHANGED, remote_tools::invalidate_service);
    let connections_pool = state.pool.clone();
    let mut wakeups = vec![
        crate::core::websocket::store_wakeup(),
        app::inference::worker::capacity_wakeup(), app::inference::store::result_wakeup(),
        app::work::control_wakeup(), app::process::scheduled_worker::wakeup(),
        app::memory::document_wakeup(),
        app::signals::wakeup(),
        crate::core::websocket::Wakeup::Channel(app::connection::AVAILABILITY_CHANGED, Arc::new(move |payload| {
            if let Some((id, _active)) = payload.and_then(|s| serde_json::from_str::<(i32, bool)>(s).ok()) {
                remote_tools::invalidate_connection(&connections_pool, id);
            }
        })),
    ];
    wakeups.extend(app::document::events::channels(&state.pool));
    let lab_operations = state.encryption.as_ref().map(|_| {
        let operations = Schedule::register(&mut wakeups, scheduler::OPERATIONS);
        let task = local.spawn_local(health::rollout::worker(shutdown.clone(), app::lab::operations::serve(state.clone(), shutdown.clone(), operations)));
        runtime.watch("lab_operations", true, &task);
        task
    });
    let lab_worker = state.encryption.as_ref().map(|_| {
        let evaluations = Schedule::register(&mut wakeups, scheduler::EVALUATIONS);
        let campaigns = Schedule::register(&mut wakeups, scheduler::CAMPAIGNS);
        let task = local.spawn_local(health::rollout::worker(shutdown.clone(), app::lab::worker::serve(state.clone(), shutdown.clone(), evaluations, campaigns)));
        runtime.watch("lab_evaluations", true, &task);
        task
    });
    let calendar_dispatch = state.encryption.clone().map(|key| tokio::spawn(health::rollout::worker(shutdown.clone(),
        app::calendar::serve_dispatch(pool.clone(),key,shutdown.clone())
    )));
    let calendar_sync = state.encryption.clone().map(|key| tokio::spawn(health::rollout::worker(shutdown.clone(),
        app::calendar::serve_sync(pool.clone(),key,shutdown.clone())
    )));
    let process_worker = tokio::spawn(health::rollout::worker(shutdown.clone(), app::process::scheduled_worker::serve_with_key(
        pool.clone(),
        shutdown.clone(),
        state.encryption.clone(),
    )));
    let external_process_worker = tokio::spawn(health::rollout::worker(shutdown.clone(), app::process::external_worker::serve(
        state.clone(),
        settings.app_host.clone(),
    )));
    runtime.watch("external_process_worker", true, &external_process_worker);
    runtime.watch("llm_inference_worker", true, &worker);
    runtime.watch("work_scheduler", true, &work_worker);
    runtime.watch("process_worker", true, &process_worker);
    runtime.watch("work_notifications", true, &work_notifications);
    runtime.watch("incident_retention", false, &incident_retention);
    runtime.watch("data_revision_checkpoints", false, &data_revisions);
    runtime.watch("provider_pricing", false, &pricing_worker);
    if let Some(task) = &claude_worker {
        runtime.watch("claude_deep_worker", true, task);
    }
    if let Some(task) = &calendar_dispatch {
        runtime.watch("calendar_dispatch", false, task);
    }
    if let Some(task) = &calendar_sync {
        runtime.watch("calendar_sync", false, task);
    }
    let app = health::routes(pool.clone(), runtime.clone()).merge(
        crate::core::authorize::identity_routes()
            .merge(account_routes())
            .merge(authorize::routes())
            .merge(core::authorize::team_routes(project_team_access))
            .merge(app::inference::budget_router::routes())
            .merge(app::llm::provider_router::chatgpt_routes())
            .merge(app::agent::management_read::routes())
            .merge(app::agent::openai::routes())
            .merge(app::orchestration::work::native_text::openai::routes()
                .layer(axum::Extension(bridge::n8n::execution_lookup())))
            .merge(agent_avatar_routes())
            .merge(app::agent::preparation::routes(
                app::harnesses::driver_catalogue,
            ))
            .merge(agent_write_routes())
            .merge(app::agent::team_membership::routes(
                app::agent::lifecycle::membership_changed,
            ))
            .merge(app::chat::inbox_routes())
            .merge(app::chat::active_agent_routes())
            .merge(app::chat::push_routes())
            .merge(app::chat::speech_status_routes())
            .merge(app::chat::activity_router::routes())
            .merge(app::chat::message_router::routes())
            .merge(app::chat::history_router::routes())
            .merge(app::chat::read_marker_router::routes())
            .merge(app::chat::recipients_router::routes())
            .merge(app::chat::room_list_router::routes())
            .merge(app::chat::room_router::routes())
            .merge(app::chat::deep_router::routes())
            .merge(app::services::routes())
            .merge(desktop_socket_routes())
            .merge(app::connection::routes())
            .merge(app::connection::metadata_routes(settings.app_host.clone()))
            .merge(app::contact::routes())
            .merge(app::console::routes())
            .merge(app::code_server::routes())
            .merge(app::file_share::routes())
            .merge(app::code::routes())
            .merge(app::code::launch_routes(settings.app_host.clone(), settings.is_dev()))
            .merge(app::calendar::routes())
            .merge(app::dashboard::routes())
            .merge(app::process::routes())
            .merge(bridge::n8n::discovery_routes(settings.app_host.clone()))
            .merge(app::dataset::routes())
            .merge(app::document::routes())
            .merge(app::goal::routes())
            .merge(app::harnesses::routes())
            .merge(app::incident::routes())
            .merge(app::lab::routes(lab_worker.is_some()))
            .merge(app::mcp::tokens::routes())
            .merge(app::mcp::routes(&settings.app_host, documentation_snapshots.clone()))
            .merge(memory_storage.layer(axum::Extension(documentation_snapshots)))
            .merge(app::onboarding::routes())
            .merge(app::browser::routes())
            .merge(app::conversation::routes())
            .merge(app::dream::routes())
            .merge(app::messenger::routes())
            .merge(app::messenger::webhook_routes())
            .merge(app::plugin::routes())
            .merge(app::skill::routes())
            .merge(app::topic::routes(!memory_cleanup.is_empty()))
            .merge(app::project::routes())
            .merge(app::voice::history_routes())
            .merge(app::orchestration::work::native_router::routes())
            .merge(app::inference::call_router::routes())
            .merge(app::inference::run_usage::routes())
            .merge(app::inference::call_router::control_routes())
            .merge(app::inference::inference_router::routes())
            .merge(app::inference::decision_router::routes())
            .merge(app::inference::embedding_router::routes())
            .merge(app::llm::provider_router::routes(crate::modules::CONNECTION_PROBE))
            .merge(app::llm::profile_admin::routes())
            .merge(app::llm::personal_preferences::routes())
            .merge(app::inference::personal_audio::routes())
            .merge(app::multimedia::router::routes())
            .merge(app::inference::embedded_anthropic::routes())
            .merge(app::messenger::mail::routes())
            .merge(bridge::n8n::engine_settings(settings.app_host.clone()))
            // Extractors otherwise reject valid JSON and forms at Axum's
            // default 2 MiB, before the operation can apply its actual rules.
            .layer(axum::extract::DefaultBodyLimit::disable())
            .layer(axum::middleware::from_fn(core::http::body::meter))
            .layer(installation_assistant::OBSERVER)
            .with_state(state.clone()),
    );
    let app = core::http::openapi::attach(app, &settings.app_name, app::lab::PUBLIC_ALIASES).await?;
    let app = app.route_layer(axum::middleware::from_fn_with_state(
        rate_limit,
        RateLimit::enforce,
    ));
    let (app, realtime) = websocket::attach_with_wakeups(
        app,
        state,
        &settings.app_host,
        &WEBSOCKET_POLICIES,
        wakeups,
    );
    let app = app
        .layer(axum::middleware::from_fn(core::http::performance::observe));
    let chat_push_dispatch = if let Some(worker) = chat_push {
        app::chat::set_native_push_sockets(realtime.clone())?;
        let handle = tokio::spawn(health::rollout::worker(shutdown.clone(), worker.serve(realtime.clone(), shutdown.clone())));
        runtime.watch("chat_web_push", false, &handle);
        Some(handle)
    } else {
        None
    };

    if let Some(id) = rollout_id {
        let controller = tokio::spawn(health::rollout::monitor(
            id, shutdown.clone(), realtime.clone(), activation.unwrap(),
        ));
        runtime.watch("rollout_controller", true, &controller);
    }
    let signal_shutdown = shutdown.clone();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = signal::ctrl_c() => {},
                _ = signal_shutdown.cancelled() => {},
                _ = stop.recv() => {},
            }
            signal_shutdown.cancel();
            realtime.close().await;
        });
    let outcome = local.run_until(async { server.await }).await;
    shutdown.cancel();
    if let Some(worker) = lab_worker {
        local.run_until(worker).await?;
    }
    if let Some(worker) = lab_operations {
        local.run_until(worker).await?;
    }
    runtime_monitor.await?;
    rate_refresh.await?;
    session_retention.await?;
    desktop_retention.await?;
    for task in maintenance {
        task.await?;
    }
    app::process::DEFINITION_SIGNALS.off(definition_subscription);
    remote_tools::CHANGES.off(tools_subscription);
    rest_activities.await?;
    listeners.await?;
    acquisition.await?;
    if let Some(task) = external_text {
        task.await?;
    }
    voice_listeners.await?;
    file_index.await?;
    if let Some(task) = multimedia {
        task.await?;
    }
    for worker in memory_cleanup {
        worker.await?;
    }
    incident_retention.await?;
    data_revisions.await?;
    documentation_index.await?;
    memory_index.await?;
    voice_deletions.await?;
    contact_capture.await?;
    worker.await?;
    pricing_worker.await?;
    scheduled_mail.await?;
    inbox_sync.await?;
    editor_sessions.await?;
    if let Some(worker)=calendar_dispatch { worker.await?; }
    if let Some(worker)=calendar_sync { worker.await?; }
    process_worker.await?;
    external_process_worker.await?;
    admissions.await?;
    recovery.await?;
    dispatch.await?;
    work_worker.await?;
    if let Some(notifier) = authorization_notifications {
        notifier.await?;
    }
    external_deep.await?;
    if let Some(worker) = goal_manual_worker {
        worker.await?;
    }
    work_notifications.await?;
    if let Some(worker) = chat_push_dispatch {
        worker.await?;
    }
    if let Some(worker) = claude_worker {
        worker.await?;
    }
    pool.close().await;
    outcome?;
    Ok(ExitCode::SUCCESS)
}

fn project_team_access(
    db: &mut sqlx::PgConnection,
    team: i32,
    member: Option<i32>,
) -> futures_util::future::BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        app::document::project_team_access(db, team, member).await?;
        app::memory::realtime::invalidate_team_access(db).await
    })
}


mod conversation_bindings;
mod inference_bindings;
mod execution_ports;
mod mcp_bindings;
#[cfg(test)]
mod messaging_test_bindings;
mod file_bindings;

crate::app::voice::incoming::connect!(
    crate::app::voice::incoming,
    crate::app::chat::incoming
);
#[cfg(test)]
crate::app::voice::incoming::transport::connect!(
    crate::app::voice::incoming::transport,
    crate::app::chat::incoming::transport
);

#[cfg(room_polling)]
mod room_media {
    use crate::app::chat::incoming::{Audio, transport};
    use crate::app::voice::incoming::RoomPeer;
    use crate::bridge::room_polling::voice::{IceServer, MediaPeer};

    fn servers(items: Vec<IceServer>) -> Vec<transport::IceServer> {
        items.into_iter().map(|s| transport::IceServer {
            urls: s.urls, username: s.username, credential: s.credential,
        }).collect()
    }

    impl MediaPeer for RoomPeer {
        type Audio = Audio;

        async fn publish(items: Vec<IceServer>) -> Result<(Self,String,Audio),()> {
            transport::publish(servers(items)).await.map(|(peer, sdp, audio)| (Self(peer), sdp, audio)).map_err(|_| ())
        }

        async fn subscribe(sdp: &str, items: Vec<IceServer>) -> Result<(Self,String,Audio),()> {
            transport::subscribe(sdp,servers(items)).await.map(|(peer, sdp, audio)| (Self(peer), sdp, audio)).map_err(|_| ())
        }

        fn duplex(mut output: Audio, input: Audio) -> Audio {
            output.incoming = input.incoming;
            output
        }

        async fn apply_answer(&self, sdp: &str) -> Result<(),()> {
            self.0.apply_answer(sdp).await.map_err(|_| ())
        }

        async fn candidate(&self, value: Option<&str>, mid: Option<String>, line: Option<u16>) {
            let _ = self.0.candidate(value,mid,line).await;
        }

        async fn connected(&self) -> bool { self.0.connected().await }
        async fn ended(&self) { self.0.ended().await }
        async fn close(&self) { self.0.close().await }
    }
}

mod service_bindings;
mod orchestration_bindings;
mod voice_bindings;
mod work_bindings;

fn bind_dream_consumers() {
    use app::dream;
    app::memory::EVIDENCE_SOURCE.get_or_init(|| dream::evidence_source_sql);
    #[cfg(target_os = "linux")]
    app::document::THUMBNAIL_RENDERER.get_or_init(|| app::document::ThumbnailRenderer {
        document_id: dream::document_thumbnail_id,
        document: |html| Box::pin(dream::render_document_thumbnail(html)),
        settings: |pool| Box::pin(dream::thumbnail_settings(pool)),
        capture: |settings, owner, url, bytes| {
            Box::pin(dream::capture_thumbnail(settings, owner, url, bytes))
        },
        target: dream::thumbnail_url,
    });
}

fn bind_goal_source() {
    use app::goal::memory_source as goals;
    use app::memory::goal_source::{GOALS, GoalSource};
    GOALS.get_or_init(|| GoalSource {
        active: goals::ACTIVE,
        detail: |db, id| Box::pin(goals::detail(db, id)),
        attach: |db, id, item| Box::pin(goals::attach(db, id, item)),
    });
}

fn bind_domain_adapters() {
    static BIND: std::sync::Once = std::sync::Once::new();
    BIND.call_once(|| {
        use app::{contact::reference::on_replacement, image::native as image, multimedia::provider as media};
        bind_messaging_adapters();
        bind_browser_adapters();
        bind_project_and_repository_events();
        app::calendar::VALIDATE_CONTACT.subscribe(|(db, agent, contact)| {
            Box::pin(app::contact::reference::validate(db, agent, contact))
        }).expect("Calendar contact validator already bound");
        use app::inference::model_admission::decision::{MESSAGE_SOURCE, MessageSource};
        MESSAGE_SOURCE.set(MessageSource {
            owns: app::dream::live::owns,
            lock_input: |tx, id, request, authority, binding| {
                Box::pin(app::dream::live::lock_input(tx, id, request, authority, binding))
            },
        }).unwrap_or_else(|_| panic!("message source already bound"));
        inference_bindings::bind();
        conversation_bindings::bind();
        bind_dream_consumers();
        bind_goal_source();
        #[cfg(target_os = "linux")]
        bind_pdf_reader();
        app::plugin::SERVICE_CATALOGUE.set(app::plugin::ServiceCatalogue {
            parse: app::services::parse_catalogue_yaml,
            preset: app::services::catalogue_preset,
            base_codes: || Box::pin(app::services::base_preset_codes()),
        }).unwrap_or_else(|_| panic!("service catalogue already bound"));
        app::documentation::INDEX_NEEDED
            .subscribe(|db| Box::pin(async move {
                app::services::native_capabilities::documentation_index_needed(db).await.map_err(|_| ())
            }))
            .expect("documentation policy already bound");
        app::documentation::EMBEDDING_MODEL
            .subscribe(|db| Box::pin(async move {
                let current = app::inference::configured_embeddings::current(db).await?;
                Ok(current.map(|model| app::documentation::EmbeddingModel {
                    key: model.key(),
                    embed: Box::new(move |encryption, texts| Box::pin(async move {
                        model.embed(encryption, texts).await.map_err(|_| ())
                    })),
                }))
            }))
            .expect("documentation embeddings already bound");
        app::goal::changes::STAGE
            .subscribe(|(db, ids)| Box::pin(app::memory::stage_goal_projections(db, ids)))
            .expect("Goal change responder already bound");
        app::document::events::COMMITTED
            .subscribe(|(pool, ids, user)| Box::pin(async move {
                // A committed write must not be retried if a downstream observer fails.
                let goals = app::goal::tracking_documents_changed(pool, ids, user)
                    .await.unwrap_or_else(|_| {
                        tracing::warn!(documents = ids.len(), "Goal Document observer failed");
                        Vec::new()
                    });
                if app::memory::enqueue_document_projections(pool, ids, &goals).await.is_err() {
                    tracing::warn!(documents = ids.len(), "Memory Document observer failed");
                }
            }))
            .expect("document observer already bound");
        app::memory::topic_projection::subscribe();
        app::conversation::LINKED_WORK_TOPIC.subscribe(|(db, message, rounds, agent, requester, topic)| {
            Box::pin(app::work::apply_live_topic(db, message, rounds, agent, requester, topic))
        }).expect("unique linked Work topic responder");
        on_replacement(|db, from, to, counts| Box::pin(async move {
            counts.insert("messages", app::messenger::replace_contact_reference(db, from, to).await?);
            Ok(())
        }));
        on_replacement(|db, from, to, counts| Box::pin(async move {
            counts.insert("conversation_rounds", app::conversation::replace_contact_reference(db, from, to).await?);
            Ok(())
        }));
        on_replacement(|db, from, to, counts| Box::pin(async move {
            counts.insert("tasks", app::work::replace_contact_reference(db, from, to).await?);
            Ok(())
        }));
        on_replacement(|db, from, to, counts| Box::pin(async move {
            let (events, revisions) = app::calendar::replace_contact_reference(db, from, to).await?;
            if events != 0 {
                counts.insert("calendar_events", events);
            }
            if revisions != 0 {
                counts.insert("calendar_event_revisions", revisions);
            }
            Ok(())
        }));
        use bridge::{elevenlabs, fireworks, google, huggingface, mammouth, openai, openrouter, sunoapi};

        image::ADAPTERS.set(image::Adapters {
            openai: openai::native_image::prepare,
            openrouter: |base, input| openrouter::native_image::prepare(
                base, input, crate::app::image::dimensions::resolve,
            ),
            gemini: google::native_image::prepare,
            mammouth: mammouth::native_image::prepare,
            huggingface: |_, input| huggingface::native_image::prepare(input),
            fireworks: fireworks::native_image::prepare,
            gemini_reply: google::native_image::image_from_reply,
            mammouth_reply: mammouth::native_image::image_from_reply,
            sizes: &[google::native_image::SIZE_RESOLVER, openai::native_image::SIZE_RESOLVER],
            advertised_size: |client, url, key, size, payload| Box::pin(
                openrouter::native_image::apply_advertised_size(client, url, key, size, payload)
            ),
            resolution_rejected: openrouter::native_image::resolution_rejected,
        }).unwrap_or_else(|_| panic!("Image providers already bound"));
        media::ADAPTERS.set(media::Adapters {
            openrouter: |http, input| Box::pin(openrouter::generation::submit(http, input)),
            elevenlabs: |http, input| Box::pin(elevenlabs::generation::submit(http, input)),
            suno: |http, input, callback| Box::pin(sunoapi::generation::submit(http, input, callback)),
            suno_poll: |http, id| Box::pin(sunoapi::generation::poll(http, id)),
            suno_model: sunoapi::generation::model_supported,
        }).unwrap_or_else(|_| panic!("Multimedia providers already bound"));
        #[cfg(target_os = "linux")]
        {
            use app::{chat::desktop_screen::consent, orchestration::tools::screenshot};
            screenshot::CONSENT.set(screenshot::Consent {
                begin: |tx, claim, reason| Box::pin(consent::begin_in(tx, claim, reason)),
                cancel: |pool, claim, id| Box::pin(consent::cancel(pool, claim, id)),
                take: |pool, claim, id, key| Box::pin(consent::take(pool, claim, id, key)),
                publish: |tx, agent, id, bytes| Box::pin(consent::publish(tx, agent, id, bytes)),
                declined: consent::DECLINED,
                expired: consent::EXPIRED,
            }).unwrap_or_else(|_| panic!("Desktop consent already bound"));
        }
        app::harnesses::configuration::RUNTIME_UNAVAILABILITY
            .set(app::orchestration::claude_execution::runtime_unavailability)
            .expect("Harness readiness already bound");
        use app::llm::codex_accounts::{DeviceAdapter, DEVICE};
        use bridge::openai::codex;
        DEVICE.set(DeviceAdapter {
            same_account: codex::same_account,
            start: |state,id,actor,headers,owner| Box::pin(codex::catalog::start(state,id,actor,headers,owner)),
            poll: |state,id,actor,headers,payload| Box::pin(codex::catalog::poll(state,id,actor,headers,payload)),
            #[cfg(test)]
            local_issuer: |address, request, next| Box::pin(codex::catalog::local_issuer(address, request, next)),
        }).unwrap_or_else(|_| panic!("device adapter already bound"));
        app::llm::profile_admin::catalogue::AUTHENTICATE
            .set(|tx, bearer, key, credential, deep| Box::pin(async move {
                use app::services::runtime_grants;
                let Some((agent, token)) = app::mcp::system::authenticate(tx, bearer).await? else { return Ok(false) };
                if deep {
                    Ok(runtime_grants::runtime_gateway(tx, key, credential, agent, token, true).await?.is_some())
                } else {
                    Ok(runtime_grants::resolve(tx, key, credential, agent, token).await?.is_some())
                }
            }))
            .expect("Managed catalogue authentication already bound");
    });
}

fn subscribe_agent_events() {
    use app::llm::profile_selection as profiles;
    app::agent::configuration::bind(app::agent::configuration::Catalogue {
        lock_profiles: |db, ids| Box::pin(profiles::lock_profiles(db, ids)),
        lock_capability: |db, id, capability| Box::pin(profiles::lock_capability(db, id, capability)),
        executor_label: |db, id| Box::pin(profiles::executor_label(db, id)),
        profile_options: |db, skip, limit| Box::pin(profiles::profile_options(db, skip, limit)),
        speech_options: |db, skip, limit| Box::pin(profiles::speech_options(db, skip, limit)),
        endpoint_options: |db, skip, limit| Box::pin(app::harnesses::external::options(db, skip, limit)),
        driver_settings: |driver| {
            app::harnesses::DriverPolicy::for_driver(Some(driver)).ok()
                .map(|policy| app::agent::configuration::DriverSettings {
                    use_planner: policy.use_planner,
                })
        },
        driver_capabilities: |tx, driver| Box::pin(async move {
            app::harnesses::configuration::native_capabilities(tx, driver)
                .await
                .map_err(|_| app::agent::directory::DirectoryError::Storage)
        }),
        assign_endpoint: |tx, state, actor, global, agent, endpoint, headers| {
            Box::pin(app::harnesses::assign_endpoint(
                tx, state, actor, global, agent, endpoint, headers,
            ))
        },
        profile_labels: profiles::PROFILE_LABELS,
        portrait: app::file_share::portrait::resolve,
    });
    app::skill::subscribe_to_agents();
    app::goal::subscribe_to_agents();
    app::document::subscribe_to_agents();
    app::memory::subscribe_to_agents();
    app::services::subscribe_to_agents();
    app::connection::subscribe_to_accounts_and_agents();
    app::agent::lifecycle::subscribe_to_users();
    app::console::subscribe_to_agents();
}

fn desktop_socket_routes() -> axum::Router<AppState> {
    use app::chat::desktop_screen::{Control, Observation};
    app::services::desktop_session::desktop_socket::<Control, Observation>()
}

#[cfg(test)]
fn desktop_chat_test_routes() -> axum::Router<AppState> {
    desktop_socket_routes().merge(app::chat::message_router::routes())
}

fn agent_avatar_routes() -> axum::Router<AppState> {
    use app::{agent::avatar, image::generation::Prepared};
    avatar::routes().merge(avatar::generation::routes::<Prepared>())
}

mod portrait_adapter {
    use super::app::{agent::avatar::generation::{Dispatch, Error, PortraitAttempt}, image::generation};
    use super::AppState;
    use sqlx::{Postgres, Transaction};

    impl From<generation::Error> for Error {
        fn from(error: generation::Error) -> Self {
            match error {
                generation::Error::Unavailable => Self::Unavailable,
                generation::Error::Forbidden => Self::Forbidden,
                generation::Error::Capacity => Self::Capacity,
                generation::Error::Budget => Self::Budget,
                generation::Error::Changed => Self::Changed,
                generation::Error::Storage => Self::Storage,
                generation::Error::ProviderRejected { model, status } => Self::ProviderRejected { model, status },
                generation::Error::ProviderFailed => Self::ProviderFailed,
            }
        }
    }

    #[async_trait::async_trait]
    impl PortraitAttempt for generation::Prepared {
        type Retry = generation::Retry;

        async fn available(
            tx: &mut Transaction<'_, Postgres>, state: &AppState, requester: i32,
        ) -> Result<bool, Error> {
            generation::portrait_available_in(tx, state.encryption.as_deref(), requester)
                .await.map_err(Into::into)
        }

        async fn prepare(
            tx: &mut Transaction<'_, Postgres>, state: &AppState,
            requester: i32, target: i32, prompt: String,
        ) -> Result<Self, Error> {
            generation::prepare_portrait_in(tx, state.encryption.as_deref(), requester, target, prompt)
                .await.map_err(Into::into)
        }

        async fn dispatch(self, state: &AppState) -> Result<Dispatch<Self::Retry>, Error> {
            Ok(match self.dispatch(state.pool.clone(), state.shutdown.clone()).await? {
                generation::Dispatch::Generated(bytes) => Dispatch::Generated(bytes),
                generation::Dispatch::Retry(retry) => Dispatch::Retry(retry),
            })
        }

        async fn readmit(
            retry: Self::Retry, tx: &mut Transaction<'_, Postgres>, state: &AppState,
        ) -> Result<Self, Error> {
            retry.admit_in(tx, state.encryption.as_deref()).await.map_err(Into::into)
        }
    }
}

fn agent_write_routes() -> axum::Router<AppState> {
    app::agent::creation::routes()
    .merge(app::agent::edit::routes())
    .merge(app::agent::archive::routes())
}

fn account_routes() -> axum::Router<AppState> {
    authorize::account_routes(user::AccountHooks {
        project_access: app::document::project_account_access,
        notify_initial_teams: |db| Box::pin(async move {
            app::document::invalidate_team_access(db).await?;
            app::memory::realtime::invalidate_team_access(db).await
        }),
        settings: &[("models", app::llm::personal_preferences::write_account_settings)],
    })
}

/// Each queue owns its cadence and retry policy. Keep distinct health entries
/// and restart only the worker that exited, never an entire group of queues.
fn standalone_maintenance(
    runtime: &health::Runtime,
    pool: &PgPool,
    encryption: Option<Arc<Encryption>>,
) -> Vec<tokio::task::JoinHandle<()>> {
    fn supervise<F: Future<Output = ()> + Send + 'static>(
        runtime: &health::Runtime,
        pool: &PgPool,
        name: &'static str,
        serve: fn(PgPool, CancellationToken) -> F,
    ) -> tokio::task::JoinHandle<()> {
        let pool = pool.clone();
        runtime.supervise(name, false, move |shutdown| serve(pool.clone(), shutdown))
    }
    vec![
        supervise(runtime, pool, "llm_trace_retention", app::inference::trace_retention::serve),
        supervise(runtime, pool, "llm_running_call_reconciliation", app::inference::call_reconciliation::serve),
        supervise(runtime, pool, "process_human_requests", app::process::human_requests::serve),
        supervise(
            runtime,
            pool,
            "process_notifications",
            app::conversation::process_notifications::serve,
        ),
        supervise(runtime, pool, "goal_weekly_retrospectives", app::goal::serve_weekly_retrospectives),
        {
            let pool = pool.clone();
            runtime.supervise("dream", false, move |shutdown| {
                app::dream::serve(pool.clone(), shutdown, encryption.clone())
            })
        },
        supervise(runtime, pool, "chat_storage_reconciliation", app::chat::storage_reconciliation::serve),
        supervise(
            runtime,
            pool,
            "work_replacements",
            app::work::replacement_worker::serve,
        ),
        supervise(
            runtime,
            pool,
            "choice_reminders",
            app::messenger::process_choices::serve_reminders,
        ),
        supervise(
            runtime,
            pool,
            "llm_event_retention",
            app::inference::event_retention::serve,
        ),
        supervise(
            runtime,
            pool,
            "desktop_mcp_relay_expiry",
            app::services::serve_desktop_mcp_expiry,
        ),
        supervise(
            runtime,
            pool,
            "mail_approval_notifications",
            app::messenger::mail::serve_approval_notifications,
        ),
        supervise(
            runtime,
            pool,
            "plugin_catalogue",
            app::plugin::serve_catalogue,
        ),
        supervise(
            runtime,
            pool,
            "process_retention",
            app::process::retention::serve,
        ),
        supervise(
            runtime,
            pool,
            "process_signal_starts",
            app::process::signal_starts::serve,
        ),
        supervise(
            runtime,
            pool,
            "process_signal_deliveries",
            app::process::signal_deliveries::serve,
        ),
        supervise(
            runtime,
            pool,
            "process_message_flows",
            app::process::message_flows::serve,
        ),
        supervise(
            runtime,
            pool,
            "work_file_links",
            app::work::file_links::serve,
        ),
    ]
}

async fn storage_routes(
    pool: &PgPool,
    settings: &Settings,
    runtime: &health::Runtime,
) -> Result<(axum::Router<AppState>, Vec<tokio::task::JoinHandle<()>>), &'static str> {
    let memory = app::memory::routes();
    #[cfg(target_os = "linux")]
    if let Some(legacy) = settings.memory_cleanup_root.clone() {
        let roots = app::memory::CleanupRoots::open(pool, legacy).await?;
        let routes = memory
            .layer(axum::Extension(roots.clone()))
            .merge(app::contact::forget_routes(roots.clone()));
        let mut workers = Vec::new();
        let documents = roots.clone();
        let document_pool = pool.clone();
        workers.push(
            runtime.supervise("document_resource_cleanup", false, move |shutdown| {
                app::document::serve_resource_cleanup(
                    document_pool.clone(),
                    documents.clone(),
                    shutdown,
                )
            }),
        );
        let cleanup_pool = pool.clone();
        let worker = runtime.supervise("memory_storage_cleanup", false, move |shutdown| {
            roots.clone().serve(cleanup_pool.clone(), shutdown)
        });
        workers.push(worker);
        return Ok((routes, workers));
    }
    Ok((
        memory.merge(app::contact::unconfigured_forget()),
        Vec::new(),
    ))
}

async fn command(
    pool: &PgPool,
    settings: &Settings,
    arguments: &[String],
) -> Result<ExitCode, String> {
    match arguments.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["rebuild-messenger-contacts"] => {
            app::messenger::rebuild_contacts(pool).await?;
            Ok(ExitCode::SUCCESS)
        }
        ["memory", "rebuild-source-memory" | "rebuild-memory-index" | "rebuild-memory-links", ..] => {
            bind_dream_consumers();
            bind_goal_source();
            let result = app::memory::rebuild(pool, &arguments[1..]).await?;
            println!("{result}");
            Ok(ExitCode::SUCCESS)
        }
        ["code-editor", "update"] => Ok(app::code_server::update_editors(pool, settings).await),
        ["dbadmin", "verify-internal-secrets"] => {
            internal_secrets::verify(
                pool,
                settings.encryption_master_key.as_deref(),
                settings.is_dev(),
            )
            .await
            .map_err(|error| error.to_string())?;
            Ok(ExitCode::SUCCESS)
        }
        ["documentation", ..] => {
            let output = app::documentation::command(&arguments[1..], Some(pool))
                .await
                .map_err(|error| error.to_string())?;
            println!("{output}");
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "roles", "export", names @ ..] if !names.is_empty() => {
            let names = names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
            let mut connection = pool.acquire().await.map_err(|error| dbadmin::DbAdminError::from(error).to_string())?;
            let manifest = dbadmin::roles::Manifest::export(&mut connection, &names)
                .await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "roles", operation @ ("diff" | "apply"), filename, options @ ..]
            if matches!(options, [] | ["--prune"]) =>
        {
            let manifest: dbadmin::roles::Manifest = read_json(filename)?;
            let mut connection = pool.acquire().await.map_err(|error| dbadmin::DbAdminError::from(error).to_string())?;
            let plan = manifest.reconcile(&mut connection, !options.is_empty(), *operation == "apply")
                .await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&plan).map_err(|error| error.to_string())?);
            Ok(if plan.blockers.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        ["dbadmin", "tablespaces", operation, args @ ..] => {
            use dbadmin::ddl::tablespaces::Manifest;
            let usage = "Usage: galaris-backend dbadmin tablespaces export NAME... | tablespaces (diff|apply) FILE|- [--prune]";
            // PostgreSQL advisory locks are database-local. Use the same
            // maintenance database for all changes to cluster tablespaces.
            let options = pool.connect_options().as_ref().clone().database("postgres");
            let maintenance = sqlx::postgres::PgPoolOptions::new()
                .max_connections(1)
                .acquire_timeout(settings.database.acquire_timeout)
                .connect_lazy_with(options);
            match (*operation, args) {
                ("export", names) if !names.is_empty() => {
                    let names = names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
                    let mut connection = maintenance.acquire().await.map_err(|error| dbadmin::DbAdminError::from(error).to_string())?;
                    let manifest = Manifest::export(&mut connection, &names).await.map_err(|error| error.to_string())?;
                    println!("{}", serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?);
                    Ok(ExitCode::SUCCESS)
                }
                ("diff" | "apply", [filename, flags @ ..]) if matches!(flags, [] | ["--prune"]) => {
                    let manifest: Manifest = read_json(filename)?;
                    let connection = maintenance.acquire().await.map_err(|error| dbadmin::DbAdminError::from(error).to_string())?.detach();
                    let plan = manifest.reconcile(connection, !flags.is_empty(), *operation == "apply").await.map_err(|error| error.to_string())?;
                    println!("{}", serde_json::to_string_pretty(&plan).map_err(|error| error.to_string())?);
                    Ok(if plan.blockers.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
                }
                _ => Err(usage.into()),
            }
        }
        ["dbadmin", "replication", "slots"] => {
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let slots = dbadmin::replication::slots(&mut connection).await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&slots).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "replication", operation @ ("create-slot" | "drop-slot"), name, options @ ..] => {
            use dbadmin::replication::SlotChange;
            let change = if *operation == "drop-slot" && options.is_empty() {
                SlotChange::Drop
            } else if *operation == "create-slot" && options.iter().all(|flag| matches!(*flag, "--two-phase" | "--failover"))
                && options.len() <= usize::from(options.contains(&"--two-phase")) + usize::from(options.contains(&"--failover"))
            {
                SlotChange::Create { two_phase: options.contains(&"--two-phase"), failover: options.contains(&"--failover") }
            } else {
                return Err("Usage: galaris-backend dbadmin replication create-slot NAME [--two-phase] [--failover] | drop-slot NAME".into());
            };
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let changed = dbadmin::replication::change_slot(&mut connection, name, change).await.map_err(|error| error.to_string())?;
            println!("{{\"changed\":{changed}}}");
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "replication", operation @ ("refresh" | "failover"), name, options @ ..] => {
            use dbadmin::replication::SubscriptionOperation;
            let operation = match (*operation, options) {
                ("refresh", [] | ["--copy-data"]) => SubscriptionOperation::Refresh { copy_data: !options.is_empty() },
                ("failover", [enabled @ ("on" | "off")]) => SubscriptionOperation::Failover(*enabled == "on"),
                _ => return Err("Usage: galaris-backend dbadmin replication refresh NAME [--copy-data] | failover NAME (on|off)".into()),
            };
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let changed = dbadmin::replication::operate(&mut connection, name, operation).await.map_err(|error| error.to_string())?;
            println!("{{\"changed\":{changed}}}");
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "backup", operation @ ("save" | "copy-to" | "copy-from"), args @ ..] => {
            let (schemas, options) = args.split_at(args.iter().position(|argument| argument.starts_with("--")).unwrap_or(args.len()));
            let usage = "Usage: galaris-backend dbadmin backup (save|copy-to|copy-from) [SCHEMA...] [--filters FILE|-] [--transforms FILE|-] [--large-objects]";
            if schemas.is_empty() && !options.contains(&"--large-objects") {
                return Err(usage.into());
            }
            let BackupOptions { filters, transforms, large_objects } = backup_options(options, None, usage)?;
            let mut local = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let schemas: Vec<_> = schemas.iter().map(|name| (*name).to_owned()).collect();
            if *operation == "save" {
                let backup = dbadmin::ddl::Backup::save(&mut local, &schemas, filters, &transforms, large_objects).await.map_err(|error| error.to_string())?;
                serde_json::to_writer(std::io::stdout().lock(), &backup).map_err(|_| "Could not write PostgreSQL backup")?;
                println!();
                return Ok(ExitCode::SUCCESS);
            }
            let url = env::var("DBADMIN_PEER_DATABASE_URL").map_err(|_| "Set DBADMIN_PEER_DATABASE_URL for the other PostgreSQL connection")?;
            let mut peer = PgConnection::connect(&url).await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let (source, destination) = if *operation == "copy-to" { (&mut *local, &mut peer) } else { (&mut peer, &mut *local) };
            let backup = dbadmin::ddl::Backup::save(source, &schemas, filters, &transforms, large_objects).await.map_err(|error| error.to_string())?;
            backup.restore(destination, &Default::default()).await.map_err(|error| error.to_string())?;
            println!("{{\"verdict\":\"copied\"}}");
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "backup", "restore", filename, options @ ..] => {
            let usage = "Usage: galaris-backend dbadmin backup restore FILE|- [--filters FILE|-] [--transforms FILE|-] [--large-objects]";
            let BackupOptions { filters, transforms, large_objects } = backup_options(options, Some(filename), usage)?;
            let backup: dbadmin::ddl::Backup = read_json(filename)?;
            let backup = backup.select(filters, large_objects).map_err(|error| error.to_string())?;
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            backup.restore(&mut connection, &transforms).await.map_err(|error| error.to_string())?;
            println!("{{\"verdict\":\"restored\"}}");
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "sequence", "next", schema, name] => {
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let reserved = dbadmin::driver::postgresql::next_sequence_value(&mut connection, schema, name)
                .await.map_err(|error| error.to_string())?;
            println!("{reserved}");
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", operation @ ("repair-sequences" | "refresh-views"), args @ ..] => {
            let (schemas, options) = args.split_at(args.iter().position(|argument| argument.starts_with("--")).unwrap_or(args.len()));
            let usage = "Usage: galaris-backend dbadmin (repair-sequences|refresh-views) SCHEMA... [--filters FILE|-]";
            if schemas.is_empty() {
                return Err(usage.into());
            }
            let filters = match options {
                [] => dbadmin::ddl::Filters::default(),
                ["--filters", filename] => read_json::<dbadmin::ddl::Filters>(filename)?,
                _ => return Err(usage.into()),
            };
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let schemas: Vec<_> = schemas.iter().map(|name| (*name).to_owned()).collect();
            let changed = if *operation == "repair-sequences" {
                dbadmin::maintenance::repair_sequences(&mut connection, &schemas, &filters).await
            } else {
                dbadmin::maintenance::refresh_views(&mut connection, &schemas, &filters).await
            }.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string(&changed).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "triggers", operation @ ("enable" | "disable"), args @ ..] => {
            let (schemas, options) = args.split_at(args.iter().position(|argument| argument.starts_with("--")).unwrap_or(args.len()));
            let usage = "Usage: galaris-backend dbadmin triggers (enable|disable) SCHEMA... [--filters FILE|-] [--dry-run]";
            if schemas.is_empty() {
                return Err(usage.into());
            }
            let mut filters_file = None;
            let mut dry_run = false;
            let mut options = options.iter().copied();
            while let Some(option) = options.next() {
                match option {
                    "--dry-run" if !dry_run => dry_run = true,
                    "--filters" if filters_file.is_none() => {
                        filters_file = Some(options.next().ok_or(usage)?);
                    }
                    _ => return Err(usage.into()),
                }
            }
            let filters = filters_file.map(read_json::<dbadmin::ddl::Filters>).transpose()?.unwrap_or_default();
            let schemas: Vec<_> = schemas.iter().map(|name| (*name).to_owned()).collect();
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let changes = dbadmin::triggers::set_enabled(&mut connection, &schemas, &filters, *operation == "enable", dry_run)
                .await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string(&changes).map_err(|_| "Could not write PostgreSQL trigger changes")?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "table", operation, schema, name, args @ ..] => {
            use dbadmin::table::{Command, RowTransform, Table, WriteMetadata};
            let table = Table { schema, name, writes: modules::database::WRITES };
            if matches!(*operation, "load" | "copy-from" | "copy-to") {
                let usage = if *operation == "load" {
                    "Usage: galaris-backend dbadmin table load SCHEMA TABLE FILE|- [--row-transform FILE|-] [--metadata FILE|-]"
                } else {
                    "Usage: galaris-backend dbadmin table (copy-from|copy-to) SCHEMA TABLE [FILE|-] [--row-transform FILE|-] [--metadata FILE|-]"
                };
                let (input, options) = match args {
                    [file, rest @ ..] if !matches!(*file, "--row-transform" | "--metadata") => (Some(*file), rest),
                    _ => (None, args),
                };
                if (*operation == "load" && input.is_none()) || options.len() % 2 != 0 {
                    return Err(usage.into());
                }
                let (mut row_transform, mut write_metadata) = (None, None);
                for option in options.chunks_exact(2) {
                    match option {
                        ["--row-transform", file] if row_transform.is_none() => row_transform = Some(*file),
                        ["--metadata", file] if write_metadata.is_none() => write_metadata = Some(*file),
                        _ => return Err(usage.into()),
                    }
                }
                if [input, row_transform, write_metadata].into_iter().filter(|file| *file == Some("-")).count() > 1 {
                    return Err("Only one table input can read standard input".into());
                }
                let transform = row_transform.map(read_json::<RowTransform>).transpose()?;
                let metadata = write_metadata.map(read_json::<WriteMetadata>).transpose()?.unwrap_or_default();
                let inserted = if *operation == "load" {
                    use std::io::{BufRead, BufReader};
                    let filename = input.ok_or(usage)?;
                    let stdin = std::io::stdin();
                    let input: Box<dyn BufRead> = if filename == "-" {
                        Box::new(stdin.lock())
                    } else {
                        let file = std::fs::File::open(filename)
                            .map_err(|error| format!("Could not open NDJSON input: {}", error.kind()))?;
                        Box::new(BufReader::new(file))
                    };
                    let mut connection = pool.acquire().await.map_err(|error| dbadmin::DbAdminError::from(error).to_string())?;
                    let mut reader = if transform.is_some() {
                        // The interactive load must also work with a one-slot pool.
                        Some(PgConnection::connect_with(&pool.connect_options()).await
                            .map_err(|error| dbadmin::DbAdminError::from(error).to_string())?)
                    } else {
                        None
                    };
                    let transform = reader.as_mut().zip(transform.as_ref());
                    table.load(&mut connection, input, transform, &metadata).await
                } else {
                    let selection = input.map(read_json).transpose()?.unwrap_or_default();
                    let url = env::var("DBADMIN_PEER_DATABASE_URL").map_err(|_| "Set DBADMIN_PEER_DATABASE_URL for the other PostgreSQL connection")?;
                    let mut local = pool.acquire().await.map_err(|error| dbadmin::DbAdminError::from(error).to_string())?;
                    let mut peer = PgConnection::connect(&url).await.map_err(|error| dbadmin::DbAdminError::from(error).to_string())?;
                    let (source, target) = if *operation == "copy-to" { (&mut *local, &mut peer) } else { (&mut peer, &mut *local) };
                    table.copy(source, target, selection, transform.as_ref(), &metadata).await
                }.map_err(|error| error.to_string())?;
                println!("{{\"inserted\":{inserted}}}");
                return Ok(ExitCode::SUCCESS);
            }
            if *operation == "select" {
                enum Output<'a> {
                    Array,
                    One,
                    Keyed(&'a [&'a str]),
                    Ndjson,
                }
                let (filename, args) = match args {
                    [file, rest @ ..] if !matches!(*file, "--one" | "--key" | "--ndjson" | "--row-transform") => (Some(*file), rest),
                    _ => (None, args),
                };
                let output = match args {
                    [] => Output::Array,
                    ["--one"] => Output::One,
                    ["--key", columns @ ..] if !columns.is_empty() => Output::Keyed(columns),
                    ["--ndjson"] | ["--ndjson", "--row-transform", _] => Output::Ndjson,
                    _ => return Err("Usage: galaris-backend dbadmin table select SCHEMA TABLE [FILE|-] [--one | --key COLUMN... | --ndjson [--row-transform FILE|-]]".into()),
                };
                let transform: Option<RowTransform> = match args {
                    ["--ndjson", "--row-transform", "-"] if filename == Some("-") => {
                        return Err("Only one table input can read standard input".into());
                    }
                    ["--ndjson", "--row-transform", file] => Some(read_json(file)?),
                    _ => None,
                };
                let selection = filename.map(read_json).transpose()?.unwrap_or_default();
                let mut connection = pool.acquire().await.map_err(|error| dbadmin::DbAdminError::from(error).to_string())?;
                let encoded = match output {
                    Output::Array => {
                        let rows = table.run(&mut connection, Command::Select(selection)).await.map_err(|error| error.to_string())?;
                        serde_json::to_string(&rows)
                    }
                    Output::One => {
                        let row = table.select_one(&mut connection, selection).await.map_err(|error| error.to_string())?;
                        serde_json::to_string(&row)
                    }
                    Output::Keyed(columns) => {
                        let rows = table.select_keyed(&mut connection, selection, columns).await.map_err(|error| error.to_string())?;
                        serde_json::to_string(&rows)
                    }
                    Output::Ndjson => {
                        use std::io::Write as _;
                        let mut output = std::io::stdout().lock();
                        table.select_each(&mut connection, selection, transform.as_ref(), async |row| {
                            let line = serde_json::to_string(&row)
                                .map_err(|_| dbadmin::DbAdminError::Message("Could not encode PostgreSQL table row"))?;
                            writeln!(output, "{line}").and_then(|_| output.flush()).map_err(|error| {
                                dbadmin::DbAdminError::Plan(format!("Could not write PostgreSQL table row: {error}"))
                            })
                        }).await.map_err(|error| error.to_string())?;
                        return Ok(ExitCode::SUCCESS);
                    }
                }.map_err(|error| error.to_string())?;
                println!("{encoded}");
                return Ok(ExitCode::SUCCESS);
            }
            let command = match (*operation, args) {
                (operation @ ("insert" | "update"), [filename, options @ ..]) => {
                    let metadata = match options {
                        [] => Default::default(),
                        ["--metadata", "-"] if *filename == "-" => return Err("Only one table input can read standard input".into()),
                        ["--metadata", file] => read_json(file)?,
                        _ => return Err("Usage: galaris-backend dbadmin table (insert|update) SCHEMA TABLE FILE|- [--metadata FILE|-]".into()),
                    };
                    if operation == "insert" {
                        Command::Insert(read_json(filename)?, metadata)
                    } else {
                        Command::Update(read_json(filename)?, metadata)
                    }
                }
                ("delete", [filename]) => Command::Delete(read_json(filename)?),
                ("truncate", [] | ["--restart-identity"]) => {
                    Command::Truncate { restart_identity: !args.is_empty() }
                }
                _ => return Err("Usage: galaris-backend dbadmin table select SCHEMA TABLE [FILE|-] [--one | --key COLUMN... | --ndjson [--row-transform FILE|-]] | load SCHEMA TABLE FILE|- [--row-transform FILE|-] [--metadata FILE|-] | (copy-from|copy-to) SCHEMA TABLE [FILE|-] [--row-transform FILE|-] [--metadata FILE|-] | (insert|update) SCHEMA TABLE FILE|- [--metadata FILE|-] | delete SCHEMA TABLE FILE|- | truncate SCHEMA TABLE [--restart-identity]".into()),
            };
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let rows = table.run(&mut connection, command).await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string(&rows).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "dataset", "export", schema, table, args @ ..] if !args.is_empty() => {
            let (keys, options) = match args.iter().position(|&arg| arg == "--options") {
                Some(i) if i > 0 && args.len() == i + 2 => {
                    (&args[..i], read_json::<dbadmin::dataset::ExportOptions>(args[i + 1])?)
                }
                Some(_) => return Err("Usage: galaris-backend dbadmin dataset export SCHEMA TABLE KEY... [--options FILE|-]".into()),
                None => (args, dbadmin::dataset::ExportOptions::default()),
            };
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let dataset = dbadmin::dataset::Dataset::export(
                &mut connection, (*schema).into(), (*table).into(), keys.iter().map(|name| (*name).into()).collect(), options,
            ).await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&dataset).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "dataset", operation @ ("diff" | "apply"), filename] => {
            let dataset: dbadmin::dataset::Dataset = read_json(filename)?;
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let summary = dataset.merge(&mut connection, *operation == "apply", modules::database::WRITES).await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string(&summary).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "dataset", "make", filename, options @ ..]
            if matches!(options, [] | ["--output-dir", _]) =>
        {
            let manifest: dbadmin::dataset::sources::ExportManifest = read_json(filename)?;
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let source = manifest.make(&mut connection).await.map_err(|error| error.to_string())?;
            if let ["--output-dir", destination] = options {
                dbadmin::dataset::sources::directory::publish(Path::new(destination), &source).map_err(|error| error.to_string())?;
                println!("{{\"verdict\":\"written\"}}");
            } else {
                println!("{}", serde_json::to_string_pretty(&source).map_err(|error| error.to_string())?);
            }
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "dataset", operation @ ("plan" | "run"), action, filename, scope @ ..]
            if matches!(scope, [] | [_, _]) =>
        {
            let manifest: dbadmin::dataset::sources::Manifest = read_json(filename)?;
            let directory = Path::new(filename).parent().unwrap_or_else(|| Path::new("."));
            let target = match scope {
                [schema, table] => Some((*schema, *table)),
                _ => None,
            };
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let reports = manifest.run(&mut connection, directory, action, target, *operation == "run", modules::database::WRITES)
                .await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string(&reports).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "ddl", "clear", args @ ..] => {
            let usage = "Usage: galaris-backend dbadmin ddl clear SCHEMA... --filters FILE|- [--drop-schemas] [--apply]";
            let (schemas, options) = args.split_at(args.iter().position(|arg| arg.starts_with("--")).unwrap_or(args.len()));
            let mut filters_file = None;
            let mut drop_schemas = false;
            let mut apply = false;
            let mut options = options.iter();
            while let Some(&option) = options.next() {
                match option {
                    "--filters" if filters_file.is_none() => {
                        filters_file = options.next().copied().filter(|arg| !arg.starts_with("--"));
                        if filters_file.is_none() { return Err(usage.into()); }
                    }
                    "--drop-schemas" if !drop_schemas => drop_schemas = true,
                    "--apply" if !apply => apply = true,
                    _ => return Err(usage.into()),
                }
            }
            if schemas.is_empty() { return Err(usage.into()); }
            let filters: dbadmin::ddl::Filters = read_json(filters_file.ok_or(usage)?)?;
            let schemas: Vec<_> = schemas.iter().map(|name| (*name).to_owned()).collect();
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let plan = dbadmin::ddl::clear_catalogue(&mut connection, &schemas, &filters, drop_schemas, apply)
                .await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&plan).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "ddl", "models"] => {
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let ddl = modules::database::active().map_err(|error| error.to_string())?.engine.model_ddl(&mut connection).await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&ddl).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "ddl", "split", filename, destination, options @ ..]
            if matches!(options, [] | ["--update"]) =>
        {
            let ddl: dbadmin::ddl::Ddl = read_json(filename)?;
            let destination = Path::new(destination);
            let verdict = if options.is_empty() {
                ddl.write_directory(destination).map_err(|error| error.to_string())?;
                "written"
            } else {
                ddl.update_directory(destination).map_err(|error| error.to_string())?;
                "updated"
            };
            println!("{{\"verdict\":\"{verdict}\"}}");
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "ddl", "assemble", directory] => {
            let ddl = dbadmin::ddl::Ddl::read_directory(Path::new(directory)).map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&ddl).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "ddl", "filters", filename] => {
            let ddl = read_ddl(filename)?;
            let filters = dbadmin::ddl::Filters::from_snapshot(&ddl);
            println!("{}", serde_json::to_string_pretty(&filters).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "ddl", "positions", filename] => {
            let ddl = read_ddl(filename)?;
            println!("{}", serde_json::to_string_pretty(&ddl.column_positions()).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "ddl", "reorder", filename, positions_file] if !(*filename == "-" && *positions_file == "-") => {
            let mut ddl = read_ddl(filename)?;
            ddl.apply_column_positions(&read_json(positions_file)?);
            println!("{}", serde_json::to_string_pretty(&ddl).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "ddl", "export", args @ ..] => {
            let (schemas, options) = args.split_at(args.iter().position(|argument| argument.starts_with("--")).unwrap_or(args.len()));
            let usage = "Usage: galaris-backend dbadmin ddl export [SCHEMA...] [--filters FILE|-] [--column-positions FILE|-]";
            let mut filters_file = None;
            let mut positions_file = None;
            for pair in options.chunks(2) {
                match pair {
                    ["--filters", filename] if filters_file.is_none() => filters_file = Some(*filename),
                    ["--column-positions", filename] if positions_file.is_none() => positions_file = Some(*filename),
                    _ => return Err(usage.into()),
                }
            }
            if filters_file == Some("-") && positions_file == Some("-") {
                return Err("Only one export option can read standard input".into());
            }
            let filters = filters_file.map(read_json::<dbadmin::ddl::Filters>).transpose()?.unwrap_or_default();
            let positions = positions_file.map(read_json::<dbadmin::ddl::ColumnPositions>).transpose()?;
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let schemas = schemas.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
            let ddl = dbadmin::ddl::export(&mut connection, &schemas, filters, positions.as_ref())
                .await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&ddl).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "ddl", operation @ ("diff" | "apply"), filename, options @ ..] => {
            let options = DdlOptions::parse(filename, options)?;
            let target = read_ddl(filename)?;
            let datasets = options.datasets()?;
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let plan = dbadmin::ddl::reconcile_json(
                &mut connection,
                &target,
                *operation == "apply",
                options.prune,
                datasets,
                modules::database::WRITES,
            ).await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&plan).map_err(|error| error.to_string())?);
            Ok(if plan.blockers.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        ["dbadmin", "migration", operation @ ("inspect" | "rehearse"), name, filename, options @ ..] => {
            let options = DdlOptions::parse(filename, options)?;
            let target = read_ddl(filename)?;
            let datasets = options.datasets()?;
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let plan = dbadmin::ddl::reconcile_migration(
                &mut connection,
                &target,
                options.prune,
                name,
                *operation == "rehearse",
                datasets,
                modules::database::WRITES,
            ).await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&plan).map_err(|error| error.to_string())?);
            Ok(if plan.blockers.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        ["dbadmin", "migration", "test", name, phase, filename] => {
            let phase: dbadmin::ddl::MigrationTestPhase = phase.parse()?;
            let target = read_ddl(filename)?;
            let mut connection = pool.acquire().await.map_err(dbadmin::DbAdminError::from).map_err(|error| error.to_string())?;
            let report = dbadmin::ddl::test_migration(&mut connection, &target, name, phase)
                .await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "verify-online"] => {
            modules::database::active().map_err(|error| error.to_string())?.engine.verify_online(pool).await.map_err(|error| error.to_string())?;
            println!("Installed schema converged (read only)");
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "synchronize", args @ ..] => {
            let mut mode = if settings.is_dev() { "development" } else { "production" };
            let mut dry_run = false;
            let mut args = args.iter();
            while let Some(&arg) = args.next() {
                match arg {
                    "--dry-run" => dry_run = true,
                    "--mode" => mode = match args.next() {
                        Some(&"development") => "development", Some(&"test") => "test", Some(&"production") => "production",
                        _ => return Err("DbAdmin mode must be development, test or production".into()),
                    },
                    _ => return Err("Unknown DbAdmin option".into()),
                }
            }
            let result = modules::database::synchronize(pool, settings, mode, dry_run)
                .await
                .map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string(&result).map_err(|error| error.to_string())?);
            Ok(if result.verdict == "converged" { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        _ => Err(concat!(
            "Usage: galaris-backend dbadmin [synchronize [--dry-run] [--mode MODE]",
            " | ddl models | ddl (filters|positions) FILE|DIRECTORY|- | ddl reorder DDL POSITIONS",
            " | ddl filter FILE|DIRECTORY|- FILTERS|-",
            " | ddl split FILE|- DIRECTORY [--update] | ddl assemble DIRECTORY",
            " | ddl export [SCHEMA...] [--filters FILE|-] [--column-positions FILE|-]",
            " | ddl clear SCHEMA... --filters FILE|- [--drop-schemas] [--apply]",
            " | ddl suggest-renames FILE|-",
            " | ddl compare FILE|- [--prune] [--sql] | ddl (diff|apply) FILE|DIRECTORY|- [--prune] [--datasets ACTION FILE|-]",
            " | migration (inspect|rehearse) NAME FILE|DIRECTORY|- [--prune] [--datasets ACTION FILE|-]",
            " | migration test NAME (utile|before|after|after-dataset) FILE|DIRECTORY|-",
            " | table (select|insert|update|delete|truncate|load|copy-from|copy-to) SCHEMA TABLE [OPTIONS]",
            " | dataset export SCHEMA TABLE KEY... [--options FILE|-] | dataset (diff|apply|make) FILE|-",
            " | dataset (plan|run) ACTION FILE|- [SCHEMA TABLE]",
            " | sequence next SCHEMA NAME | (repair-sequences|refresh-views) SCHEMA... [--filters FILE|-]",
            " | triggers (enable|disable) SCHEMA... [--filters FILE|-] [--dry-run]",
            " | backup (save|copy-to|copy-from) [SCHEMA...] [--filters FILE|-] [--transforms FILE|-] [--large-objects]",
            " | backup restore FILE|- [--filters FILE|-] [--transforms FILE|-] [--large-objects]",
            " | replication (slots|create-slot|drop-slot|refresh|failover)",
            " | roles export ROLE... | roles (diff|apply) FILE|- [--prune]]",
        ).into()),
    }
}

#[derive(Default)]
struct DdlOptions<'a> {
    prune: bool,
    datasets: Option<(dbadmin::dataset::sources::Manifest, &'a Path, &'a str)>,
}

impl<'a> DdlOptions<'a> {
    fn parse(ddl: &str, mut arguments: &[&'a str]) -> Result<Self, String> {
        let mut options = Self::default();
        while !arguments.is_empty() {
            match arguments {
                ["--prune", rest @ ..] if !options.prune => {
                    options.prune = true;
                    arguments = rest;
                }
                ["--datasets", action, filename, rest @ ..] if options.datasets.is_none() => {
                    if ddl == "-" && *filename == "-" {
                        return Err("The DDL and dataset manifest cannot both read standard input".into());
                    }
                    let base = Path::new(*filename)
                        .parent()
                        .unwrap_or_else(|| Path::new("."));
                    options.datasets = Some((read_json(filename)?, base, *action));
                    arguments = rest;
                }
                _ => return Err("Expected [--prune] [--datasets ACTION FILE|-]".into()),
            }
        }
        Ok(options)
    }

    fn datasets(&self) -> Result<Option<dbadmin::dataset::sources::Selection<'_>>, String> {
        self.datasets
            .as_ref()
            .map(|(manifest, base, action)| {
                manifest.select(base, action, None).map_err(|error| error.to_string())
            })
            .transpose()
    }
}

struct BackupOptions {
    filters: dbadmin::ddl::Filters,
    transforms: dbadmin::ddl::BackupTransforms,
    large_objects: bool,
}

fn backup_options(
    options: &[&str],
    archive: Option<&str>,
    usage: &str,
) -> Result<BackupOptions, String> {
    let mut filters = None;
    let mut transforms = None;
    let mut large_objects = false;
    let mut options = options.iter().copied();
    while let Some(option) = options.next() {
        match option {
            "--filters" if filters.is_none() => filters = Some(options.next().ok_or(usage)?),
            "--transforms" if transforms.is_none() => transforms = Some(options.next().ok_or(usage)?),
            "--large-objects" if !large_objects => large_objects = true,
            _ => return Err(usage.into()),
        }
    }
    if [archive, filters, transforms]
        .into_iter()
        .flatten()
        .filter(|file| *file == "-")
        .count()
        > 1
    {
        return Err("Only one backup input can read standard input".into());
    }
    Ok(BackupOptions {
        filters: filters.map(read_json).transpose()?.unwrap_or_default(),
        transforms: transforms.map(read_json).transpose()?.unwrap_or_default(),
        large_objects,
    })
}

fn read_ddl(filename: &str) -> Result<dbadmin::ddl::Ddl, String> {
    let path = Path::new(filename);
    if filename != "-" && path.is_dir() {
        return dbadmin::ddl::Ddl::read_directory(path).map_err(|error| error.to_string());
    }
    read_json(filename)
}

fn read_json<T: serde::de::DeserializeOwned>(filename: &str) -> Result<T, String> {
    let json = if filename == "-" {
        let mut json = String::new();
        std::io::stdin()
            .read_to_string(&mut json)
            .map_err(|_| "Could not read JSON from stdin")?;
        json
    } else {
        std::fs::read_to_string(filename).map_err(|_| "Could not read the JSON file")?
    };
    serde_json::from_str(&json).map_err(|error| {
        format!(
            "Invalid JSON structure at line {}, column {}",
            error.line(),
            error.column()
        )
    })
}

/// Resolve each scheduled action inside the transaction that records its receipt.
fn subscribe_scheduled_events() {
    subscribe_process_events();
    use app::{calendar::trigger_event as calendar, goal::cycle_event as goal};
    use app::orchestration::work::{LaunchError, scheduled_admission as work};
    use app::process::scheduled_admission as process;
    use sqlx::Acquire;

    static SUBSCRIBED: std::sync::Once = std::sync::Once::new();
    SUBSCRIBED.call_once(|| {
        let _ = goal::CYCLES.on(goal::CYCLE_DUE, |event| {
            let _ = event.effect.set(|pool, tx, key, event| Box::pin(async move {
                use goal::{Receipt, Target};
                match &event.target {
                    Target::Process { definition, requester } => {
                        let mut nested = tx.begin().await?;
                        match process::admit(&mut nested, process::Launch {
                            agent: event.agent, definition: *definition, requester: *requester,
                            key: format!("event:goal:{}", event.cycle), automatic: false,
                        }).await {
                            Ok((run, engine)) => {
                                nested.commit().await?;
                                Ok(Receipt::Process(run, engine))
                            }
                            Err(process::Error::Unavailable | process::Error::Unsupported) => {
                                nested.rollback().await?;
                                Ok(Receipt::Unavailable)
                            }
                            Err(process::Error::Storage(error)) => Err(error),
                        }
                    }
                    Target::Work { requester, label, objective, original_demand } => {
                        let draft = work::GoalDraft {
                            cycle: event.cycle,
                            goal: event.goal,
                            agent: event.agent,
                            requester: Some(*requester),
                            label,
                            objective,
                            original_demand: original_demand.as_deref().unwrap_or(objective),
                        };
                        match work::admit_goal(pool, tx, key, draft).await {
                            Ok(id) => Ok(Receipt::Work(id)),
                            Err(LaunchError::Storage(error)) => Err(error),
                            Err(_) => Ok(Receipt::Deferred),
                        }
                    }
                }
            }));
        });
        let _ = calendar::TRIGGERS.on(calendar::TRIGGER_DUE, |event| {
            let _ = event.effect.set(|pool, tx, key, event| Box::pin(async move {
                use calendar::{Receipt, Target};
                let trigger = event.id;
                match &event.target {
                    Target::Process { definition, by_agent } => {
                        match process::admit(tx, process::Launch {
                            agent: event.agent, definition: *definition, requester: None,
                            key: format!("event:calendar:{trigger}"), automatic: *by_agent,
                        }).await {
                            Ok((run, _)) => Receipt::Submitted { work: None, process: Some(run) },
                            Err(process::Error::Storage(error)) => {
                                tracing::warn!(%trigger, %error, "Calendar Process admission could not be committed");
                                Receipt::Failed("process_admission_failed")
                            }
                            Err(process::Error::Unsupported) => {
                                tracing::warn!(%trigger, %definition, "Calendar Process is outside the Rust execution profile");
                                Receipt::Unavailable
                            }
                            Err(process::Error::Unavailable) => Receipt::Unavailable,
                        }
                    }
                    Target::Work { label, instructions, context } => {
                        let draft = work::CalendarDraft {
                            trigger,
                            agent: event.agent,
                            label,
                            instructions,
                            context,
                        };
                        match work::admit_calendar(pool, tx, key, draft).await {
                            Ok(id) => Receipt::Submitted { work: Some(id), process: None },
                            Err(error) => {
                                tracing::warn!(%trigger, kind=?std::mem::discriminant(&error), "Calendar Work was not admitted");
                                Receipt::Failed("work_admission_failed")
                            }
                        }
                    }
                }
            }));
        });
    });
}

fn subscribe_question_events() {
    app::messenger::questions::subscribe();
    app::messenger::questions::DECIDE
        .subscribe(|(state, actor, agent, room, prompt, questions)| {
            use app::inference::decision_router::Sender;
            let actor = match actor {
                questions::Sender::Chat(actor) => Sender::Chat(actor),
                questions::Sender::External { user, message } => Sender::External { user, message },
            };
            Box::pin(app::inference::decision_router::question_reply(
                state, actor, agent, room, prompt, questions,
            ))
        })
        .expect("unique reply decision responder");
    use app::messenger::questions;
    questions::APPROVAL
        .subscribe(|(tx, key, actor, id, approved, remember)| {
            use app::services::authorization_read::{self, Scope};
            let scope = Scope {
                viewer: actor.user.id,
                manage_all: false,
            };
            Box::pin(authorization_read::answer(
                tx, key, scope, actor, id, approved, remember,
            ))
        })
        .expect("unique authorization responder");
    questions::PROCESS_CHOICE
        .subscribe(|(tx, id, agent, user, choice)| {
            Box::pin(app::process::human_requests::answer_decision(
                tx, id, agent, user, choice,
            ))
        })
        .expect("unique activity decision responder");
    fn answer_error(error: app::orchestration::work::LaunchError) -> questions::AnswerError {
        use app::orchestration::work::LaunchError;
        use questions::AnswerError;
        match error {
            LaunchError::Storage(e) => AnswerError::Storage(e),
            LaunchError::Inference(e) => AnswerError::Inference(e),
            LaunchError::Forbidden => AnswerError::Denied,
            LaunchError::Conflict => AnswerError::Conflict,
            _ => AnswerError::Unsupported,
        }
    }
    questions::GOAL_REPLY
        .subscribe(|(tx, id, r)| {
            Box::pin(async move {
                app::goal::mcp::question::answer(
                    r.pool,
                    tx,
                    r.key.ok_or(questions::AnswerError::Unsupported)?,
                    r.target,
                    id,
                    r.message,
                    r.anchor,
                    r.text,
                )
                .await
                .map_err(answer_error)
            })
        })
        .expect("unique referrer answer responder");
    questions::CLARIFIED
        .subscribe(|(tx, q, r)| {
            Box::pin(async move {
                let store = app::inference::store::InferenceStore::new(r.pool.clone());
                app::orchestration::work::native_text::answer_clarification(
                    tx, &store, r.target, r.message, q, r.text, r.key,
                )
                .await
                .map_err(answer_error)
            })
        })
        .expect("unique clarification responder");
    questions::WAITING
        .subscribe(|(tx, q)| {
            Box::pin(async move {
                use app::inference::contracts::InferenceError;
                app::work::questions::wait(tx, q.id, q.work, q.attempt, q.agent, q.user)
                    .await
                    .map_err(|_| InferenceError::Storage)?
                    .then_some(())
                    .ok_or(InferenceError::Forbidden)
            })
        })
        .expect("unique Work question handoff");
    questions::ANSWER
        .subscribe(|(tx, id, agent, user, response)| {
            Box::pin(app::work::questions::answer(tx, id, agent, user, response))
        })
        .expect("unique Work answer handoff");
}

fn subscribe_response_events() {
    use app::messenger::response::{REQUESTS, RESPONSE_REQUESTED, Request};
    use app::conversation::{external_text_admission, response};
    static SUBSCRIBED: std::sync::Once = std::sync::Once::new();
    SUBSCRIBED.call_once(|| {
        subscribe_question_events();
        let _ = app::messenger::process_choices::reminders::PLANNER_ROLE.set(|tx, id, user| {
            Box::pin(app::orchestration::work::native_text::clarification_reminder_role(tx, id, user))
        });
        let _ = REQUESTS.on(RESPONSE_REQUESTED, |event| match event {
            Request::External { handler, .. } => {
                let _ = handler.set(|tx, scope, id| {
                    Box::pin(external_text_admission::admit_observed_text(tx, scope, id))
                });
            }
            Request::Internal { handler, .. } => {
                let _ = handler.set(|tx, pool, key, input| {
                    Box::pin(response::respond(tx, pool, key, input))
                });
            }
        });
    });
}

impl app::connection::catalogue::EmbeddingModel for app::inference::configured_embeddings::ConfiguredEmbedding {
    fn key(&self) -> String { self.key() }
    fn code(&self) -> &str { self.code() }
    fn embed<'a>(
        &'a self, key: Option<&'a core::crypto::Encryption>, texts: Vec<String>,
    ) -> core::events::Reply<'a, Result<Vec<Vec<f32>>, ()>> {
        Box::pin(async move { self.embed(key, texts).await.map_err(|_| ()) })
    }
}

fn bind_connection_sources() {
    use app::connection::catalogue::{EmbeddingModel, SOURCES, Sources};
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        SOURCES.set(Sources {
            services: app::services::connection_source::SOURCE,
            configured_tools: |code, calendar, mail| modules::configured_tools(code, calendar, mail).collect(),
            embedding: |db| Box::pin(async move {
                Ok(app::inference::configured_embeddings::current(db).await?
                    .map(|model| Box::new(model) as Box<dyn EmbeddingModel>))
            }),
            calendar_endpoint: app::calendar::oauth_transport::endpoint,
            calendar_exchange: |url, resource, form| Box::pin(
                app::calendar::oauth_transport::exchange(url, resource, form)
            ),
            shared_files: modules::SHARED_FILES,
            file_protocols: modules::FILE_PROTOCOLS,
            room_aliases: modules::ROOM_ALIASES,
            room_protocol: modules::ROOM_PROTOCOL,
        }).unwrap_or_else(|_| panic!("connection sources already bound"));
    });
}

fn bind_administration() {
    use app::connection::diagnostics as probes;
    use app::services::team_directory::approval::inspection::{TRACE_READERS, TraceReaders};
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        app::services::external_mcp::probe::subscribe();
        probes::CALENDAR.subscribe(|(state, id)| Box::pin(app::calendar::test_saved_connection(state, id)))
            .expect("unique calendar diagnostic");
        probes::FILE_SHARE.subscribe(|(state, id)| Box::pin(app::file_share::test_saved_connection(state, id)))
            .expect("unique file share diagnostic");
        probes::MESSENGER.subscribe(|(state, id)| Box::pin(app::messenger::test_saved_connection(state, id)))
            .expect("unique messenger diagnostic");
        probes::CARDDAV.subscribe(|(state, actor, id)| Box::pin(app::contact::test_carddav(state, actor, id)))
            .expect("unique CardDAV diagnostic");
        probes::MAIL.subscribe(|(state, actor, headers, id, owner)| {
            Box::pin(app::messenger::mail::test_connection(state, actor, headers, id, owner))
        }).expect("unique mail diagnostic");
        probes::CONSOLE.subscribe(|(state, id, values)| {
            Box::pin(app::console::test_saved_connection(state, id, values))
        }).expect("unique console diagnostic");
        app::connection::DENY_PENDING
            .subscribe(|(db, id)| Box::pin(app::services::authorization_read::reconciliation::deny_pending(db, id)))
            .expect("unique connection denial responder");
        app::connection::calendar_oauth::AUTHORIZATION_CHANGED
            .subscribe(|(db, id)| Box::pin(app::calendar::authorization_changed(db, id)))
            .expect("unique calendar authorization responder");
        app::services::RECONCILE_TITLES
            .set(|db, id| Box::pin(app::memory::reconcile_service_root_titles(db, id)))
            .expect("unique service title binding");
        TRACE_READERS.set(TraceReaders {
            round: |db, owner, members, id| Box::pin(app::conversation::inspect_round(db, owner, members, id)),
            voice: |db, owner, members, id| Box::pin(app::voice::inspect_turn(db, owner, members, id)),
        }).unwrap_or_else(|_| panic!("trace readers already bound"));
    });
}

fn subscribe_process_events() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        app::messenger::process_choices::subscribe();
        app::messenger::subscribe_to_process();
        inference_bindings::subscribe_process();
        app::conversation::subscribe_to_process();
        app::document::process_requests::subscribe();
        app::process_runner::subscribe();
        app::lab::process_retention::subscribe();
        app::work::scheduled_status::subscribe_process_links();
        app::process::capabilities::work::ROOM_LINKS.subscribe(|(db, room, anchor)| {
            static TREE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
                app::work::room_tree_sql(app::conversation::activity::ROOM_ROUNDS)
            });
            Box::pin(app::work::scheduled_status::room_links(db, room, anchor, &TREE))
        }).expect("unique room links responder");
        app::file_share::process_requests::subscribe();
        app::services::rest_access::subscribe();
        app::services::process_requests::subscribe();
        app::mcp::process_requests::subscribe();
        bridge::n8n::subscribe();
        app::orchestration::work::scheduled_admission::subscribe();
    });
}

fn bind_messaging_adapters() {
    use app::{messenger::adapters as ports, voice::listeners::matrix as voice};
    use bridge::{mail, one_bot, telegram, whatsapp, matrix};
    use ports::Session;

    voice::LISTEN.subscribe(|(state, scope, account, stop)| {
        Box::pin(matrix::voice::listen(state, scope, account, stop))
    }).expect("unique Matrix listener");
    voice::DIAL.subscribe(|(state, scope, account, stop, room, local, remote, dial, call)| {
        Box::pin(matrix::voice::dial(state, scope, account, stop, room, local, remote, dial, call))
    }).expect("unique Matrix dialer");
    ports::matrix::RECEIVE_CONNECTION.subscribe(|(state, scope)| {
        Box::pin(async move { let _ = matrix::receive_connection(state, scope).await; })
    }).expect("unique matrix receive_connection responder");
    ports::matrix::QUERY.subscribe(|(account, query)| {
        Box::pin(matrix::query(account, query))
    }).expect("unique matrix query responder");
    ports::matrix::DOWNLOAD.subscribe(|(account, content)| {
        Box::pin(matrix::download(account, content))
    }).expect("unique matrix download responder");
    ports::matrix::ADMITTED_ROOM_BINDING.subscribe(|(tx, scope, key, room, sender, bot, direct)| {
        Box::pin(matrix::admitted_room_binding(tx, scope, key, room, sender, bot, direct))
    }).expect("unique matrix admitted_room_binding responder");
    ports::matrix::ADMITTED_BINDING.subscribe(|(tx, scope, key, room, sender, bot)| {
        Box::pin(matrix::admitted_binding(tx, scope, key, room, sender, bot))
    }).expect("unique matrix admitted_binding responder");
    ports::matrix::REPLY_TO_ADMITTED.subscribe(|(state, scope, source, delivery, text, proof)| {
        Box::pin(async move { matrix::reply_to_admitted(state, scope, source, delivery, text, proof).await.ok() })
    }).expect("unique matrix reply_to_admitted responder");
    ports::telegram::RECEIVE_CONNECTION.subscribe(|(state, scope)| {
        Box::pin(async move { let _ = telegram::live::receive_connection(state, scope).await; })
    }).expect("unique telegram receive_connection responder");
    ports::telegram::CHECK_CONNECTION.subscribe(|(state, scope)| {
        Box::pin(async move {  telegram::check_connection(state, scope).await })
    }).expect("unique telegram check_connection responder");
    ports::telegram::OBSERVED_BINDING.subscribe(|(tx, scope, key, row)| {
        Box::pin(async move { telegram::live::observed_binding(tx, scope, key, row).await.map_err(|error| {
            use app::inference::contracts::InferenceError;
            match error {
                telegram::polling::Error::Journal => InferenceError::Storage,
                _ => InferenceError::Forbidden,
            }
        }) })
    }).expect("unique telegram observed_binding responder");
    ports::telegram::ADMITTED_BINDING.subscribe(|(tx, scope, key, room, sender, bot)| {
        Box::pin(async move { telegram::live::admitted_binding(tx, scope, key, room, sender, bot).await.map_err(|_| app::inference::contracts::InferenceError::Forbidden) })
    }).expect("unique telegram admitted_binding responder");
    ports::telegram::REPLY_TO_ADMITTED.subscribe(|(state, scope, source, delivery, text, proof)| {
        Box::pin(async move { telegram::live::reply_to_admitted(state, scope, source, delivery, text, Some(proof)).await.ok() })
    }).expect("unique telegram reply_to_admitted responder");
    ports::telegram::VERIFY_ARCHIVE.subscribe(|(state, scope)| {
        Box::pin(async move { telegram::live::archive::verify_archive(state, scope).await.map(|proof| Box::new(proof) as ports::telegram::Proof) })
    }).expect("unique telegram verify_archive responder");
    ports::telegram::DOWNLOAD.subscribe(|(state, scope, id, limit)| {
        Box::pin(async move { telegram::live::archive::download(state, scope, id, limit).await.map(|(proof, body)| (Box::new(proof) as ports::telegram::Proof, body)) })
    }).expect("unique telegram download responder");
    ports::telegram::CURRENT_MANY.subscribe(|(db, agent, key, proofs)| {
        Box::pin(async move {
            telegram::live::archive::VerifiedArchive::current_many(db, agent, key, proofs).await
         })
    }).expect("unique telegram current_many responder");
    ports::whatsapp::ADMITTED_BINDING.subscribe(|(tx, scope, key, room, sender, bot)| {
        Box::pin(whatsapp::admitted_binding(tx, scope, key, room, sender, bot))
    }).expect("unique whatsapp admitted_binding responder");
    ports::whatsapp::REPLY_TO_ADMITTED.subscribe(|(state, scope, source, delivery, text, proof)| {
        Box::pin(async move { whatsapp::reply_to_admitted(state, scope, source, delivery, text, proof).await.ok() })
    }).expect("unique whatsapp reply_to_admitted responder");
    ports::whatsapp::VERIFY_ARCHIVE.subscribe(|(state, scope)| {
        Box::pin(async move { whatsapp::archive::verify_archive(state, scope).await.map(|proof| Box::new(proof) as ports::whatsapp::Proof) })
    }).expect("unique whatsapp verify_archive responder");
    ports::whatsapp::DOWNLOAD.subscribe(|(state, scope, id, limit)| {
        Box::pin(async move { whatsapp::archive::download(state, scope, id, limit).await.map(|(proof, body)| (Box::new(proof) as ports::whatsapp::Proof, body)) })
    }).expect("unique whatsapp download responder");
    ports::whatsapp::CURRENT_MANY.subscribe(|(db, agent, key, proofs)| {
        Box::pin(async move {
            whatsapp::archive::VerifiedArchive::current_many(db, agent, key, proofs).await
         })
    }).expect("unique whatsapp current_many responder");
    ports::whatsapp::CURRENT_NUMBER.subscribe(|(db, scope, key, proof)| {
        Box::pin(async move { whatsapp::archive::VerifiedArchive::current_number(proof, db, scope, key).await })
    }).expect("unique whatsapp current_number responder");
    ports::one_bot::ADMITTED_BINDING.subscribe(|(tx, scope, key, room, sender, bot, direct)| {
        Box::pin(one_bot::admitted_binding(tx, scope, key, room, sender, bot, direct))
    }).expect("unique one_bot admitted_binding responder");
    ports::one_bot::REPLY_TO_ADMITTED.subscribe(|(state, scope, source, delivery, text, proof)| {
        Box::pin(async move { one_bot::reply_to_admitted(state, scope, source, delivery, text, proof).await.ok() })
    }).expect("unique one_bot reply_to_admitted responder");
    ports::one_bot::REPLY.subscribe(|(state, scope, source, delivery, text, proof)| {
        Box::pin(async move { one_bot::reply(state, scope, source, delivery, text, proof).await.ok() })
    }).expect("unique one_bot reply responder");
    ports::one_bot::PROOF.subscribe(|(tx, scope, key, platform, anchor)| {
        Box::pin(one_bot::proof(tx, scope, key, platform, anchor))
    }).expect("unique one_bot proof responder");
    ports::one_bot::DIRECTORY_WITH_PROOF.subscribe(|(state, scope, query)| {
        Box::pin(async move { one_bot::directory_with_proof(state, scope, query).await.map(|(proof, entries)| (Box::new(proof) as Box<dyn Session>, entries)) })
    }).expect("unique one_bot directory_with_proof responder");
    ports::one_bot::DIRECTORY.subscribe(|(state, scope, query)| {
        Box::pin(one_bot::directory(state, scope, query))
    }).expect("unique one_bot directory responder");
    ports::one_bot::DOWNLOAD.subscribe(|(state, scope, identity, id, limit)| {
        Box::pin(async move { one_bot::download(state, scope, identity, id, limit).await.map(|(proof, file)| (Box::new(proof) as Box<dyn Session>, file)) })
    }).expect("unique one_bot download responder");
    mail::agent::subscribe_approvals();
    ports::mail::ANSWER_APPROVAL.subscribe(|(state, actor, headers, agent, id, claim, option)| {
        Box::pin(mail::answer_approval(state, actor, headers, agent, id, claim.token, &claim.metadata, option))
    }).expect("unique mail approval responder");
    ports::mail::CHECK_CONNECTION.subscribe(|(state, scope)| {
        Box::pin(async move {  mail::check_connection(state, scope).await })
    }).expect("unique mail check_connection responder");
    ports::mail::TEST_PERSONAL.subscribe(|(state, id, user)| Box::pin(mail::test_personal(state, id, user)))
        .expect("unique personal mail test responder");
    ports::mail::TEST_SAVED_CONNECTION.subscribe(|(state, actor, headers, id)| {
        Box::pin(mail::test_saved_connection(state, actor, headers, id))
    }).expect("unique agent mail test responder");
    ports::mail::HANDLERS.set(ports::mail::Handlers {
        browser_message: mail::browser_message,
        connection_test: mail::connection_test,
        mailbox_list: mail::mailbox_list,
        journal_status: mail::journal_status,
        operations_list: mail::operations_list,
        inbound_list: mail::inbound_list,
        inbound_detail: mail::inbound_detail,
        outbound_list: mail::outbound_list,
        outbound_agents: mail::outbound_agents,
        outbound_detail: mail::outbound_detail,
        approval_users: mail::approval_users,
        approve_delivery: mail::approve_delivery,
        reject_delivery: mail::reject_delivery,
        account_list: mail::account_list,
        preferences: mail::preferences,
        activity: mail::activity,
        folders_change: mail::folders_change,
        mailbox: mail::mailbox,
        attachment_download: mail::attachment_download,
        submit_message: mail::submit_message,
        draft_list: mail::draft_list,
        draft_detail: mail::draft_detail,
        admit_message: mail::admit_message,
        serve_scheduled: |state, stop| Box::pin(mail::serve_scheduled(state, stop)),
        serve_inboxes: |state, stop| Box::pin(mail::serve_inboxes(state, stop)),
        serve_approval_notifications: |pool, stop| Box::pin(mail::serve_approval_notifications(pool, stop)),
    }).unwrap_or_else(|_| panic!("mail handlers already bound"));
    ports::ROUTES.set(ports::Routes {
        archive_identity: one_bot::archive_identity,
        global_webhook: whatsapp::global_webhook,
        service_webhook: whatsapp::service_webhook,
        reverse_socket: one_bot::reverse_socket,
    }).unwrap_or_else(|_| panic!("messaging routes already bound"));
}

#[cfg(test)]
use app::work::control_wakeup as browser_control_wakeup;

impl app::browser::ports::Control for app::work::Control {
    fn changed(&mut self) -> core::events::Reply<'_, ()> {
        Box::pin(self.changed())
    }
}

fn bind_browser_adapters() {
    use app::{browser::{BrowserError, ports}, file_share::managed, messenger::requests, work};
    ports::SUBSCRIBE.set(|pool, id| Box::new(work::Control::subscribe(pool, id)))
        .expect("Browser controls already bound");
    ports::ACTIVE.subscribe(|(pool, owners)| Box::pin(work::active_browser_owners(pool, owners)))
        .expect("Browser owners already bound");
    ports::LANGUAGE.subscribe(|(db, id)| Box::pin(work::browser_search_language(db, id)))
        .expect("Browser search language already bound");
    ports::DECISIONS.subscribe(|(tx, agent, manager, keys)| {
        Box::pin(requests::decisions(tx, agent, manager, keys))
    }).expect("Browser decisions already bound");
    ports::ASK.subscribe(|(tx, permission)| {
        Box::pin(requests::request_permission(tx, requests::Request {
            agent: permission.agent,
            manager: permission.manager,
            key: permission.key,
            language: permission.language,
            question: permission.question,
            always: permission.always,
        }))
    }).expect("Browser permission requests already bound");
    ports::STORE_CAPTURE.subscribe(|(tx, capture)| Box::pin(async move {
        let root = core::storage::configured_file_root().ok_or(BrowserError::Storage)?;
        managed::create(tx, &root, managed::Create {
            id: capture.id,
            agent_id: capture.agent_id,
            name: capture.name,
            media_type: capture.media_type,
            content: capture.content,
        }).await.map_err(|_| BrowserError::Storage)
    })).expect("Browser capture storage already bound");
}

impl From<app::browser::BrowserError> for app::inference::contracts::InferenceError {
    fn from(error: app::browser::BrowserError) -> Self {
        use app::browser::BrowserError;
        match error {
            BrowserError::InvalidRequest(detail) => Self::InvalidRequest(detail),
            BrowserError::Forbidden => Self::Forbidden,
            BrowserError::Unavailable(detail) => Self::Unavailable(detail),
            BrowserError::Protocol(detail) => Self::Protocol(detail),
            BrowserError::Storage => Self::Storage,
        }
    }
}

#[cfg(target_os = "linux")]
fn bind_pdf_reader() {
    use app::{file_share::pdf_reader, image::pdf};

    fn translate(error: pdf::Error) -> pdf_reader::Error {
        match error {
            pdf::Error::InvalidPdf => pdf_reader::Error::InvalidPdf,
            _ => pdf_reader::Error::Unavailable,
        }
    }

    pdf_reader::COUNT.subscribe(|bytes| Box::pin(async move {
        pdf::page_count(bytes).await.map_err(translate)
    })).expect("PDF page counter already bound");
    pdf_reader::EXTRACT.subscribe(|(bytes, cancel)| Box::pin(async move {
        pdf::extract_text(bytes, cancel).await.map_err(translate)
    })).expect("PDF text extractor already bound");
}

fn bind_project_and_repository_events() {
    use app::{orchestration::work, project::work as project};

    project::LAUNCH.subscribe(|(db, launch)| Box::pin(work::enqueue_project_work(db, launch)))
        .expect("project Work launch already bound");
    project::ATTACH.subscribe(|(db, scope, id)| Box::pin(work::attach_project(
        db, scope.user, scope.agent, scope.task, id, scope.allowed, scope.global,
    ))).expect("project Work attachment already bound");
    project::REPORT.subscribe(|(db, scope)| Box::pin(work::project_report(
        db, scope.user, scope.agent, scope.task, scope.allowed, scope.global,
    ))).expect("project Work report already bound");
    project::AUTHORIZE_REPORT.subscribe(|(db, agent, task, ids)| {
        Box::pin(work::authorize_project_report(db, agent, task, ids))
    }).expect("project Work report authorization already bound");

    app::code::presentation::CURRENT_FOR_DISPLAY.subscribe(|(tx, round, room, user)| {
        Box::pin(app::conversation::current_for_display(tx, round, room, user))
    }).expect("repository display authorization already bound");
    app::conversation::LOCK_TOPIC.subscribe(|(tx, topic)| {
        Box::pin(app::topic::lock_existing(tx, topic))
    }).expect("conversation topic lock already bound");
}
