mod app;
mod installation_assistant;
mod bridge;
mod core;
mod modules;

use std::{env, error::Error, io::Read, net::Ipv4Addr, path::Path, process::ExitCode, sync::Arc};

use sqlx::{Connection, PgConnection, PgPool};
use tokio::{net::TcpListener, signal};
use tokio_util::sync::CancellationToken;

use crate::core::{
    authorize, database, dbadmin, health,
    http::{AppState, coexist_limit::CoexistRateLimit},
    params::{self, crypto::Encryption},
    settings::Settings,
    user, websocket,
};

#[tokio::main]
async fn main() -> Result<ExitCode, Box<dyn Error>> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    if let [command, directory, project] = arguments.as_slice()
        && command == "backup-validate-installation"
    {
        core::backup_validation::validate(directory, project)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let [command, backup @ ..] = arguments.as_slice()
        && command == "backup"
    {
        dbadmin::backup::run(backup)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(result) = dbadmin::volume::command(&arguments).await {
        result?;
        return Ok(ExitCode::SUCCESS);
    }
    if arguments == ["validate-standalone-compose"] {
        core::storage::validate_standalone_compose(read_json("-")?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let [command, identity] = arguments.as_slice()
        && matches!(command.as_str(), "storage-compose" | "storage-compose-standalone")
    {
        let compose = read_json("-")?;
        let overlay = if command == "storage-compose-standalone" {
            core::storage::standalone_storage_overlay(&compose, identity)?
        } else {
            core::storage::storage_overlay(&compose, identity)?
        };
        // Compose interpolates even quoted values, including literal dollars in bind paths.
        println!("{}", overlay.to_string().replace('$', "$$"));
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
    tracing_subscriber::fmt()
        .with_max_level(settings.log_level)
        .with_writer(std::io::stderr)
        .init();

    let pool = database::pool(&settings.database);
    if arguments == ["serve-pilot"] {
        return serve_pilot(pool, &settings).await;
    }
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
    let rate_limit = CoexistRateLimit::load(&pool, &settings).await?;
    let (runtime, runtime_monitor) = health::Runtime::start(shutdown.clone());
    let rate_refresh = tokio::spawn(rate_limit.clone().refresh(pool.clone(), shutdown.clone()));
    runtime.watch("http_rate_refresh", true, &rate_refresh);
    let (memory_storage, memory_cleanup) =
        storage_routes(&pool, &settings, &runtime, StorageMode::Standalone).await?;
    // Internal chat has no remote listener to redeliver interrupted admissions.
    let recovered = app::messenger::native_input::reconcile_internal_admissions(&pool).await?;
    if recovered > 0 {
        tracing::info!(recovered, "Recovered internal chat admissions");
    }
    let maintenance_pool = pool.clone();
    let session_retention = runtime.supervise("session_retention", false, move |shutdown| {
        user::serve_session_retention(maintenance_pool.clone(), shutdown)
    });
    let desktop_pool = pool.clone();
    let desktop_retention = runtime.supervise("chat_desktop_expiry", false, move |shutdown| {
        app::chat::desktop_screen::serve_expiry(desktop_pool.clone(), shutdown)
    });
    let maintenance = standalone_maintenance(&runtime, &pool);
    let rest_pool = pool.clone();
    let rest_key = encryption.clone();
    let rest_activities = runtime.supervise("process_rest_recovery", false, move |shutdown| {
        app::process::rest_activities::serve(rest_pool.clone(), shutdown, rest_key.clone())
    });
    let incident_retention = tokio::spawn(app::incident::serve_retention(
        pool.clone(),
        shutdown.clone(),
    ));
    let data_revisions = tokio::spawn(app::document::data_lifecycle::serve(
        pool.clone(),
        shutdown.clone(),
    ));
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
        app::llm::contact::serve(contact_pool.clone(), contact_key.clone(), shutdown)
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
    let worker = tokio::spawn(app::llm::worker::serve(
        pool.clone(), encryption.clone(), shutdown.clone(),
    ));
    let claude_worker = encryption.clone().map(|encryption| {
        tokio::spawn(app::conversation::execution::serve_claude_deep(
            pool.clone(),
            encryption,
            shutdown.clone(),
        ))
    });
    let deep_pool = pool.clone();
    let deep_key = encryption.clone();
    let external_deep = runtime.supervise("external_deep_worker", true, move |shutdown| {
        app::conversation::execution::serve_external_deep(deep_pool.clone(), deep_key.clone(), shutdown)
    });
    let admission_pool = pool.clone();
    let admission_key = encryption.clone();
    let admissions = runtime.supervise("work_admissions", true, move |shutdown| {
        app::work::native_text::serve_initial(
            admission_pool.clone(),
            admission_key.clone(),
            shutdown,
        )
    });
    let recovery_pool = pool.clone();
    let recovery_key = encryption.clone();
    let recovery = runtime.supervise("work_legacy_recovery", true, move |shutdown| {
        app::work::legacy_recovery::serve(recovery_pool.clone(), recovery_key.clone(), shutdown)
    });
    let dispatch_pool = pool.clone();
    let dispatch_key = encryption.clone();
    let dispatch = runtime.supervise("work_legacy_dispatch", true, move |shutdown| {
        app::work::legacy_dispatch::serve(dispatch_pool.clone(), dispatch_key.clone(), shutdown)
    });
    let work_worker = tokio::spawn(app::work::native_text::serve(
        pool.clone(),
        encryption.clone(),
        shutdown.clone(),
    ));
    let goal_manual_worker = encryption.clone().map(|encryption| {
        let goal_pool = pool.clone();
        runtime.supervise("goal_manual_runs", true, move |shutdown| {
            app::goal::serve_manual_runs(goal_pool.clone(), encryption.clone(), shutdown)
        })
    });
    let work_notifications = tokio::spawn(app::conversation::work_notifications::serve(
        pool.clone(),
        shutdown.clone(),
    ));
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
    let editor_sessions = tokio::spawn(app::code::serve(state.clone()));
    runtime.watch("editor_sessions", false, &editor_sessions);
    let pricing_worker = tokio::spawn(app::llm::provider_pricing::serve(state.clone()));
    // Lab's sequential generators borrow their per-case accounting across
    // awaits. Keep that task on the server thread while Tokio drives HTTP.
    let local = tokio::task::LocalSet::new();
    let lab_operations = state.encryption.as_ref().map(|_| {
        let task = local.spawn_local(app::lab::operations::serve(state.clone(), shutdown.clone()));
        runtime.watch("lab_operations", true, &task);
        task
    });
    let lab_worker = state.encryption.as_ref().map(|_| {
        let task = local.spawn_local(app::lab::worker::serve(state.clone(), shutdown.clone()));
        runtime.watch("lab_evaluations", true, &task);
        task
    });
    let calendar_dispatch = state.encryption.clone().map(|key| tokio::spawn(
        app::calendar::serve_dispatch(pool.clone(),key,shutdown.clone())
    ));
    let calendar_sync = state.encryption.clone().map(|key| tokio::spawn(
        app::calendar::serve_sync(pool.clone(),key,shutdown.clone())
    ));
    let process_worker = tokio::spawn(app::process::scheduled_worker::serve_with_key(
        pool.clone(),
        shutdown.clone(),
        state.encryption.clone(),
    ));
    let external_process_worker = tokio::spawn(app::process::external_worker::serve(
        state.clone(),
        settings.app_host.clone(),
    ));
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
        user::routes()
            .merge(account_routes())
            .merge(authorize::routes())
            .merge(core::team::user_routes(project_team_access))
            .merge(app::llm::budget_router::routes())
            .merge(app::llm::provider_router::chatgpt_routes())
            .merge(params::routes())
            .merge(app::agent::management_read::routes())
            .merge(app::agent::openai::routes())
            .merge(app::work::native_text::openai::routes()
                .layer(axum::Extension(bridge::n8n::EXECUTION_LOOKUP)))
            .merge(app::agent::avatar::routes())
            .merge(app::agent::preparation::routes(
                app::harnesses::driver_catalogue,
            ))
            .merge(agent_write_routes())
            .merge(app::agent::team_membership::routes(
                app::document::project_agent_team_access,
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
            .merge(app::connection::routes())
            .merge(app::connection::metadata_routes(settings.app_host.clone()))
            .merge(app::contact::routes())
            .merge(app::console::routes())
            .merge(app::file_share::routes())
            .merge(app::code::routes())
            .merge(app::code::launch_routes(settings.app_host.clone(), settings.is_dev()))
            .merge(app::calendar::routes())
            .merge(app::dashboard::routes())
            .merge(app::process::routes())
            .merge(process_discovery(&settings))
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
            .merge(bridge::whatsapp::routes())
            .merge(app::plugin::routes())
            .merge(app::skill::routes())
            .merge(app::topic::routes(!memory_cleanup.is_empty()))
            .merge(app::project::routes())
            .merge(app::voice::history_routes())
            .merge(app::work::native_router::routes())
            .merge(app::llm::call_router::routes())
            .merge(app::llm::run_usage::routes())
            .merge(app::llm::call_router::control_routes())
            .merge(app::llm::inference_router::routes())
            .merge(app::llm::decision_router::routes())
            .merge(app::llm::embedding_router::routes())
            .merge(app::llm::provider_router::routes())
            .merge(app::llm::profile_admin::routes())
            .merge(app::llm::personal_preferences::routes())
            .merge(app::llm::personal_audio::routes())
            .merge(app::multimedia::router::routes())
            .merge(app::llm::embedded_anthropic::routes())
            .merge(bridge::mail::routes())
            .merge(bridge::n8n::routes(settings.app_host.clone()))
            .layer(installation_assistant::OBSERVER)
            .with_state(state.clone()),
    );
    let app = core::http::openapi::attach(app, &settings.app_name, app::lab::PUBLIC_ALIASES).await?;
    let app = app.route_layer(axum::middleware::from_fn_with_state(
        rate_limit,
        CoexistRateLimit::enforce,
    ));
    let (app, realtime) = websocket::attach(app, state, &settings.app_host, &app::realtime::POLICIES);
    let chat_push_dispatch = if let Some(worker) = chat_push {
        app::chat::set_native_push_sockets(realtime.clone())?;
        let handle = tokio::spawn(worker.serve(realtime.clone(), shutdown.clone()));
        runtime.watch("chat_web_push", false, &handle);
        Some(handle)
    } else {
        None
    };

    let signal_shutdown = shutdown.clone();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = signal::ctrl_c() => {},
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

fn agent_write_routes() -> axum::Router<AppState> {
    app::agent::creation::routes(
        app::agent::creation::Initializers {
            skills: |db, id| {
                Box::pin(async move {
                    app::skill::initialize_agent_assignments(db, id)
                        .await
                        .map_err(Into::into)
                })
            },
            retrospective: |tx, actor, id, headers| {
                Box::pin(app::goal::ensure_weekly_retrospective(tx, actor, id, headers))
            },
            document: app::document::initialize_agent_document_access,
            services: |db, id| Box::pin(app::services::initialize_agent_connections(db, id)),
            agent_team: app::document::project_agent_team_access,
        },
    )
    .merge(app::agent::edit::routes(app::agent::edit::Projections {
        lock_skills: |db| Box::pin(app::skill::lock_agent_assignment_catalogue(db)),
        refresh_skills: |db, id| Box::pin(app::skill::initialize_agent_assignments(db, id)),
        manager_transfer: app::document::project_agent_manager_transfer,
        agent_team: app::document::project_agent_team_access,
    }))
    .merge(app::agent::archive::routes(app::agent::archive::Projections {
        lock_skills: |db| Box::pin(app::skill::lock_agent_assignment_catalogue(db)),
        deactivate_owned_skills: |db, id| {
            Box::pin(app::skill::deactivate_owned_assignments(db, id))
        },
        document: app::document::project_agent_archive,
    }))
}

fn process_discovery(settings: &Settings) -> axum::Router<AppState> {
    app::process::external_discovery::routes(
        vec![app::process::external_discovery::DefinitionDiscovery {
            service_code: bridge::n8n::SERVICE_CODE,
            discover: bridge::n8n::discover_definitions,
        }],
        settings.app_host.clone(),
    )
}

fn account_routes() -> axum::Router<AppState> {
    user::account_routes(user::AccountHooks {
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
        supervise(runtime, pool, "llm_trace_retention", app::llm::trace_retention::serve),
        supervise(runtime, pool, "llm_running_call_reconciliation", app::llm::call_reconciliation::serve),
        supervise(runtime, pool, "process_human_requests", app::process::human_requests::serve),
        supervise(
            runtime,
            pool,
            "process_notifications",
            app::conversation::process_notifications::serve,
        ),
        supervise(runtime, pool, "goal_weekly_retrospectives", app::goal::serve_weekly_retrospectives),
        supervise(runtime, pool, "dream", app::dream::serve),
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
            app::llm::event_retention::serve,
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
            bridge::mail::serve_approval_notifications,
        ),
        supervise(
            runtime,
            pool,
            "runtime_progress",
            app::progress_metrics::serve,
        ),
        supervise(
            runtime,
            pool,
            "database_storage",
            app::progress_metrics::serve_storage,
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

#[derive(Clone, Copy)]
enum StorageMode {
    Standalone,
    Coexist,
}

async fn storage_routes(
    pool: &PgPool,
    settings: &Settings,
    runtime: &health::Runtime,
    mode: StorageMode,
) -> Result<(axum::Router<AppState>, Vec<tokio::task::JoinHandle<()>>), &'static str> {
    let memory = match mode {
        StorageMode::Standalone => app::memory::routes(),
        StorageMode::Coexist => app::memory::coexist_routes(),
    };
    #[cfg(target_os = "linux")]
    if let Some(legacy) = settings.memory_cleanup_root.clone() {
        let roots = app::memory::CleanupRoots::open(pool, legacy).await?;
        let routes = memory
            .layer(axum::Extension(roots.clone()))
            .merge(app::contact::forget_routes(roots.clone()));
        let mut workers = Vec::new();
        // Python owns document cleanup during coexistence.
        if matches!(mode, StorageMode::Standalone) {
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
        }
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

// Nginx and Vite select the qualified HTTP routes. During coexistence the
// inference worker is limited to direct Rust calls. Python still owns Socket.IO.
async fn serve_pilot(pool: PgPool, settings: &Settings) -> Result<ExitCode, Box<dyn Error>> {
    let encryption = Arc::new(Encryption::from_master_key(
        settings.encryption_master_key.as_deref().filter(|key| !key.is_empty()),
        false,
    )?);
    params::auth_key(&pool, &encryption).await?;
    let rate_limit = CoexistRateLimit::load(&pool, settings).await?;
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 8000)).await?;
    let mut stop = signal::unix::signal(signal::unix::SignalKind::terminate())?;
    let shutdown = CancellationToken::new();
    let (runtime, monitor) = health::Runtime::start(shutdown.clone());
    let (memory_storage, memory_cleanup) =
        storage_routes(&pool, settings, &runtime, StorageMode::Coexist).await?;
    let rate_refresh = tokio::spawn(rate_limit.clone().refresh(pool.clone(), shutdown.clone()));
    let direct_calls = tokio::spawn(app::llm::worker::serve_pilot(
        pool.clone(), encryption.clone(), shutdown.clone(),
    ));
    runtime.watch("llm_inference_worker", true, &direct_calls);
    let app = health::coexist::routes(pool.clone(), runtime)?.merge(
        app::dashboard::routes()
            .merge(app::contact::routes())
            .merge(app::harnesses::coexist_routes())
            .merge(app::calendar::routes())
            .merge(app::code::coexist_routes())
            .merge(app::code::launch_routes(settings.app_host.clone(), settings.is_dev()))
            .merge(app::connection::coexist_routes(settings.app_host.clone()))
            .merge(app::console::routes())
            .merge(app::file_share::coexist_routes())
            .merge(app::goal::coexist_routes())
            .merge(app::multimedia::router::coexist_routes())
            .merge(app::services::coexist_routes())
            .merge(app::skill::coexist_routes())
            .merge(app::plugin::coexist_routes())
            .merge(app::voice::history_routes())
            .merge(app::work::native_router::coexist_routes())
            .merge(bridge::mail::coexist_routes())
            .merge(app::document::coexist_routes())
            .merge(app::process::coexist_routes())
            .merge(process_discovery(settings))
            .merge(app::dataset::coexist_routes())
            .merge(app::lab::coexist_routes())
            .merge(app::mcp::tokens::routes())
            .merge(app::agent::preparation::routes(app::harnesses::driver_catalogue))
            .merge(app::agent::management_read::routes())
            .merge(app::agent::openai::routes())
            .merge(app::agent::team_membership::routes(
                app::document::project_agent_team_access,
            ))
            .merge(app::agent::avatar::routes())
            .merge(agent_write_routes())
            .merge(params::read_routes())
            .merge(app::chat::profile_routes())
            .merge(app::chat::history_router::coexist_routes())
            .merge(app::chat::read_marker_router::routes())
            .merge(app::chat::room_list_router::participant_routes())
            .merge(app::chat::push_coexist_routes())
            .merge(app::chat::speech_status_routes())
            .merge(app::chat::message_router::draft_routes())
            .merge(app::chat::inbox_routes())
            .merge(app::topic::routes(!memory_cleanup.is_empty()))
            .merge(app::project::routes())
            .merge(user::routes())
            .merge(account_routes().layer(installation_assistant::OBSERVER))
            .merge(authorize::routes().layer(installation_assistant::OBSERVER))
            .merge(core::team::user_routes(project_team_access))
            .merge(app::llm::budget_router::routes())
            .merge(app::llm::call_router::routes())
            .merge(app::llm::run_usage::routes())
            .merge(app::llm::personal_preferences::routes())
            .merge(app::llm::provider_router::chatgpt_routes())
            .merge(app::llm::call_router::pilot_control_routes())
            .merge(app::llm::profile_admin::routes().layer(axum::Extension(
                app::llm::profile_admin::OnVectorChange(
                    |db| Box::pin(app::memory::enqueue_embedding_reconciliation(db)),
                ),
            )))
            .merge(app::llm::provider_router::routes())
            .merge(app::llm::inference_router::pilot_protocol_routes())
            .merge(app::llm::inference_router::lifecycle_routes::<true>())
            .merge(app::llm::decision_router::routes())
            .merge(app::llm::personal_audio::routes())
            .merge(app::llm::embedding_router::routes())
            .merge(app::incident::routes())
            .merge(memory_storage.layer(axum::Extension(
                app::documentation::Snapshots::new(settings.is_dev()),
            )))
            .merge(app::onboarding::routes())
            .merge(app::browser::routes())
            .merge(app::conversation::routes())
            .merge(app::dream::routes())
            .merge(app::messenger::routes())
            .merge(bridge::whatsapp::routes())
            .merge(bridge::n8n::routes(settings.app_host.clone()))
            .with_state(AppState {
                pool: pool.clone(),
                encryption: Some(encryption),
                secure_cookies: settings.app_host.to_ascii_lowercase().starts_with("https://"),
                shutdown: shutdown.clone(),
            }),
    )
    .route_layer(axum::middleware::from_fn_with_state(
        rate_limit,
        CoexistRateLimit::enforce,
    ));
    let signal_shutdown = shutdown.clone();
    let outcome = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        tokio::select! {
            _ = signal::ctrl_c() => {},
            _ = stop.recv() => {},
        }
        signal_shutdown.cancel();
    })
    .await;
    shutdown.cancel();
    monitor.await?;
    rate_refresh.await?;
    direct_calls.await?;
    for worker in memory_cleanup {
        worker.await?;
    }
    pool.close().await;
    outcome?;
    Ok(ExitCode::SUCCESS)
}

async fn command(
    pool: &PgPool,
    settings: &Settings,
    arguments: &[String],
) -> Result<ExitCode, String> {
    match arguments.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["code-editor", "update"] => Ok(app::console::update_editors(pool, settings).await),
        ["dbadmin", "verify-internal-secrets"] => {
            dbadmin::internal_secrets::verify(pool, settings).await.map_err(|error| error.to_string())?;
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
            let table = Table { schema, name };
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
            let summary = dataset.merge(&mut connection, *operation == "apply").await.map_err(|error| error.to_string())?;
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
            let reports = manifest.run(&mut connection, directory, action, target, *operation == "run")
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
            let ddl = dbadmin::model_ddl(&mut connection).await.map_err(|error| error.to_string())?;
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
        ["dbadmin", "status"] | ["dbadmin", "status", "--latest"] => {
            let latest = dbadmin::latest_summary(pool).await.map_err(|error| error.to_string())?;
            println!("{}", latest.as_deref().unwrap_or("null"));
            if latest.is_none() {
                eprintln!("No DbAdmin run has been persisted yet");
                return Ok(ExitCode::FAILURE);
            }
            Ok(ExitCode::SUCCESS)
        }
        ["dbadmin", "synchronize", args @ ..] => {
            let mut mode = if settings.is_dev() { "development" } else { "production" };
            let mut dry_run = false;
            let mut python_coexist = false;
            let mut args = args.iter();
            while let Some(&arg) = args.next() {
                match arg {
                    "--dry-run" => dry_run = true,
                    "--python-coexist" => python_coexist = true,
                    "--mode" => mode = match args.next() {
                        Some(&"development") => "development", Some(&"test") => "test", Some(&"production") => "production",
                        _ => return Err("DbAdmin mode must be development, test or production".into()),
                    },
                    _ => return Err("Unknown DbAdmin option".into()),
                }
            }
            let result = if python_coexist {
                dbadmin::synchronize_coexist(pool, settings, mode, dry_run, modules::python_coexist()).await
            } else {
                dbadmin::synchronize(pool, settings, mode, dry_run).await
            }.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string(&result).map_err(|error| error.to_string())?);
            Ok(if result.verdict == "converged" { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        _ => Err(concat!(
            "Usage: galaris-backend dbadmin [synchronize [--dry-run] [--mode MODE] [--python-coexist] | status --latest",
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
