//! Durable failure journal transactions for the Incident domain.

use std::{collections::BTreeMap, io::{BufRead, Read, Write}};

use galaris_database::{Connection, Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::failure_journal::{FailureReceipt, PreparedFailure, PreparedTrace};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

type Tx<'a> = Transaction<'a, Postgres>;

/// Internal diagnostic evidence for already authorized, taskless run IDs.
/// The consumer projects bounded reason codes and must never serve this text.
pub async fn taskless_run_failures(
    db: &mut PgConnection,
    runs: &[String],
) -> Result<BTreeMap<String, (String, String)>, Error> {
    if runs.is_empty() {
        return Ok(BTreeMap::new());
    }
    query(
        "SELECT DISTINCT ON (i.run_uuid) i.run_uuid::text,i.error_type,i.error_message
         FROM public.failure_incidents i
         WHERE i.run_uuid IN (SELECT unnest($1::text[])::uuid) AND i.phase='agent_run' AND i.task_id IS NULL
         ORDER BY i.run_uuid,i.occurred_at DESC,i.id DESC",
    ).bind(runs).fetch_all(db).await?.into_iter().map(|row| {
        Ok((row.try_get("run_uuid")?, (row.try_get("error_type")?, row.try_get("error_message")?)))
    }).collect()
}

#[derive(Deserialize)]
struct Start {
    database: Settings,
}

fn attachment<T: for<'a> Deserialize<'a>>(input: &mut impl BufRead) -> Result<T, String> {
    #[derive(Deserialize)]
    struct Header {
        size: usize,
    }
    let header: Header =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid incident attachment")?;
    let mut raw = Vec::new();
    Read::take(input, header.size as u64)
        .read_to_end(&mut raw)
        .map_err(|_| "could not read incident attachment")?;
    if raw.len() != header.size {
        return Err("truncated incident attachment".into());
    }
    serde_json::from_slice(&raw).map_err(|_| "invalid incident JSON".into())
}

/// Independent incident recording uses the same writer as a correlated call.
pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let start: Start =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid incident configuration")?;
    let prepared = attachment(input)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start the incident writer")?;
    let settings = &start.database;
    let db = |error| settings.diagnostic(&error);
    let stored = runtime.block_on(async {
        let mut connection = settings.connect_for_write("galaris-incident").await?;
        let mut tx = connection.begin().await.map_err(db)?;
        let mut merge = |trace: String| {
            send(
                output,
                json!({"kind": "failure_merge", "size": trace.len()}),
            )?;
            output
                .write_all(trace.as_bytes())
                .and_then(|()| output.flush())
                .map_err(|_| "could not return existing incident trace")?;
            attachment(input)
        };
        let receipt = record(&mut tx, settings, prepared, &mut merge).await?;
        tx.commit().await.map_err(db)?;
        Ok::<_, String>(receipt)
    });
    match stored {
        Ok(receipt) => send(output, json!({"kind": "committed", "incident": receipt}))?,
        Err(message) => send(output, json!({"kind": "error", "message": message}))?,
    }
    Ok(())
}

