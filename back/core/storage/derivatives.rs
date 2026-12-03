//! Publish a disposable projection under the immutable source's SQL row lock.

use std::io::{BufRead, Write};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

use crate::disk::canonical_uuid;

const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Publication {
    database: Settings,
    file_id: String,
    namespace: String,
    fingerprint: String,
    source_sha256: String,
    payload_bytes: usize,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Publication = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid file derivative publication request")?;
    if !canonical_uuid(&request.file_id)
        || request.namespace.is_empty()
        || request.namespace.chars().count() > 80
        || request.fingerprint.chars().count() != 64
        || !(2..=MAX_PAYLOAD_BYTES).contains(&request.payload_bytes)
    {
        return Err("invalid file derivative identity or payload size".into());
    }

    // Keep the 64 MiB projection limit separate from the small control frame.
    // PostgreSQL parses the original JSON bytes, without a second lossy JSON
    // decode/re-encode in Rust (notably for numbers outside its integer range).
    let mut buffer = vec![0; request.payload_bytes];
    input.read_exact(&mut buffer).map_err(|_| "incomplete file derivative payload")?;
    let payload = std::str::from_utf8(&buffer).map_err(|_| "invalid file derivative payload encoding")?;
    let json = payload.trim();
    if !json.starts_with('{') || !json.ends_with('}') {
        return Err("file derivative payload must be a JSON object".into());
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all().build()
        .map_err(|error| format!("start file derivative publication runtime: {error}"))?;
    let persisted = runtime.block_on(publish(&request, payload))?;
    send(output, json!({"kind": "published", "persisted": persisted})).map_err(str::to_owned)
}

async fn publish(request: &Publication, payload: &str) -> Result<bool, String> {
    let mut connection = request.database.connect_for_write("galaris-file-derivative").await
        .map_err(|error| format!("connect file derivative publication: {error}"))?;
    let mut tx = connection.begin().await.map_err(|error| failure("begin", &error))?;
    match own_source_and_upsert(&mut tx, request, payload).await {
        Ok(persisted) => {
            tx.commit().await.map_err(|error| failure("commit", &error))?;
            Ok(persisted)
        }
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", failure("rollback", &error))),
        },
    }
}

async fn own_source_and_upsert(
    tx: &mut Transaction<'_, Postgres>,
    request: &Publication,
    payload: &str,
) -> Result<bool, String> {
    let source = query(
        "SELECT sha256, deleted_at IS NULL AS live FROM public.files
         WHERE id = $1::text::uuid FOR UPDATE",
    ).bind(&request.file_id).fetch_optional(&mut **tx).await
        .map_err(|error| failure("lock the source file", &error))?;
    let Some(source) = source else { return Ok(false); };
    let sha256: &str = source.try_get("sha256").map_err(|error| failure("read the source hash", &error))?;
    let live: bool = source.try_get("live").map_err(|error| failure("read the source lifetime", &error))?;
    if !live || sha256 != request.source_sha256 {
        return Ok(false);
    }
    let updated = query(
        "INSERT INTO public.file_derivatives (id, file_id, namespace, fingerprint, payload)
         VALUES (pg_catalog.gen_random_uuid(), $1::text::uuid, $2, $3, $4::text::jsonb)
         ON CONFLICT (file_id, namespace) DO UPDATE
         SET fingerprint = EXCLUDED.fingerprint, payload = EXCLUDED.payload",
    ).bind(&request.file_id).bind(&request.namespace).bind(&request.fingerprint)
        .bind(payload).execute(&mut **tx).await
        .map_err(|error| failure("upsert the projection", &error))?;
    if updated.rows_affected() != 1 {
        return Err("file derivative publication did not update its projection".into());
    }
    Ok(true)
}

fn failure(stage: &str, error: &galaris_database::Error) -> String {
    // PostgreSQL error details can quote the submitted document text; report
    // the stage and SQLSTATE without persisting user data.
    let state = error.as_database_error().and_then(|database| database.code());
    match state {
        Some(code) => format!("file derivative publication {stage} failed (SQLSTATE {code})"),
        None => format!("file derivative publication {stage} failed"),
    }
}
