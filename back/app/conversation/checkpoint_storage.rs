//! Own the durable Chat and Deep checkpoint writes.

use std::{
    collections::BTreeMap,
    io::{BufRead, Read, Write},
};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::checkpoint_codec::{CheckpointReader, MAX_RECORDS, MAX_STORED_BYTES};

type Tx<'a> = Transaction<'a, Postgres>;
type DbError = galaris_database::Error;

#[derive(Deserialize)]
struct Start {
    database: Settings,
    key: String,
}

#[derive(Deserialize)]
struct Request {
    kind: Kind,
    run: String,
    lease: String,
    driver: String,
    size: usize,
    parent_tail: Option<String>,
    #[serde(default)]
    prefixes: BTreeMap<String, usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Round,
    Deep,
}

const ROUND: &str = "
    SELECT CASE WHEN $4 THEN split_part(encrypted_checkpoint, chr(10), -1) END AS last,
           CASE WHEN $4 THEN regexp_count(encrypted_checkpoint, chr(10)) END AS deltas
    FROM public.conversation_rounds
    WHERE id = $1::text::uuid AND lease_token = $2::text::uuid AND driver_code = $3
      AND status IN ('CLAIMED', 'RUNNING') AND lease_expires_at > clock_timestamp()
    FOR NO KEY UPDATE";

const WRITE_ROUND: &str = "
    UPDATE public.conversation_rounds
    SET encrypted_checkpoint = CASE WHEN $5 THEN encrypted_checkpoint || chr(10) || $4 ELSE $4 END
    WHERE id = $1::text::uuid AND lease_token = $2::text::uuid AND driver_code = $3
      AND status IN ('CLAIMED', 'RUNNING') AND lease_expires_at > clock_timestamp()
    RETURNING true";

const WRITE_DEEP: &str = "
    UPDATE public.deep_submissions d SET encrypted_checkpoint = $4
    FROM public.deep_sessions s
    WHERE d.id = $1::text::uuid AND d.session_id = s.id AND s.driver_code = $3
      AND d.lease_token = $2::text::uuid AND d.state = 'running' AND d.lease_until > clock_timestamp()
    RETURNING true";

const LOCK_DEEP: &str = "
    SELECT true FROM public.deep_submissions d JOIN public.deep_sessions s ON d.session_id = s.id
    WHERE d.id = $1::text::uuid AND d.lease_token = $2::text::uuid AND s.driver_code = $3
      AND d.state = 'running' AND d.lease_until > clock_timestamp()
    FOR NO KEY UPDATE OF d";

fn tail(record: &str) -> Option<&str> {
    record.get(record.len().checked_sub(32)?..)
}

fn delta(
    mut checkpoint: Value,
    previous: &str,
    prefixes: &BTreeMap<String, usize>,
) -> Result<Value, &'static str> {
    for (field, &count) in prefixes {
        if !matches!(field.as_str(), "message_history" | "effects") {
            return Err("Invalid conversation checkpoint prefix.");
        }
        let values = checkpoint
            .get_mut("data")
            .and_then(|data| data.get_mut(field))
            .and_then(Value::as_array_mut)
            .ok_or("Invalid conversation checkpoint prefix.")?;
        if count == 0 || count > values.len() {
            return Err("Invalid conversation checkpoint prefix.");
        }
        values.drain(..count);
    }
    Ok(
        json!({"parent": format!("{:x}", Sha256::digest(previous.as_bytes())),
              "checkpoint": checkpoint, "prefixes": prefixes}),
    )
}

