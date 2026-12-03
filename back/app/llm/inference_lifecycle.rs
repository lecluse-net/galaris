//! PostgreSQL transactions for an autonomous inference's lifecycle.

use std::io::{BufRead, Read, Write};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::{ai_execution::AIResult, receive, send};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::inference_result::{CALL_USAGE_FIELDS, Messages, Usage, blank};
use crate::provider_permits;

type Tx<'a> = Transaction<'a, Postgres>;
type Outcome<T> = Result<T, Failure>;

const LEASE_SECONDS: i32 = 30;
const RECOVERY_BATCH: i64 = 100;
const DEADLINE_ERROR: &str = "Inference deadline exceeded.";

#[derive(Debug)]
pub(crate) enum Failure {
    Missing,
    LostLease,
    Conflict,
    Invalid(&'static str),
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
            Self::Missing => ("missing", "Inference not found.".into()),
            Self::LostLease => (
                "lost_lease",
                "This inference attempt no longer owns execution.".into(),
            ),
            Self::Conflict => (
                "revision_conflict",
                "Inference revision changed; read the current state before retrying.".into(),
            ),
            Self::Invalid(message) => ("invalid", message.into()),
            Self::Database(error) => ("database", settings.diagnostic(&error)),
        };
        json!({"kind": "error", "code": code, "message": message})
    }
}

