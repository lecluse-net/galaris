use std::io::{BufRead, Write};

use galaris_database::{Connection, Settings, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

const CANDIDATES: &str = "
    SELECT id FROM public.user_refresh_sessions
    WHERE expires_at < $1::text::timestamptz - INTERVAL '168 hours'
    ORDER BY expires_at, id
    LIMIT $2
    FOR UPDATE SKIP LOCKED";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PurgeRequest {
    database: Settings,
    checked_at: String,
    batch_size: i64,
    preview: bool,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: PurgeRequest =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid session retention request")?;
    if !(1..=500).contains(&request.batch_size) {
        return Err("invalid session retention batch size".into());
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not start session retention runtime: {error}"))?;
    let count = runtime.block_on(purge(&request))?;
    send(output, json!(count)).map_err(str::to_owned)
}

async fn purge(request: &PurgeRequest) -> Result<i64, String> {
    let database = &request.database;
    let mut connection = database
        .connect_for_write("galaris-session-retention")
        .await
        .map_err(|error| format!("session retention connection: {error}"))?;
    let mut transaction = connection
        .begin()
        .await
        .map_err(|error| format!("begin session retention: {}", database.diagnostic(&error)))?;

    let statement = if request.preview {
        format!("WITH candidates AS ({CANDIDATES}) SELECT count(*) FROM candidates")
    } else {
        format!(
            "WITH candidates AS ({CANDIDATES}), deleted AS (
                DELETE FROM public.user_refresh_sessions AS refresh_session
                USING candidates WHERE refresh_session.id = candidates.id
                RETURNING refresh_session.id
            ) SELECT count(*) FROM deleted"
        )
    };
    let count = query_scalar(&statement)
        .bind(&request.checked_at)
        .bind(request.batch_size)
        .fetch_one(&mut *transaction)
        .await;
    let count = match count {
        Ok(count) => count,
        Err(error) => {
            let failure = format!(
                "prune expired browser sessions: {}",
                database.diagnostic(&error)
            );
            return match transaction.rollback().await {
                Ok(()) => Err(failure),
                Err(rollback) => Err(format!(
                    "{failure}\nrollback session retention: {}",
                    database.diagnostic(&rollback)
                )),
            };
        }
    };
    transaction
        .commit()
        .await
        .map_err(|error| format!("commit session retention: {}", database.diagnostic(&error)))?;
    Ok(count)
}
