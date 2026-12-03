//! Committed event batches for a durable inference attempt.

use std::io::{BufRead, Write};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::{MAX_FRAME_BYTES, receive, send};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::inference_result::{CALL_USAGE_FIELDS, Usage};

#[derive(Deserialize)]
struct Start {
    database: Settings,
    inference_id: String,
    attempt_id: String,
    token: String,
}

#[derive(Deserialize)]
struct Append {
    call_id: String,
    events: Vec<Map<String, Value>>,
}

#[derive(Debug)]
enum Failure {
    Invalid(&'static str),
    Missing(&'static str),
    LostLease,
    Database(galaris_database::Error),
}

impl From<galaris_database::Error> for Failure {
    fn from(error: galaris_database::Error) -> Self {
        Self::Database(error)
    }
}

impl Failure {
    fn frame(self, settings: &Settings) -> Value {
        let (code, message) = match self {
            Self::Invalid(message) => ("invalid", message.to_owned()),
            Self::Missing(message) => ("missing", message.to_owned()),
            Self::LostLease => (
                "lost_lease",
                "This inference attempt no longer owns execution.".into(),
            ),
            Self::Database(error) => ("database", settings.diagnostic(&error)),
        };
        json!({"kind": "error", "code": code, "message": message})
    }
}

fn validate(events: &[Map<String, Value>]) -> Result<(), Failure> {
    for (index, event) in events.iter().enumerate() {
        match event.get("kind").and_then(Value::as_str) {
            Some("message" | "wire") => {}
            Some("result") if index + 1 != events.len() => {
                return Err(Failure::Invalid(
                    "The terminal result must be the last event.",
                ));
            }
            Some("result") if event.get("result").is_some_and(Value::is_object) => {}
            Some("result") => return Err(Failure::Invalid("Invalid inference result.")),
            _ => return Err(Failure::Invalid("Invalid inference event kind.")),
        }
    }
    Ok(())
}

fn acknowledgement(events: Vec<Map<String, Value>>) -> Result<Vec<u8>, Failure> {
    let mut frame = serde_json::to_vec(&json!({"kind": "committed", "events": events}))
        .map_err(|_| Failure::Invalid("Invalid journal acknowledgement."))?;
    if frame.len() as u64 >= MAX_FRAME_BYTES {
        return Err(Failure::Invalid(
            "Inference journal acknowledgement exceeds the frame limit.",
        ));
    }
    frame.push(b'\n');
    Ok(frame)
}

async fn append(
    transaction: &mut Transaction<'_, Postgres>,
    owner: &crate::inference_lifecycle::Owner,
    request: Append,
) -> Result<Vec<Map<String, Value>>, Failure> {
    // Keep the lock order shared by lifecycle changes and call admission.
    let inference = query(
        "SELECT generation, event_sequence FROM public.llm_inferences
         WHERE id = $1::text::uuid FOR UPDATE",
    )
    .bind(&owner.inference_id)
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(Failure::Missing("Inference not found."))?;
    let generation: i32 = inference.try_get("generation")?;
    let first_inference_sequence: i32 = inference.try_get("event_sequence")?;
    let attempt = query(
        "SELECT (id = $3::text::uuid AND lease_token = $4::text::uuid AND status = 'running') AS owned
         FROM public.llm_inference_attempts
         WHERE inference_id = $1::text::uuid AND number = $2 FOR UPDATE",
    )
    .bind(&owner.inference_id)
    .bind(generation)
    .bind(&owner.attempt_id)
    .bind(&owner.token)
    .fetch_optional(&mut **transaction)
    .await?;
    let Some(attempt) = attempt else {
        return Err(Failure::LostLease);
    };
    if attempt.try_get::<Option<bool>, _>("owned")? != Some(true) {
        return Err(Failure::LostLease);
    }
    // Use the clock after the lock is held, not a transaction start timestamp.
    let live: Option<bool> = query_scalar(
        "SELECT lease_expires_at > clock_timestamp() FROM public.llm_inference_attempts
         WHERE id = $1::text::uuid",
    )
    .bind(&owner.attempt_id)
    .fetch_one(&mut **transaction)
    .await?;
    if live != Some(true) {
        return Err(Failure::LostLease);
    }

    let call = query(&format!(
        "SELECT inference_attempt_id::text AS attempt_id, {CALL_USAGE_FIELDS}
         FROM public.llm_calls WHERE id = $1::text::uuid FOR UPDATE",
    ))
    .bind(&request.call_id)
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(Failure::Missing("The inference call no longer exists."))?;
    if call.try_get::<Option<&str>, _>("attempt_id")? != Some(owner.attempt_id.as_str()) {
        return Err(Failure::LostLease);
    }
    // A separate statement after the lock sees the previously committed batch.
    let last = query(
        "SELECT sequence, payload->>'kind' AS kind FROM public.llm_call_events
         WHERE call_id = $1::text::uuid ORDER BY sequence DESC LIMIT 1",
    )
    .bind(&request.call_id)
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(Failure::Missing("This call has no inference journal."))?;
    if last.try_get::<Option<&str>, _>("kind")? == Some("result") {
        return Err(Failure::Invalid(
            "An inference journal is already terminal.",
        ));
    }
    let first_call_sequence: i32 = last.try_get("sequence")?;
    let count = i32::try_from(request.events.len())
        .map_err(|_| Failure::Invalid("Too many inference events."))?;
    let terminal_sequence = first_inference_sequence.checked_add(count);
    let Some((final_inference_sequence, _)) =
        terminal_sequence.zip(first_call_sequence.checked_add(count))
    else {
        return Err(Failure::Invalid(
            "The inference event sequence is exhausted.",
        ));
    };
    let mut events = request.events;
    for (offset, event) in (1..=count).zip(&mut events) {
        if event["kind"] == "result" {
            let result = event
                .get_mut("result")
                .and_then(Value::as_object_mut)
                .ok_or(Failure::Invalid("Invalid inference result."))?;
            let usage = Usage::for_call(&call)?;
            result.insert("cost".into(), json!(usage.cost));
            result.insert("usage".into(), usage.value());
        }
        event.insert("sequence".into(), json!(first_call_sequence + offset));
        event.insert("call_id".into(), json!(request.call_id));
        event.insert("schema_version".into(), json!("galaris.inference-event/v1"));
    }
    query(
        "INSERT INTO public.llm_call_events
           (id, call_id, sequence, inference_id, inference_sequence, payload, created_at)
         SELECT gen_random_uuid(), $1::text::uuid, ($2::integer + ord)::integer, $3::text::uuid,
                ($4::integer + ord)::integer, event, clock_timestamp()
         FROM jsonb_array_elements($5::text::jsonb) WITH ORDINALITY AS batch(event, ord)",
    )
    .bind(&request.call_id)
    .bind(first_call_sequence)
    .bind(&owner.inference_id)
    .bind(first_inference_sequence)
    .bind(serde_json::to_string(&events).map_err(|_| Failure::Invalid("Invalid journal batch."))?)
    .execute(&mut **transaction)
    .await?;
    query("UPDATE public.llm_inferences SET event_sequence = $2 WHERE id = $1::text::uuid")
        .bind(&owner.inference_id)
        .bind(final_inference_sequence)
        .execute(&mut **transaction)
        .await?;
    Ok(events)
}

pub(crate) async fn append_gateway(
    tx: &mut Transaction<'_, Postgres>, owner: &crate::inference_lifecycle::Owner,
    call_id: &str, events: Vec<Map<String, Value>>,
) -> Result<(), galaris_database::Error> {
    if events.is_empty() {
        return Ok(());
    }
    let map_error = |error| match error {
        Failure::Database(error) => error,
        _ => galaris_database::Error::Protocol("Standalone Responses journal refused its event batch".into()),
    };
    validate(&events).map_err(map_error)?;
    append(tx, owner, Append { call_id: call_id.into(), events }).await.map_err(map_error)?;
    Ok(())
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let start: Start = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid inference journal configuration")?;
    let owner = crate::inference_lifecycle::Owner {
        inference_id: start.inference_id, attempt_id: start.attempt_id, token: start.token,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start the inference journal")?;
    let mut connection = match runtime.block_on(
        start
            .database
            .connect_for_write("galaris-inference-journal"),
    ) {
        Ok(connection) => connection,
        Err(message) => {
            send(
                output,
                json!({"kind": "error", "code": "database", "message": message}),
            )?;
            return Ok(());
        }
    };
    send(output, json!({"kind": "ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read inference journal input")?
        .is_empty()
    {
        let request: Append = serde_json::from_value(receive(input)?)
            .map_err(|_| "invalid inference journal request")?;
        let result = runtime.block_on(async {
            validate(&request.events)?;
            if request.events.is_empty() {
                return acknowledgement(Vec::new());
            }
            let mut transaction = connection.begin().await?;
            match append(&mut transaction, &owner, request)
                .await
                .and_then(acknowledgement)
            {
                Ok(frame) => {
                    transaction.commit().await?;
                    Ok(frame)
                }
                Err(error) => {
                    transaction.rollback().await?;
                    Err(error)
                }
            }
        });
        match result {
            Ok(frame) => output
                .write_all(&frame)
                .and_then(|()| output.flush())
                .map_err(|_| "could not acknowledge the inference journal commit")?,
            Err(error) => send(output, error.frame(&start.database))?,
        }
    }
    Ok(())
}