#[derive(Deserialize)]
struct Start {
    database: Settings,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Owner {
    pub(crate) inference_id: String,
    pub(crate) attempt_id: String,
    pub(crate) token: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Start,
    Pause,
    Stop,
    Resume,
    Replay,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Pause => "pause",
            Self::Stop => "stop",
            Self::Resume => "resume",
            Self::Replay => "replay",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Operation {
    Create {
        inference_id: String,
        prepared: bool,
        requester_user_id: Option<i32>,
        authority: Value,
        request_size: usize,
    },
    RenewPermits {
        ids: Vec<String>,
    },
    Claim {
        inference_id: String,
    },
    Heartbeat {
        owner: Owner,
    },
    Finish {
        owner: Owner,
        interrupted: bool,
        result_size: usize,
    },
    Command {
        inference_id: String,
        action: Action,
        command_id: String,
        expected_revision: Option<i64>,
    },
    Recover,
    Queued {
        ids: Vec<String>,
    },
}

#[derive(Default)]
struct Wakeups {
    work: bool,
    changes: Vec<String>,
    control: Vec<String>,
}

impl Wakeups {
    fn finished(&mut self, id: &str) {
        self.changes.push(id.to_owned());
        self.control.push(id.to_owned());
    }

    fn frame(self, value: Value) -> Value {
        json!({
            "kind": "committed", "value": value,
            "work": self.work, "changes": self.changes, "control": self.control,
        })
    }
}

pub(crate) struct Locked {
    id: String,
    status: String,
    attempt: String,
    attempt_status: String,
    generation: i32,
    revision: i32,
    sequence: i32,
    token: Option<String>,
}

pub(crate) struct Tick {
    at: String,
    deadline_expired: bool,
    lease_live: bool,
    lease_expired: bool,
}

async fn lock(tx: &mut Tx<'_>, id: String) -> Outcome<Locked> {
    // Same lock order as the journal writer and physical call admission.
    let op = query(
        "SELECT status, generation, revision, event_sequence FROM public.llm_inferences
         WHERE id = $1::text::uuid FOR UPDATE",
    )
    .bind(&id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Failure::Missing)?;
    let generation: i32 = op.try_get("generation")?;
    let attempt = query(
        "SELECT id::text AS id, status, lease_token::text AS token FROM public.llm_inference_attempts
         WHERE inference_id = $1::text::uuid AND number = $2 FOR UPDATE",
    ).bind(&id).bind(generation).fetch_one(&mut **tx).await?;
    Ok(Locked {
        id,
        status: op.try_get("status")?,
        generation,
        revision: op.try_get("revision")?,
        sequence: op.try_get("event_sequence")?,
        attempt: attempt.try_get("id")?,
        attempt_status: attempt.try_get("status")?,
        token: attempt.try_get("token")?,
    })
}

impl Locked {
    async fn tick(&self, tx: &mut Tx<'_>) -> Outcome<Tick> {
        // Check the deadline and lease after both locks have been acquired.
        let row = query(
            "WITH tick AS MATERIALIZED (SELECT clock_timestamp() AS ts)
             SELECT tick.ts::text AS at, coalesce(i.deadline_at <= tick.ts, false) AS deadline_expired,
                    coalesce(a.lease_expires_at > tick.ts, false) AS lease_live,
                    coalesce(a.lease_expires_at <= tick.ts, false) AS lease_expired
               FROM tick, public.llm_inferences i, public.llm_inference_attempts a
              WHERE i.id = $1::text::uuid AND a.id = $2::text::uuid",
        ).bind(&self.id).bind(&self.attempt).fetch_one(&mut **tx).await?;
        Ok(Tick {
            at: row.try_get("at")?,
            deadline_expired: row.try_get("deadline_expired")?,
            lease_live: row.try_get("lease_live")?,
            lease_expired: row.try_get("lease_expired")?,
        })
    }

    async fn brief(&self, tx: &mut Tx<'_>, system_prompt: bool) -> Outcome<Value> {
        let row = query(
            "SELECT request->>'prompt' AS prompt, request->>'system_prompt' AS system_prompt
             FROM public.llm_inferences WHERE id = $1::text::uuid",
        )
        .bind(&self.id)
        .fetch_one(&mut **tx)
        .await?;
        Ok(blank(
            row.try_get("prompt")?,
            if system_prompt {
                row.try_get::<Option<&str>, _>("system_prompt")?
                    .unwrap_or("")
            } else {
                ""
            },
        ))
    }

    fn next_sequence(&mut self) -> Outcome<i32> {
        self.sequence = self.sequence.checked_add(1).ok_or(Failure::Invalid(
            "The inference event sequence is exhausted.",
        ))?;
        Ok(self.sequence)
    }

    fn queued(&self) -> bool {
        self.status == "queued" && self.attempt_status == "queued"
    }
}

pub(crate) async fn owned(tx: &mut Tx<'_>, owner: Owner) -> Outcome<(Locked, Tick)> {
    let op = lock(tx, owner.inference_id).await?;
    if op.attempt != owner.attempt_id
        || op.token.as_ref() != Some(&owner.token)
        || op.attempt_status != "running"
    {
        return Err(Failure::LostLease);
    }
    let tick = op.tick(tx).await?;
    if !tick.lease_live {
        return Err(Failure::LostLease);
    }
    Ok((op, tick))
}

async fn set_terminal(
    tx: &mut Tx<'_>,
    op: &mut Locked,
    mut result: Value,
    status: &str,
    wakes: &mut Wakeups,
) -> Outcome<()> {
    if terminal(&op.attempt_status) {
        return Err(Failure::LostLease);
    }
    let sequence = op.next_sequence()?;
    result["metadata"]["inference_id"] = json!(op.id);
    result["metadata"]["attempt_id"] = json!(op.attempt);
    result["metadata"]["inference_status"] = json!(status);
    let calls = query(&format!(
        "SELECT {CALL_USAGE_FIELDS} FROM public.llm_calls
         WHERE inference_attempt_id = $1::text::uuid AND deleted_at IS NULL ORDER BY id",
    ))
    .bind(&op.attempt)
    .fetch_all(&mut **tx)
    .await?;
    let mut usage = Usage::default();
    for call in &calls {
        usage.merge(&Usage::for_call(call)?);
    }
    result["cost"] = json!(usage.cost);
    result["usage"] = usage.value();
    query(
        "UPDATE public.llm_inferences SET status = $2, revision = revision + 1, event_sequence = $3
         WHERE id = $1::text::uuid",
    )
    .bind(&op.id)
    .bind(status)
    .bind(sequence)
    .execute(&mut **tx)
    .await?;
    query(
        "WITH finished AS (
           UPDATE public.llm_inference_attempts
             SET status = $2, completed_at = clock_timestamp(), lease_expires_at = NULL,
                 final_sequence = $3, result = $4::text::jsonb
            WHERE id = $1::text::uuid RETURNING id, completed_at
         )
         UPDATE public.llm_inference_commands command SET applied_at = finished.completed_at
           FROM finished WHERE command.attempt_id = finished.id AND command.applied_at IS NULL",
    )
    .bind(&op.attempt)
    .bind(status)
    .bind(sequence)
    .bind(result.to_string())
    .execute(&mut **tx)
    .await?;
    op.status = status.into();
    op.attempt_status = status.into();
    wakes.finished(&op.id);
    Ok(())
}

fn terminal(status: &str) -> bool {
    matches!(
        status,
        "paused" | "stopped" | "completed" | "failed" | "interrupted"
    )
}

fn requested_terminal(status: &str) -> Option<&'static str> {
    match status {
        "pausing" => Some("paused"),
        "stopping" => Some("stopped"),
        _ => None,
    }
}