async fn save(
    tx: &mut Tx<'_>,
    reader: &CheckpointReader,
    request: &Request,
    checkpoint: Value,
) -> Result<Value, DbError> {
    if checkpoint["driver_code"].as_str() != Some(&request.driver)
        || checkpoint["runtime_run_id"].as_str() != Some(&request.run)
    {
        return Ok(
            json!({"state": "invalid", "error": "The checkpoint belongs to another runtime."}),
        );
    }

    let mut appended = false;
    let mut document = checkpoint;
    if matches!(request.kind, Kind::Round) {
        let candidate = request.parent_tail.is_some() && !request.prefixes.is_empty();
        let row = query(ROUND)
            .bind(&request.run)
            .bind(&request.lease)
            .bind(&request.driver)
            .bind(candidate)
            .fetch_optional(&mut **tx)
            .await?;
        let Some(row) = row else {
            return Ok(json!({"state": "lost"}));
        };
        let latest: Option<&str> = row.try_get("last")?;
        let deltas: Option<i32> = row.try_get("deltas")?;
        if let (Some(expected), Some(last), Some(deltas)) = (&request.parent_tail, latest, deltas)
            && tail(last) == Some(expected)
            && deltas < MAX_RECORDS as i32 - 1
        {
            document = match delta(document, last, &request.prefixes) {
                Ok(value) => value,
                Err(error) => return Ok(json!({"state": "invalid", "error": error})),
            };
            appended = true;
        }
    } else if query_scalar::<_, bool>(LOCK_DEEP)
        .bind(&request.run)
        .bind(&request.lease)
        .bind(&request.driver)
        .fetch_optional(&mut **tx)
        .await?
        .is_none()
    {
        return Ok(json!({"state": "lost"}));
    }
    let record = reader
        .seal(&document)
        .map_err(|error| DbError::Protocol(error.into()))?;
    if record.len() > MAX_STORED_BYTES {
        return Ok(
            json!({"state": "invalid", "error": "Checkpoint exceeds PostgreSQL storage bound."}),
        );
    }
    let sql = match request.kind {
        Kind::Round => WRITE_ROUND,
        Kind::Deep => WRITE_DEEP,
    };
    let statement = query_scalar::<_, bool>(sql)
        .bind(&request.run)
        .bind(&request.lease)
        .bind(&request.driver)
        .bind(&record);
    let statement = if matches!(request.kind, Kind::Round) {
        statement.bind(appended)
    } else {
        statement
    };
    if statement.fetch_optional(&mut **tx).await?.is_none() {
        return Ok(json!({"state": "lost"}));
    }
    Ok(json!({"state": "saved", "tail": tail(&record), "appended": appended}))
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let start: Start =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid checkpoint configuration")?;
    let reader = CheckpointReader::new(&start.key).ok_or("invalid conversation checkpoint key")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start checkpoint writer")?;
    let mut connection =
        match runtime.block_on(start.database.connect_for_write("galaris-checkpoint")) {
            Ok(connection) => connection,
            Err(message) => {
                send(output, json!({"kind": "error", "message": message}))?;
                return Ok(());
            }
        };
    send(output, json!({"kind": "ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read checkpoint request")?
        .is_empty()
    {
        let request: Request =
            serde_json::from_value(receive(input)?).map_err(|_| "invalid checkpoint request")?;
        if request.size > MAX_STORED_BYTES {
            return Err("Checkpoint exceeds PostgreSQL storage bound.".into());
        }
        let mut body = Vec::new();
        Read::take(&mut *input, request.size as u64)
            .read_to_end(&mut body)
            .map_err(|_| "could not read checkpoint attachment")?;
        if body.len() != request.size {
            return Err("Short checkpoint attachment.".into());
        }
        let checkpoint =
            serde_json::from_slice(&body).map_err(|_| "invalid checkpoint document")?;
        drop(body);
        let outcome = runtime.block_on(async {
            let mut tx = connection.begin().await?;
            let result = save(&mut tx, &reader, &request, checkpoint).await?;
            if result["state"] == "saved" {
                tx.commit().await?;
            } else {
                tx.rollback().await?;
            }
            Ok(result)
        });
        match outcome {
            Ok(result) => send(output, json!({"kind": "settled", "outcome": result}))?,
            Err(error) => {
                send(
                    output,
                    json!({"kind": "error", "message": start.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}
