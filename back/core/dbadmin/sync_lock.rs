//! Own the installation-wide lock on one PostgreSQL session for the entire run.

use std::io::{self, Read, Write};
use std::time::Duration;

use galaris_database::{Connection, PgConnection, Settings, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, timeout, timeout_at};

// Keep old images and new images mutually exclusive on the same database.
const LOCK_KEY: i64 = 6_749_151_842_021_806_167;
const RETRY_DELAY: Duration = Duration::from_millis(500);
const DATABASE_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    timeout_ms: u64,
    #[serde(default)]
    connect_timeout_ms: u64,
}

pub fn run() -> i32 {
    let mut output = io::stdout().lock();
    match serve(&mut output) {
        Ok(()) => 0,
        Err(message) => {
            if send(&mut output, json!({"kind": "error", "message": message})).is_err() {
                eprintln!("{message}");
            }
            1
        }
    }
}

fn serve(output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(&mut io::stdin().lock())?)
        .map_err(|error| format!("invalid DbAdmin advisory-lock request at {}:{}: {error}", file!(), line!()))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not start DbAdmin advisory-lock runtime at {}:{}: {error}", file!(), line!()))?;
    let (parent, mut ended) = oneshot::channel();
    // EOF represents release as well as a lost parent. No descendants need
    // to signal the holder, and an absent parent cannot strand a PG session.
    std::thread::Builder::new()
        .name("dbadmin-lock-parent".into())
        .spawn(move || {
            let result = loop {
                match io::stdin().read(&mut [0]) {
                    Ok(0) => break Ok(()),
                    Ok(_) => break Err("unexpected data on the DbAdmin advisory-lock channel".into()),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => break Err(format!("could not read DbAdmin advisory-lock channel: {error}")),
                }
            };
            let _ = parent.send(result);
        })
        .map_err(|error| format!("could not watch DbAdmin advisory-lock parent at {}:{}: {error}", file!(), line!()))?;
    runtime.block_on(hold(request, &mut ended, output))
}

type Parent = oneshot::Receiver<Result<(), String>>;

/// Run compiled DbAdmin work under the same monitored session as the IPC path.
pub(crate) async fn with_lock<T>(
    database: &Settings,
    budget: Duration,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let mut connection = connect(database, budget).await?;
    acquire(&mut connection, database, budget).await?;
    let result = tokio::select! {
        biased;
        failure = monitor(&mut connection, database) => return Err(failure),
        result = work => result,
    };
    match (result, unlock(connection, database).await) {
        (result, Ok(())) => result,
        (Ok(_), Err(error)) => Err(error),
        (Err(primary), Err(cleanup)) => Err(format!("{primary}\n{cleanup}")),
    }
}

fn parent_result(result: Result<Result<(), String>, oneshot::error::RecvError>) -> Result<(), String> {
    result.map_err(|error| format!("lost DbAdmin advisory-lock parent watcher: {error}"))?
}

async fn hold(request: Request, ended: &mut Parent, output: &mut impl Write) -> Result<(), String> {
    let db = &request.database;
    let mut connection = tokio::select! {
        biased;
        result = &mut *ended => return parent_result(result),
        result = connect(db, Duration::from_millis(request.connect_timeout_ms)) => result
            .map_err(|error| format!("open DbAdmin advisory-lock session at {}:{}: {error}", file!(), line!()))?,
    };
    let pid: i32 = tokio::select! {
        biased;
        result = &mut *ended => return parent_result(result),
        pid = acquire(&mut connection, db, Duration::from_millis(request.timeout_ms)) => pid?,
    };
    send(output, json!({"kind": "locked", "backend_pid": pid}))?;
    tokio::select! {
        biased;
        result = ended => parent_result(result)?,
        failure = monitor(&mut connection, db) => return Err(failure),
    }
    unlock(connection, db).await?;
    send(output, json!({"kind": "released"})).map_err(str::to_owned)
}

async fn connect(database: &Settings, budget: Duration) -> Result<PgConnection, String> {
    if budget.is_zero() {
        return database.connect_for_write("galaris-dbadmin-lock").await;
    }
    let deadline = Instant::now() + budget;
    let mut delay = RETRY_DELAY;
    let mut last_error = "no PostgreSQL connection established".to_owned();
    loop {
        match timeout_at(deadline, database.connect_for_write("galaris-dbadmin-lock")).await {
            Ok(Ok(connection)) => return Ok(connection),
            Ok(Err(error)) => last_error = error,
            Err(_) => return Err(format!("PostgreSQL readiness deadline elapsed: {last_error}")),
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!("PostgreSQL readiness deadline elapsed: {last_error}"));
        }
        sleep(remaining.min(delay)).await;
        delay = (delay * 2).min(Duration::from_secs(5));
    }
}

async fn acquire(connection: &mut PgConnection, db: &Settings, budget: Duration) -> Result<i32, String> {
    let started = Instant::now();
    loop {
        let pid: Option<i32> = timeout(DATABASE_DEADLINE, query_scalar(
            "SELECT pg_catalog.pg_backend_pid() WHERE pg_catalog.pg_try_advisory_lock($1)",
        ).bind(LOCK_KEY).fetch_optional(&mut *connection))
            .await
            .map_err(|_| format!("DbAdmin advisory-lock attempt timed out at {}:{}", file!(), line!()))?
            .map_err(|error| format!("take DbAdmin advisory lock at {}:{}: {}", file!(), line!(), db.diagnostic(&error)))?;
        if let Some(pid) = pid {
            return Ok(pid);
        }
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(format!("Timed out waiting for the DbAdmin advisory lock at {}:{}", file!(), line!()));
        }
        sleep(remaining.min(RETRY_DELAY)).await;
    }
}

async fn monitor(connection: &mut PgConnection, db: &Settings) -> String {
    loop {
        sleep(RETRY_DELAY).await;
        match timeout(DATABASE_DEADLINE, connection.ping()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return format!(
                "Lost the DbAdmin advisory-lock session at {}:{}: {}", file!(), line!(), db.diagnostic(&error),
            ),
            Err(_) => return format!("DbAdmin advisory-lock heartbeat timed out at {}:{}", file!(), line!()),
        }
    }
}

async fn unlock(mut connection: PgConnection, db: &Settings) -> Result<(), String> {
    let result = match timeout(DATABASE_DEADLINE, query_scalar::<_, bool>(
        "SELECT pg_catalog.pg_advisory_unlock($1)",
    ).bind(LOCK_KEY).fetch_one(&mut connection)).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err(format!("DbAdmin advisory lock was no longer held at {}:{}", file!(), line!())),
        Ok(Err(error)) => Err(format!(
            "release DbAdmin advisory lock at {}:{}: {}", file!(), line!(), db.diagnostic(&error),
        )),
        Err(_) => Err(format!("release DbAdmin advisory lock timed out at {}:{}", file!(), line!())),
    };
    let closed = match timeout(DATABASE_DEADLINE, connection.close()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(format!(
            "close DbAdmin advisory-lock connection at {}:{}: {}", file!(), line!(), db.diagnostic(&error),
        )),
        Err(_) => Err(format!("close DbAdmin advisory-lock connection timed out at {}:{}", file!(), line!())),
    };
    match (result, closed) {
        (Err(primary), Err(cleanup)) => Err(format!("{primary}\n{cleanup}")),
        (result, closed) => result.and(closed),
    }
}