async fn lock(tx: &mut Tx<'_>, key: &str) -> Result<(), galaris_database::Error> {
    query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn find(
    tx: &mut Tx<'_>,
    key: &str,
    attempt: Option<&str>,
) -> Result<Option<String>, galaris_database::Error> {
    query_scalar(
        "SELECT id::text FROM public.failure_incidents WHERE idempotency_key = $1
           AND ($2::text IS NULL OR task_attempt_id = $2::text::uuid)",
    )
    .bind(key)
    .bind(attempt)
    .fetch_optional(&mut **tx)
    .await
}

/// Persist one prepared occurrence in the caller's transaction.
///
/// The caller controls the savepoint and commit. `merge_trace` is a pure
/// formatting callback for an existing trace and may not query PostgreSQL.
pub async fn record(
    tx: &mut Tx<'_>,
    settings: &Settings,
    capture: PreparedFailure,
    merge_trace: &mut dyn FnMut(String) -> Result<Option<PreparedTrace>, String>,
) -> Result<FailureReceipt, String> {
    let db = |error| settings.diagnostic(&error);
    let event = capture.event;
    let key = event["idempotency_key"]
        .as_str()
        .ok_or("missing incident identity")?;
    let run = event["run_uuid"].as_str();
    let legacy_terminal = run
        .filter(|_| event["phase"] == "agent_run")
        .map(|run| format!("agent-run:{run}:terminal"));
    // Same lock identities as the contextual writer while both coexist.
    lock(tx, legacy_terminal.as_deref().unwrap_or(key))
        .await
        .map_err(db)?;
    let mut existing = find(tx, key, None).await.map_err(db)?;
    if existing.is_none() {
        if let Some((legacy, attempt)) = legacy_terminal
            .as_deref()
            .zip(event["task_attempt_id"].as_str())
        {
            existing = find(tx, legacy, Some(attempt)).await.map_err(db)?;
        }
    }
    if existing.is_none() && key.starts_with("native-tool:") {
        if let Some((run, external_id)) = run.zip(
            event["tool_call_external_id"]
                .as_str()
                .filter(|id| !id.is_empty()),
        ) {
            let legacy = format!("tool-call:{run}:{external_id}");
            lock(tx, &legacy).await.map_err(db)?;
            existing = find(tx, &legacy, None).await.map_err(db)?;
        }
    }
    if let Some(id) = existing {
        enrich(tx, &id, &event).await.map_err(db)?;
        if capture.has_trace {
            let trace: Option<String> = query_scalar(
                "SELECT jsonb_build_object('payload', payload, 'redacted_fields', redacted_fields)::text
                   FROM public.failure_incident_traces
                  WHERE incident_id = $1::text::uuid AND truncated_fields = '[]'::jsonb FOR UPDATE",
            ).bind(&id).fetch_optional(&mut **tx).await.map_err(db)?;
            if let Some(trace) = trace {
                if let Some(merged) = merge_trace(trace)? {
                    store_trace(tx, &id, merged).await.map_err(db)?;
                }
            }
        }
        return Ok(FailureReceipt {
            id,
            inserted: false,
        });
    }

    let occurred_at = event["occurred_at"]
        .as_str()
        .ok_or("missing incident timestamp")?;
    let kind = event["kind"].as_str().ok_or("missing incident kind")?;
    let pattern: String = query_scalar(
        "INSERT INTO public.failure_patterns
           (id, fingerprint, fingerprint_version, kind, category, title, status,
            occurrence_count, first_seen_at, last_seen_at)
         VALUES (gen_random_uuid(), $1, 2, $2, $3, $4, 'new', 1, $5::text::timestamptz, $5::text::timestamptz)
         ON CONFLICT (fingerprint) DO UPDATE SET
           occurrence_count = failure_patterns.occurrence_count + 1,
           last_seen_at = greatest(failure_patterns.last_seen_at, excluded.last_seen_at),
           status = CASE WHEN failure_patterns.status = 'resolved' THEN 'regression' ELSE failure_patterns.status END,
           resolved_at = CASE WHEN failure_patterns.status = 'resolved' THEN NULL ELSE failure_patterns.resolved_at END,
           updated_at = clock_timestamp()
         RETURNING id::text",
    ).bind(capture.fingerprint).bind(kind).bind(&capture.category).bind(capture.title).bind(occurred_at)
        .fetch_one(&mut **tx).await.map_err(db)?;
    let id: String = query_scalar(
        "INSERT INTO public.failure_incidents
           (id, pattern_id, causal_incident_id, idempotency_key, kind, category, phase, severity,
            error_type, error_code, error_message, retryable, attempt_number, retry_limit, will_retry,
            task_id, task_attempt_id, llm_call_id, conversation_round_id, process_run_id, agent_id, run_uuid,
            driver_code, provider_code, model_code, tool_name, tool_call_external_id, occurred_at)
         SELECT gen_random_uuid(), $1::text::uuid, event.causal_incident_id, event.idempotency_key,
                event.kind, $2, event.phase, event.severity, event.error_type, event.error_code,
                event.error_message, event.retryable, event.attempt_number, event.retry_limit, event.will_retry,
                event.task_id, event.task_attempt_id, event.llm_call_id, event.conversation_round_id,
                event.process_run_id, event.agent_id, event.run_uuid, event.driver_code,
                event.provider_code, event.model_code, event.tool_name, event.tool_call_external_id,
                event.occurred_at
           FROM jsonb_populate_record(NULL::public.failure_incidents, $3::text::jsonb) event
         RETURNING id::text",
    ).bind(pattern).bind(capture.category).bind(event.to_string())
        .fetch_one(&mut **tx).await.map_err(db)?;
    store_trace(tx, &id, capture.trace).await.map_err(db)?;
    Ok(FailureReceipt { id, inserted: true })
}

async fn enrich(tx: &mut Tx<'_>, id: &str, event: &Value) -> Result<(), galaris_database::Error> {
    query(
        "UPDATE public.failure_incidents incident SET
           causal_incident_id = coalesce(incident.causal_incident_id, event.causal_incident_id),
           task_id = coalesce(incident.task_id, event.task_id),
           task_attempt_id = coalesce(incident.task_attempt_id, event.task_attempt_id),
           llm_call_id = coalesce(incident.llm_call_id, event.llm_call_id),
           conversation_round_id = coalesce(incident.conversation_round_id, event.conversation_round_id),
           process_run_id = coalesce(incident.process_run_id, event.process_run_id),
           agent_id = coalesce(incident.agent_id, event.agent_id),
           run_uuid = coalesce(incident.run_uuid, event.run_uuid),
           driver_code = coalesce(incident.driver_code, event.driver_code),
           provider_code = coalesce(incident.provider_code, event.provider_code),
           model_code = coalesce(incident.model_code, event.model_code),
           tool_name = coalesce(incident.tool_name, event.tool_name),
           tool_call_external_id = coalesce(incident.tool_call_external_id, event.tool_call_external_id),
           retryable = coalesce(incident.retryable, event.retryable),
           attempt_number = coalesce(incident.attempt_number, event.attempt_number),
           retry_limit = coalesce(incident.retry_limit, event.retry_limit),
           will_retry = coalesce(incident.will_retry, event.will_retry)
         FROM jsonb_populate_record(NULL::public.failure_incidents, $2::text::jsonb) event
         WHERE incident.id = $1::text::uuid",
    ).bind(id).bind(event.to_string()).execute(&mut **tx).await?;
    Ok(())
}

async fn store_trace(
    tx: &mut Tx<'_>,
    id: &str,
    trace: PreparedTrace,
) -> Result<(), galaris_database::Error> {
    query(
        "INSERT INTO public.failure_incident_traces
           (incident_id, schema_version, payload, redacted_fields, truncated_fields, content_hash, byte_size)
         VALUES ($1::text::uuid, 'galaris.failure-trace/v1', $2::text::jsonb, $3::text::jsonb, $4::text::jsonb, $5, $6)
         ON CONFLICT (incident_id) DO UPDATE SET payload = excluded.payload,
           redacted_fields = excluded.redacted_fields, truncated_fields = excluded.truncated_fields,
           content_hash = excluded.content_hash, byte_size = excluded.byte_size",
    ).bind(id).bind(trace.payload.to_string()).bind(json!(trace.redacted_fields).to_string())
        .bind(json!(trace.truncated_fields).to_string()).bind(trace.content_hash).bind(trace.byte_size)
        .execute(&mut **tx).await?;
    Ok(())
}
