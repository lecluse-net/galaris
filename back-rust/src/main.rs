mod app;
mod bridge;
mod core;
mod modules;

use std::{env, error::Error, io::Read, net::Ipv4Addr, path::Path, process::ExitCode, sync::Arc};

use sqlx::{Connection, PgConnection, PgPool};
use tokio::{net::TcpListener, signal};
use tokio_util::sync::CancellationToken;

use crate::core::{
    authorize, database, dbadmin, health,
    http::AppState,
    params::{self, crypto::Encryption},
    settings::Settings,
    user,
};

#[tokio::main]
async fn main() -> Result<ExitCode, Box<dyn Error>> {
    let arguments: Vec<String> = env::args().skip(1).collect();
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
    let shutdown = CancellationToken::new();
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
    let task_worker = tokio::spawn(app::task::native_text::serve(
        pool.clone(),
        encryption.clone(),
        shutdown.clone(),
    ));
    let task_notifications = tokio::spawn(app::conversation::task_notifications::serve(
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
    let app = health::routes(pool.clone()).merge(
        user::routes()
            .merge(authorize::routes())
            .merge(params::routes())
            .merge(app::chat::activity_router::routes())
            .merge(app::chat::message_router::routes())
            .merge(app::chat::history_router::routes())
            .merge(app::chat::read_marker_router::routes())
            .merge(app::chat::recipients_router::routes())
            .merge(app::chat::room_list_router::routes())
            .merge(app::chat::room_router::routes())
            .merge(app::chat::deep_router::routes())
            .merge(app::services::authorization_read_router::routes())
            .merge(app::task::native_router::routes())
            .merge(app::llm::inference_router::routes())
            .merge(app::llm::decision_router::routes())
            .merge(app::llm::embedding_router::routes())
            .merge(app::llm::embedded_anthropic::routes())
            .with_state(state),
    );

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
    worker.await?;
    task_worker.await?;
    task_notifications.await?;
    if let Some(worker) = claude_worker {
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
            let result = dbadmin::synchronize(pool, settings, mode, dry_run).await.map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string(&result).map_err(|error| error.to_string())?);
            Ok(if result.verdict == "converged" { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        _ => Err(concat!(
            "Usage: galaris-backend dbadmin [synchronize [--dry-run] [--mode MODE] | status --latest",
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