async fn expire_queued(tx: &mut Tx<'_>, op: &mut Locked, wakes: &mut Wakeups) -> Outcome<()> {
    let mut result = op.brief(tx, false).await?;
    result["metadata"] = json!({"error": DEADLINE_ERROR, "deadline_exceeded": true});
    set_terminal(tx, op, result, "failed", wakes).await
}

async fn claim(tx: &mut Tx<'_>, id: String, wakes: &mut Wakeups) -> Outcome<Value> {
    let mut op = lock(tx, id).await?;
    if !op.queued() {
        return Ok(Value::Null);
    }
    let tick = op.tick(tx).await?;
    if tick.deadline_expired {
        expire_queued(tx, &mut op, wakes).await?;
        return Ok(Value::Null);
    }
    let authority: String = query_scalar(
        "UPDATE public.llm_inferences SET status = 'running', revision = revision + 1
         WHERE id = $1::text::uuid RETURNING authority::text",
    )
    .bind(&op.id)
    .fetch_one(&mut **tx)
    .await?;
    let token: String = query_scalar(
        "UPDATE public.llm_inference_attempts SET status = 'running', lease_token = gen_random_uuid(),
         started_at = $2::text::timestamptz, lease_expires_at = $2::text::timestamptz + make_interval(secs => $3::integer)
         WHERE id = $1::text::uuid RETURNING lease_token::text",
    ).bind(&op.attempt).bind(tick.at).bind(LEASE_SECONDS).fetch_one(&mut **tx).await?;
    wakes.changes.push(op.id.clone());
    let authority: Value = parse_db(&authority)?;
    Ok(
        json!({ "owner": Owner { inference_id: op.id, attempt_id: op.attempt, token }, "authority": authority }),
    )
}

async fn heartbeat(tx: &mut Tx<'_>, owner: Owner) -> Outcome<Value> {
    let (op, tick) = owned(tx, owner).await?;
    query(
        "UPDATE public.llm_inference_attempts
         SET lease_expires_at = $2::text::timestamptz + make_interval(secs => $3::integer)
         WHERE id = $1::text::uuid",
    )
    .bind(&op.attempt)
    .bind(tick.at)
    .bind(LEASE_SECONDS)
    .execute(&mut **tx)
    .await?;
    Ok(json!(if tick.deadline_expired && op.status == "running" {
        "expired"
    } else {
        &op.status
    }))
}

fn parse_db(raw: &str) -> Outcome<Value> {
    serde_json::from_str(raw).map_err(|_| Failure::Invalid("Invalid durable inference JSON."))
}

fn add_messages(messages: &mut Messages, raw: Vec<String>) -> Outcome<()> {
    for payload in raw {
        messages
            .add(parse_db(&payload)?)
            .map_err(Failure::Invalid)?;
    }
    Ok(())
}

async fn attempt_messages(tx: &mut Tx<'_>, id: &str) -> Outcome<Messages> {
    let raw = query_scalar(
        "SELECT (event.payload->'message')::text
           FROM public.llm_call_events event JOIN public.llm_calls call ON call.id = event.call_id
          WHERE call.inference_attempt_id = $1::text::uuid AND call.deleted_at IS NULL
            AND event.payload->>'kind' = 'message'
          ORDER BY event.inference_sequence",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    let mut messages = Messages::default();
    add_messages(&mut messages, raw)?;
    Ok(messages)
}

async fn close_abandoned(tx: &mut Tx<'_>, op: &mut Locked, error: &str) -> Outcome<()> {
    let calls = query(&format!(
        "SELECT id::text AS id, status, prompt, system_prompt, {CALL_USAGE_FIELDS}
           FROM public.llm_calls WHERE inference_attempt_id = $1::text::uuid AND deleted_at IS NULL
          ORDER BY id FOR UPDATE",
    ))
    .bind(&op.attempt)
    .fetch_all(&mut **tx)
    .await?;
    for call in &calls {
        let id: &str = call.try_get("id")?;
        if call.try_get::<&str, _>("status")? == "running" {
            query(
                "WITH tick AS MATERIALIZED (SELECT clock_timestamp() AS ts)
                 UPDATE public.llm_calls c SET status = 'cancelled', completed_at = tick.ts,
                   duration = greatest(0, extract(epoch FROM tick.ts - c.started_at)),
                   error = $2, updated_at = tick.ts
                  FROM tick WHERE c.id = $1::text::uuid",
            )
            .bind(id)
            .bind(error)
            .execute(&mut **tx)
            .await?;
        }
        let last = query(
            "SELECT sequence, payload->>'kind' AS kind FROM public.llm_call_events
             WHERE call_id = $1::text::uuid ORDER BY sequence DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(last) = last else {
            continue;
        };
        if last.try_get::<&str, _>("kind")? == "result" {
            continue;
        }
        let sequence =
            last.try_get::<i32, _>("sequence")?
                .checked_add(1)
                .ok_or(Failure::Invalid(
                    "The inference event sequence is exhausted.",
                ))?;
        let exported = query_scalar(
            "SELECT (payload->'message')::text FROM public.llm_call_events
             WHERE call_id = $1::text::uuid AND payload->>'kind' = 'message' ORDER BY sequence",
        )
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
        let mut result = blank(call.try_get("prompt")?, call.try_get("system_prompt")?);
        let mut messages = Messages::with_usage(Usage::for_call(call)?);
        add_messages(&mut messages, exported)?;
        messages.apply(&mut result, true);
        result["metadata"] = json!({"llm_call_id": id, "error": error});
        let event = json!({
            "schema_version": "galaris.inference-event/v1", "call_id": id,
            "sequence": sequence, "kind": "result", "result": result,
        });
        let cursor = op.next_sequence()?;
        query(
            "INSERT INTO public.llm_call_events
             (id, call_id, sequence, inference_id, inference_sequence, payload, created_at)
             VALUES(gen_random_uuid(), $1::text::uuid, $2, $3::text::uuid, $4, $5::text::jsonb, clock_timestamp())",
        ).bind(id).bind(sequence).bind(&op.id).bind(cursor).bind(event.to_string()).execute(&mut **tx).await?;
    }
    Ok(())
}

async fn finish(
    tx: &mut Tx<'_>,
    owner: Owner,
    mut result: Value,
    interrupted: bool,
    wakes: &mut Wakeups,
) -> Outcome<Value> {
    let (mut op, tick) = owned(tx, owner).await?;
    if !result.is_object() || !result["metadata"].is_object() {
        return Err(Failure::Invalid("Invalid terminal inference result."));
    }
    let status = if let Some(requested) = requested_terminal(&op.status) {
        requested
    } else if tick.deadline_expired {
        result["metadata"]["error"] = json!(DEADLINE_ERROR);
        result["metadata"]["deadline_exceeded"] = json!(true);
        "failed"
    } else if interrupted {
        "interrupted"
    } else if result["success"] == true {
        "completed"
    } else {
        "failed"
    };
    if status != "completed" {
        result["success"] = json!(false);
        result["structured_output"] = Value::Null;
        if let Some(metadata) = result["metadata"].as_object_mut() {
            metadata.remove("sdk_messages");
            metadata.remove("wire_messages");
        }
        let error = result["metadata"]["error"]
            .as_str()
            .unwrap_or("Inference interrupted.");
        close_abandoned(tx, &mut op, error).await?;
        attempt_messages(tx, &op.attempt)
            .await?
            .apply(&mut result, false);
    }
    set_terminal(tx, &mut op, result, status, wakes).await?;
    Ok(Value::Null)
}

async fn recover(tx: &mut Tx<'_>, wakes: &mut Wakeups) -> Outcome<Value> {
    let expired: Vec<String> = query_scalar(
        "SELECT inference_id::text FROM public.llm_inference_attempts
         WHERE status = 'running' AND lease_expires_at <= clock_timestamp()
         ORDER BY inference_id LIMIT $1",
    )
    .bind(RECOVERY_BATCH)
    .fetch_all(&mut **tx)
    .await?;
    let mut count = 0;
    for key in expired {
        let mut op = match lock(tx, key).await {
            Err(Failure::Missing) => continue,
            locked => locked?,
        };
        if op.attempt_status != "running" || !op.tick(tx).await?.lease_expired {
            continue;
        }
        let mut result = op.brief(tx, true).await?;
        attempt_messages(tx, &op.attempt)
            .await?
            .apply(&mut result, true);
        result["metadata"]["error"] =
            json!("The execution lease expired. Explicit resume is required.");
        close_abandoned(tx, &mut op, "Inference execution lease expired.").await?;
        let status = requested_terminal(&op.status).unwrap_or("interrupted");
        set_terminal(tx, &mut op, result, status, wakes).await?;
        count += 1;
    }
    Ok(json!(count))
}

async fn queued(tx: &mut Tx<'_>, ids: Vec<String>, wakes: &mut Wakeups) -> Outcome<Value> {
    let ids = json!(ids).to_string();
    let expired: Vec<String> = query_scalar(
        "SELECT id::text FROM public.llm_inferences WHERE status = 'queued'
         AND deadline_at <= clock_timestamp()
         AND id IN (SELECT value::uuid FROM jsonb_array_elements_text($1::text::jsonb))
         ORDER BY id",
    )
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await?;
    for key in expired {
        let mut op = match lock(tx, key).await {
            Err(Failure::Missing) => continue,
            locked => locked?,
        };
        if op.queued() && op.tick(tx).await?.deadline_expired {
            expire_queued(tx, &mut op, wakes).await?;
        }
    }
    let remaining: Vec<String> = query_scalar(
        "SELECT id::text FROM public.llm_inferences WHERE status = 'queued'
         AND id IN (SELECT value::uuid FROM jsonb_array_elements_text($1::text::jsonb))",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    Ok(json!(remaining))
}

const RECEIPT: &str = "jsonb_build_object('id', id, 'inference_id', inference_id, 'attempt_id', attempt_id,
   'action', action, 'expected_revision', expected_revision, 'applied_at', applied_at, 'replay_id', replay_id)::text";

async fn command(
    tx: &mut Tx<'_>,
    id: String,
    action: Action,
    command_id: String,
    expected_revision: Option<i64>,
    wakes: &mut Wakeups,
) -> Outcome<Value> {
    // The receipt key can be presented concurrently for different inferences.
    // Serialize that identity before taking any inference row lock.
    query("SELECT pg_advisory_xact_lock(hashtextextended($1, 983182710))")
        .bind(&command_id)
        .execute(&mut **tx)
        .await?;
    let mut op = lock(tx, id).await?;
    let existing: Option<String> = query_scalar(&format!(
        "SELECT {RECEIPT} FROM public.llm_inference_commands WHERE id = $1::text::uuid",
    ))
    .bind(&command_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(previous) = existing {
        let previous = parse_db(&previous)?;
        if previous["inference_id"] != op.id
            || previous["action"] != action.name()
            || previous["expected_revision"] != json!(expected_revision)
        {
            return Err(Failure::Invalid(
                "A command identity cannot be reused for another action.",
            ));
        }
        return Ok(previous);
    }
    if expected_revision.is_some_and(|revision| i64::from(op.revision) != revision) {
        return Err(Failure::Conflict);
    }
    let expected_revision = expected_revision.map(|_| op.revision);
    let mut replay: Option<String> = None;
    match action {
        Action::Replay => {
            let key: String = query_scalar(
                "WITH tick AS MATERIALIZED (SELECT clock_timestamp() AS ts)
                 INSERT INTO public.llm_inferences
                   (id, replay_of_id, request, requester_user_id, authority, status, generation, revision,
                    event_sequence, created_at, deadline_at)
                 SELECT gen_random_uuid(), i.id, i.request, i.requester_user_id, i.authority,
                        'queued', 1, 1, 0, tick.ts,
                        CASE WHEN (i.request->>'deadline_seconds')::double precision <> 0
                             THEN tick.ts + make_interval(secs => (i.request->>'deadline_seconds')::double precision)
                        END
                 FROM tick, public.llm_inferences i WHERE i.id = $1::text::uuid RETURNING id::text",
            ).bind(&op.id).fetch_one(&mut **tx).await?;
            insert_attempt(tx, &key, 1, "queued").await?;
            wakes.changes.push(key.clone());
            replay = Some(key);
        }
        Action::Start => {
            if op.status != "prepared" {
                return Err(Failure::Invalid("Only a prepared inference can start."));
            }
            query("UPDATE public.llm_inference_attempts SET status = 'queued' WHERE id = $1::text::uuid")
                .bind(&op.attempt).execute(&mut **tx).await?;
            op.status = "queued".into();
        }
        Action::Resume => {
            if !matches!(op.status.as_str(), "paused" | "interrupted") {
                return Err(Failure::Invalid(
                    "Only a paused or interrupted inference can resume.",
                ));
            }
            if op.tick(tx).await?.deadline_expired {
                return Err(Failure::Invalid(
                    "The inference deadline expired; resume cannot renew its budget.",
                ));
            }
            op.generation = op
                .generation
                .checked_add(1)
                .ok_or(Failure::Invalid("Too many inference attempts."))?;
            op.status = "queued".into();
            insert_attempt(tx, &op.id, op.generation, "queued").await?;
        }
        Action::Pause | Action::Stop => {
            let pause = action == Action::Pause;
            if matches!(op.status.as_str(), "completed" | "failed" | "stopped") {
                return Err(Failure::Invalid(
                    "A completed inference is immutable; use replay.",
                ));
            }
            if op.attempt_status == "running" {
                if pause && op.status == "stopping" {
                    return Err(Failure::Invalid(
                        "A stop already requested cannot become a pause.",
                    ));
                }
                op.status = if pause { "pausing" } else { "stopping" }.into();
            } else if matches!(op.attempt_status.as_str(), "prepared" | "queued") {
                let result = op.brief(tx, true).await?;
                let status = if pause { "paused" } else { "stopped" };
                set_terminal(tx, &mut op, result, status, wakes).await?;
            } else if !pause {
                op.status = "stopped".into();
            }
        }
    }
    if action != Action::Replay {
        query(
            "UPDATE public.llm_inferences SET status = $2, generation = $3, revision = revision + 1
               WHERE id = $1::text::uuid",
        )
        .bind(&op.id)
        .bind(&op.status)
        .bind(op.generation)
        .execute(&mut **tx)
        .await?;
    }
    let applied = !matches!(op.status.as_str(), "pausing" | "stopping") || action == Action::Replay;
    let receipt: String = query_scalar(&format!(
        "INSERT INTO public.llm_inference_commands
           (id, inference_id, attempt_id, action, expected_revision, applied_at, replay_id, created_at)
         VALUES($1::text::uuid, $2::text::uuid, $3::text::uuid, $4, $5,
                CASE WHEN $6 THEN clock_timestamp() END, $7::text::uuid, clock_timestamp())
         RETURNING {RECEIPT}",
    )).bind(command_id).bind(&op.id).bind(&op.attempt).bind(action.name()).bind(expected_revision)
        .bind(applied).bind(replay).fetch_one(&mut **tx).await?;
    if !wakes.changes.contains(&op.id) {
        wakes.finished(&op.id);
    }
    wakes.work = true;
    parse_db(&receipt)
}

async fn insert_attempt(tx: &mut Tx<'_>, id: &str, number: i32, status: &str) -> Outcome<()> {
    query(
        "INSERT INTO public.llm_inference_attempts (id, inference_id, number, status)
           VALUES (gen_random_uuid(), $1::text::uuid, $2, $3)",
    )
    .bind(id)
    .bind(number)
    .bind(status)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn create(
    tx: &mut Tx<'_>,
    id: String,
    request: Value,
    prepared: bool,
    requester: Option<i32>,
    authority: Value,
    wakes: &mut Wakeups,
) -> Outcome<Value> {
    let request = request.to_string();
    let authority = authority.to_string();
    let status = if prepared { "prepared" } else { "queued" };
    let added: Option<String> = query_scalar(
        "WITH tick AS MATERIALIZED (SELECT clock_timestamp() AS ts), payload AS (
           SELECT $2::text::jsonb AS body
         )
         INSERT INTO public.llm_inferences
           (id, request, requester_user_id, authority, status, generation, revision, event_sequence, created_at, deadline_at)
         SELECT $1::text::uuid, body, $3, $4::text::jsonb, $5, 1, 1, 0, tick.ts,
                CASE WHEN (body->>'deadline_seconds')::double precision <> 0
                     THEN tick.ts + make_interval(secs => (body->>'deadline_seconds')::double precision)
                END
           FROM tick, payload
         ON CONFLICT (id) DO NOTHING RETURNING id::text",
    ).bind(&id).bind(&request).bind(requester).bind(&authority).bind(status)
        .fetch_optional(&mut **tx).await?;
    if added.is_some() {
        insert_attempt(tx, &id, 1, status).await?;
        wakes.changes.push(id);
        wakes.work = !prepared;
        return Ok(json!(true));
    }

    // The conflict may have waited on a concurrent insertion. This separate
    // statement deliberately takes a new committed snapshot.
    let matching_request: Option<bool> = query_scalar(
        "SELECT request = $2::text::jsonb FROM public.llm_inferences
         WHERE id = $1::text::uuid AND replay_of_id IS NULL AND authority = $3::text::jsonb",
    )
    .bind(&id)
    .bind(&request)
    .bind(&authority)
    .fetch_optional(&mut **tx)
    .await?;
    match matching_request {
        Some(matches) => Ok(json!(matches)),
        None => Err(Failure::Invalid(
            "An inference identity cannot be reused for another request.",
        )),
    }
}

fn gateway_error(error: Failure) -> galaris_database::Error {
    match error {
        Failure::Database(error) => error,
        _ => galaris_database::Error::Protocol("Standalone Responses lost its inference authority".into()),
    }
}

/// The request and its running attempt become visible together. The normal
/// queued worker must never take a copy of this HTTP-owned physical slot.
pub(crate) async fn admit_gateway(
    tx: &mut Tx<'_>, request: Value, requester: i32, authority: Value,
) -> Result<Owner, galaris_database::Error> {
    let id: String = query_scalar("SELECT gen_random_uuid()::text").fetch_one(&mut **tx).await?;
    let mut wakes = Wakeups::default();
    create(tx, id.clone(), request, false, Some(requester), authority, &mut wakes).await.map_err(gateway_error)?;
    let locked = claim(tx, id, &mut wakes).await.map_err(gateway_error)?;
    serde_json::from_value(locked["owner"].clone())
        .map_err(|_| galaris_database::Error::Protocol("Standalone Responses has no claimed inference".into()))
}

pub(crate) async fn keep_gateway(
    tx: &mut Tx<'_>, owner: &Owner, call: &str,
) -> Result<bool, galaris_database::Error> {
    if heartbeat(tx, owner.clone()).await.map_err(gateway_error)? != "running" {
        return Ok(false);
    }
    provider_permits::renew(tx, vec![call.into()]).await?;
    Ok(true)
}

pub(crate) async fn request_gateway_stop(tx: &mut Tx<'_>, owner: &Owner) -> Result<(), galaris_database::Error> {
    let id: String = query_scalar("SELECT gen_random_uuid()::text").fetch_one(&mut **tx).await?;
    command(tx, owner.inference_id.clone(), Action::Stop, id, None, &mut Wakeups::default())
        .await.map_err(gateway_error)?;
    Ok(())
}

pub(crate) async fn finish_gateway(
    tx: &mut Tx<'_>, owner: Owner, result: Value,
) -> Result<(), galaris_database::Error> {
    finish(tx, owner, result, false, &mut Wakeups::default()).await.map_err(gateway_error)?;
    Ok(())
}

pub(crate) async fn gateway_messages(
    tx: &mut Tx<'_>, owner: &Owner, result: &mut AIResult<'_, Value>,
) -> Result<(), galaris_database::Error> {
    attempt_messages(tx, &owner.attempt_id).await.map_err(gateway_error)?.apply_to_inference(result);
    Ok(())
}

async fn apply(tx: &mut Tx<'_>, request: Operation, result: Option<Value>) -> Outcome<Value> {
    let mut wakes = Wakeups::default();
    let value = match request {
        Operation::Create {
            inference_id,
            prepared,
            requester_user_id,
            authority,
            ..
        } => {
            create(
                tx,
                inference_id,
                result.ok_or(Failure::Invalid("Missing inference request."))?,
                prepared,
                requester_user_id,
                authority,
                &mut wakes,
            )
            .await?
        }
        Operation::RenewPermits { ids } => {
            provider_permits::renew(tx, ids).await?;
            Value::Null
        }
        Operation::Claim { inference_id } => claim(tx, inference_id, &mut wakes).await?,
        Operation::Heartbeat { owner } => heartbeat(tx, owner).await?,
        Operation::Finish {
            owner, interrupted, ..
        } => {
            finish(
                tx,
                owner,
                result.ok_or(Failure::Invalid("Missing terminal inference result."))?,
                interrupted,
                &mut wakes,
            )
            .await?
        }
        Operation::Command {
            inference_id,
            action,
            command_id,
            expected_revision,
        } => {
            command(
                tx,
                inference_id,
                action,
                command_id,
                expected_revision,
                &mut wakes,
            )
            .await?
        }
        Operation::Recover => {
            let recovered = recover(tx, &mut wakes).await?;
            provider_permits::reap(tx).await?;
            recovered
        }
        Operation::Queued { ids } => queued(tx, ids, &mut wakes).await?,
    };
    Ok(wakes.frame(value))
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let start: Start = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid inference lifecycle configuration")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start the inference lifecycle writer")?;
    let mut connection = match runtime.block_on(
        start
            .database
            .connect_for_write("galaris-inference-lifecycle"),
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
        .map_err(|_| "could not read inference lifecycle input")?
        .is_empty()
    {
        let request: Operation = serde_json::from_value(receive(input)?)
            .map_err(|_| "invalid inference lifecycle request")?;
        // Requests and results can exceed the bounded control frame.
        let payload_size = match &request {
            Operation::Finish { result_size, .. } => Some(*result_size),
            Operation::Create { request_size, .. } => Some(*request_size),
            _ => None,
        };
        let payload = if let Some(size) = payload_size {
            let mut raw = Vec::new();
            std::io::Read::take(&mut *input, size as u64)
                .read_to_end(&mut raw)
                .map_err(|_| "could not read the inference JSON attachment")?;
            if raw.len() != size {
                return Err("truncated inference JSON attachment".into());
            }
            Some(serde_json::from_slice(&raw).map_err(|_| "invalid inference JSON attachment")?)
        } else {
            None
        };
        let result = runtime.block_on(async {
            let mut tx = connection.begin().await?;
            match apply(&mut tx, request, payload).await {
                Ok(frame) => {
                    tx.commit().await?;
                    Ok(frame)
                }
                Err(error) => {
                    tx.rollback().await?;
                    Err(error)
                }
            }
        });
        let frame = match result {
            Ok(frame) => frame,
            Err(error) => error.frame(&start.database),
        };
        send(output, frame)?;
    }
    Ok(())
}
