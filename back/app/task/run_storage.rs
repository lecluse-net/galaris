//! Commit a Task run's current projection and its attempt archive together.

use std::{
    io::{BufRead, Read, Write},
    time::SystemTime,
};

use chrono::{DateTime, Utc};
use galaris_checkpoint::policy::{JournalCipher, seal_task_journal};
use galaris_database::{
    Connection, Error, Postgres, Row, Settings, Transaction, query, query_scalar, sanitize_jsonb,
};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{run_control, timing};

const CHECKPOINT: &str = "_agent_run_checkpoint";
const DELIVERY: &str = "_delivery_receipt";
const MAX_BODY_BYTES: usize = (1 << 30) - 1;

#[derive(Deserialize)]
struct Startup {
    database: Settings,
    checkpoint_key: Option<String>,
}

#[derive(Deserialize)]
struct Request {
    task: String,
    attempt: Option<String>,
    actor: Option<i32>,
    size: usize,
    #[serde(default)]
    operation: Operation,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    #[default]
    Snapshot,
    Activate,
    PlanLeafRelease,
    DispatchRelease,
    Activity,
    Event,
}

#[derive(Deserialize)]
struct Snapshot {
    objective: String,
    patch: Value,
    result: Option<Value>,
    base: Option<Base>,
    private_journal: Option<Value>,
}

#[derive(Deserialize)]
struct Base {
    revision: i32,
    prefixes: Prefixes,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Prefixes {
    message_history: i32,
    effects: i32,
}

// Keep the lock order shared with other Task writers. The locks deliberately
// coexist with the FK key-share references of an uncommitted physical call.
const LOCK_TASK: &str = "
    SELECT t.revision, t.status::text AS phase, t.paused, t.lease_token::text AS lease,
           coalesce(t.objective, '') AS objective,
           t.lifecycle_timing,
           to_char(t.next_attempt_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS next_attempt,
           CASE WHEN t.paused AND t.lease_token IS NULL THEN t.data->'pause_reasons' END AS pause_reasons,
           CASE WHEN $3 THEN t.data->'_delivery_receipt' END AS delivery,
           CASE WHEN $4 THEN t.data->'_agent_run_identity'->'request_run_id' END AS run,
           CASE WHEN t.revision = $2 AND jsonb_typeof(t.data #> '{_agent_run_checkpoint,data,message_history}') = 'array'
                THEN jsonb_array_length(t.data #> '{_agent_run_checkpoint,data,message_history}') ELSE 0 END AS history_len,
           CASE WHEN t.revision = $2 AND jsonb_typeof(t.data #> '{_agent_run_checkpoint,data,effects}') = 'array'
                THEN jsonb_array_length(t.data #> '{_agent_run_checkpoint,data,effects}') ELSE 0 END AS effects_len
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.deleted_at IS NULL
    FOR NO KEY UPDATE";

const LOCK_ATTEMPT: &str = "
    SELECT CASE WHEN $4 THEN a.data->'runtime_activity' END AS activity
    FROM public.task_attempts a
    WHERE a.id = $1::text::uuid AND a.task_id = $2::text::uuid AND a.lease_token = $3::text::uuid
      AND a.status = 'CLAIMED' AND a.finished_at IS NULL
    FOR NO KEY UPDATE";

const WRITE_TASK: &str = "
    WITH eligible AS MATERIALIZED (
      SELECT t.id, t.revision, t.data,
             CASE WHEN $8 > 0
                  THEN jsonb_set($4::text::jsonb, '{_agent_run_checkpoint,data,message_history}',
                    jsonb_path_query_array(t.data #> '{_agent_run_checkpoint,data,message_history}',
                        format('$[0 to %s]', $8 - 1)::jsonpath)
                    || ($4::text::jsonb #> '{_agent_run_checkpoint,data,message_history}'))
                  ELSE $4::text::jsonb END AS patch
      FROM public.tasks t
      WHERE t.id = $1::text::uuid AND t.revision = $2
        AND (NOT $3 OR t.lease_expires_at IS NULL OR t.lease_expires_at > clock_timestamp())
    ), trimmed AS (
      SELECT e.id, e.revision,
             CASE WHEN $9 > 0
                  THEN jsonb_set(e.patch, '{_agent_run_checkpoint,data,effects}',
                    jsonb_path_query_array(e.data #> '{_agent_run_checkpoint,data,effects}',
                        format('$[0 to %s]', $9 - 1)::jsonpath)
                    || (e.patch #> '{_agent_run_checkpoint,data,effects}'))
                  ELSE e.patch END AS patch,
             CASE WHEN jsonb_typeof(e.data) = 'object' THEN e.data ELSE '{}'::jsonb END AS current,
             e.data
      FROM eligible e
    ), merged AS (
      SELECT id, revision, CASE WHEN patch = '{}'::jsonb THEN data ELSE current || patch END AS data
      FROM trimmed
    ), written AS (
      UPDATE public.tasks t
      SET data = m.data, execution_result = coalesce($5::text::jsonb, t.execution_result),
          revision = m.revision + 1, updated_at = now(), updated_by = coalesce($6, t.updated_by),
          lifecycle_timing = coalesce($7::text::jsonb, t.lifecycle_timing)
      FROM merged m
      WHERE t.id = m.id AND
        ($10 OR m.data IS DISTINCT FROM t.data
         OR ($5::text IS NOT NULL AND $5::text::jsonb IS DISTINCT FROM t.execution_result)
         OR ($6::integer IS NOT NULL AND $6 IS DISTINCT FROM t.updated_by)
         OR $7::text IS NOT NULL)
      RETURNING t.revision
    )
    SELECT coalesce((SELECT written.revision FROM written), eligible.revision) FROM eligible";

const WRITE_ATTEMPT: &str = "
    UPDATE public.task_attempts a
    SET data = (CASE WHEN jsonb_typeof(a.data) = 'object' THEN a.data ELSE '{}'::jsonb END)
      || (CASE WHEN $3 THEN jsonb_build_object('agent_checkpoint', t.data->'_agent_run_checkpoint') ELSE '{}'::jsonb END)
      || (CASE WHEN $4::text IS NOT NULL THEN jsonb_build_object('delivery_receipt', $4::text::jsonb) ELSE '{}'::jsonb END)
      || (CASE WHEN $5::text IS NOT NULL THEN jsonb_build_object('runtime_activity', $5::text::jsonb) ELSE '{}'::jsonb END)
    FROM public.tasks t WHERE a.id = $1::text::uuid AND a.task_id = t.id AND t.id = $2::text::uuid";

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn trim_checkpoint(
    checkpoint: &mut Value,
    base: Option<Base>,
    revision: i32,
    stored_lengths: [i32; 2],
) -> Prefixes {
    let Some(Base { prefixes, .. }) = base.filter(|base| base.revision == revision) else {
        return Prefixes::default();
    };
    let desired = [
        ("message_history", prefixes.message_history),
        ("effects", prefixes.effects),
    ];
    if desired
        .iter()
        .zip(stored_lengths)
        .any(|(&(field, count), stored)| {
            count < 0
                || count > stored
                || (count > 0
                    && checkpoint["data"][field]
                        .as_array()
                        .is_none_or(|array| array.len() < count as usize))
        })
    {
        return Prefixes::default();
    }
    for (field, count) in desired {
        if count > 0
            && let Some(values) = checkpoint["data"][field].as_array_mut()
        {
            values.drain(..count as usize);
        }
    }
    prefixes
}

fn runtime_activity(
    previous: Option<Value>,
    run: Value,
    now: DateTime<Utc>,
    checkpoint: bool,
) -> Option<Value> {
    let recent = previous.is_some_and(|activity| {
        activity["run_id"] == run
            && activity["at"]
                .as_str()
                .and_then(|at| at.parse::<DateTime<Utc>>().ok())
                .is_some_and(|at| {
                    let elapsed = (now - at).as_seconds_f64();
                    (0.0..1.0).contains(&elapsed)
                })
    });
    (checkpoint || !recent).then(|| json!({"run_id": run, "at": now}))
}

async fn save(
    tx: &mut Transaction<'_, Postgres>,
    request: &Request,
    mut snapshot: Snapshot,
    cipher: Option<&JournalCipher>,
) -> Result<Value, Error> {
    sanitize_jsonb(&mut snapshot.patch);
    if let Some(result) = &mut snapshot.result {
        sanitize_jsonb(result);
    }
    let Some(patch) = snapshot.patch.as_object_mut() else {
        return Ok(json!({"state": "invalid"}));
    };
    let is_checkpoint = patch.len() == 1 && patch.get(CHECKPOINT).is_some_and(Value::is_object);
    let wants_result = snapshot.result.is_some();
    let check_delivery = patch
        .get(DELIVERY)
        .is_some_and(|value| value["status"] == "started");
    let row = query(LOCK_TASK)
        .bind(&request.task)
        .bind(
            is_checkpoint
                .then(|| snapshot.base.as_ref().map(|base| base.revision))
                .flatten(),
        )
        .bind(check_delivery)
        .bind(is_checkpoint || (wants_result && request.attempt.is_some()))
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else {
        return Ok(json!({"state": "missing"}));
    };
    let revision: i32 = row.try_get("revision")?;
    let lease: Option<&str> = row.try_get("lease")?;
    let phase: &str = row.try_get("phase")?;
    let paused: bool = row.try_get("paused")?;
    let current_objective: &str = row.try_get("objective")?;
    let actual_checkpoint_path = is_checkpoint && !(paused && lease.is_none());
    let mut previous_activity: Option<Value> = None;
    if let Some(attempt) = &request.attempt {
        if lease.is_none() || matches!(phase, "SUCCESS" | "ERROR") {
            return Ok(json!({"state": "lost"}));
        }
        let attempt_row = query(LOCK_ATTEMPT)
            .bind(attempt)
            .bind(&request.task)
            .bind(lease)
            .bind(wants_result && !actual_checkpoint_path)
            .fetch_optional(&mut **tx)
            .await?;
        let Some(attempt_row) = attempt_row else {
            return Ok(json!({"state": "lost"}));
        };
        previous_activity = attempt_row.try_get("activity")?;
    }
    if current_objective != snapshot.objective {
        return Ok(json!({"state": "amended"}));
    }
    let run = row
        .try_get::<Option<Value>, _>("run")?
        .unwrap_or(Value::Null);
    if request.attempt.is_some()
        && let (Some(admitted), Some(checkpoint_run)) = (
            run.as_str(),
            patch
                .get(CHECKPOINT)
                .and_then(|checkpoint| checkpoint["request_run_id"].as_str()),
        )
        && admitted != checkpoint_run
    {
        return Ok(json!({"state": "lost"}));
    }
    if let Some(document) = snapshot.private_journal.take() {
        let Some(cipher) = cipher else {
            return Ok(json!({"state":"invalid"}));
        };
        if !actual_checkpoint_path
            || lease.is_none()
            || request.attempt.is_none()
            || run.as_str().is_none()
        {
            return Ok(json!({"state":"invalid"}));
        }
        let checkpoint = patch
            .get_mut(CHECKPOINT)
            .expect("checkpoint path requires an envelope");
        let Ok(token) = seal_task_journal(checkpoint, cipher, &request.task, &document) else {
            return Ok(json!({"state":"invalid"}));
        };
        if token.len() > MAX_BODY_BYTES {
            return Ok(json!({"state":"invalid"}));
        }
        checkpoint["data"]["sealed_task_loop"] = json!(token);
    }
    if check_delivery
        && row
            .try_get::<Option<Value>, _>("delivery")?
            .as_ref()
            .is_some_and(truthy)
    {
        return Ok(json!({"state": "delivery_started"}));
    }
    let archive_checkpoint = patch.contains_key(CHECKPOINT);
    let delivery = patch
        .get(DELIVERY)
        .filter(|value| !value.is_null())
        .map(Value::to_string);
    let now = DateTime::<Utc>::from(SystemTime::now());
    let activity = if wants_result && request.attempt.is_some() {
        runtime_activity(previous_activity, run, now, actual_checkpoint_path)
    } else {
        None
    };
    let observe = !patch.is_empty() || wants_result;
    let timing = if observe {
        let user_pause = if let Some(reasons) = patch.get("pause_reasons") {
            timing::is_user_pause(reasons)
        } else {
            row.try_get::<Option<Value>, _>("pause_reasons")?
                .as_ref()
                .is_some_and(timing::is_user_pause)
        };
        let next = row
            .try_get::<Option<&str>, _>("next_attempt")?
            .and_then(|time| time.parse().ok());
        timing::observe(
            row.try_get("lifecycle_timing")?,
            phase,
            lease.is_some(),
            paused,
            user_pause,
            next,
            now,
        )
    } else {
        None
    };
    let prefixes = if actual_checkpoint_path && let Some(checkpoint) = patch.get_mut(CHECKPOINT) {
        trim_checkpoint(
            checkpoint,
            snapshot.base,
            revision,
            [row.try_get("history_len")?, row.try_get("effects_len")?],
        )
    } else {
        Prefixes::default()
    };
    let updated = query_scalar::<_, i32>(WRITE_TASK)
        .bind(&request.task)
        .bind(revision)
        .bind(request.attempt.is_some())
        .bind(snapshot.patch.to_string())
        .bind(snapshot.result.as_ref().map(Value::to_string))
        .bind(request.actor.filter(|actor| observe && *actor != 0))
        .bind(timing.as_ref().map(Value::to_string))
        .bind(prefixes.message_history)
        .bind(prefixes.effects)
        .bind(actual_checkpoint_path)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(updated) = updated else {
        return Ok(json!({"state": "lost"}));
    };
    if actual_checkpoint_path && updated == revision {
        return Err(Error::Protocol(
            "Task checkpoint update wrote no revision".into(),
        ));
    }
    if let Some(attempt) = &request.attempt
        && (archive_checkpoint || delivery.is_some() || activity.is_some())
    {
        let archive = query(WRITE_ATTEMPT)
            .bind(attempt)
            .bind(&request.task)
            .bind(archive_checkpoint)
            .bind(delivery)
            .bind(activity.as_ref().map(Value::to_string))
            .execute(&mut **tx)
            .await?;
        if archive.rows_affected() != 1 {
            return Err(Error::Protocol(
                "Task attempt update wrote no archive".into(),
            ));
        }
    }
    Ok(json!({"state": "saved", "revision": actual_checkpoint_path.then_some(updated)}))
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let mut owner: Startup = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Task storage configuration")?;
    let checkpoint_cipher = owner
        .checkpoint_key
        .take()
        .and_then(|key| JournalCipher::new(&key));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Task storage")?;
    let mut connection =
        match runtime.block_on(owner.database.connect_for_write("galaris-task-run")) {
            Ok(connection) => connection,
            Err(message) => {
                send(output, json!({"kind": "error", "message": message}))?;
                return Ok(());
            }
        };
    send(output, json!({"kind": "ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read Task run input")?
        .is_empty()
    {
        let request: Request =
            serde_json::from_value(receive(input)?).map_err(|_| "invalid Task run request")?;
        if request.size > MAX_BODY_BYTES {
            return Err("Task run snapshot exceeds PostgreSQL storage bound".into());
        }
        let mut body = Vec::new();
        Read::take(&mut *input, request.size as u64)
            .read_to_end(&mut body)
            .map_err(|_| "could not read Task run snapshot")?;
        if body.len() != request.size {
            return Err("short Task run snapshot".into());
        }
        let body_value = serde_json::from_slice(&body).map_err(|_| "invalid Task run snapshot")?;
        drop(body);
        let outcome = runtime.block_on(async {
            let mut tx = connection.begin().await?;
            let result =
                match dispatch(&mut tx, &request, body_value, checkpoint_cipher.as_ref()).await {
                    Ok(result) => result,
                    Err(error) => {
                        // Closing this lane follows any PostgreSQL error. Preserve
                        // the original cause even if rollback itself fails.
                        let _ = tx.rollback().await;
                        return Err(error);
                    }
                };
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
                    json!({"kind": "error", "message": owner.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}

async fn dispatch(
    tx: &mut Transaction<'_, Postgres>,
    request: &Request,
    body: Value,
    cipher: Option<&JournalCipher>,
) -> Result<Value, Error> {
    match request.operation {
        Operation::Snapshot => match serde_json::from_value(body) {
            Ok(snapshot) => save(tx, request, snapshot, cipher).await,
            Err(_) => Ok(json!({"state": "invalid"})),
        },
        Operation::Activate => match serde_json::from_value(body) {
            Ok(activation) => {
                run_control::activate(tx, &request.task, request.actor, activation).await
            }
            Err(_) => Ok(json!({"state": "invalid"})),
        },
        Operation::PlanLeafRelease => {
            let Some(lease) = body["lease"].as_str() else {
                return Ok(json!({"state": "invalid"}));
            };
            let release = crate::plan_leaf_execution::current_release(tx, &request.task, lease, None).await?;
            Ok(match release {
                Some(id) => json!({"state": "unchanged", "release_attempt_id": id}),
                None => json!({"state": "missing"}),
            })
        }
        Operation::DispatchRelease => {
            let Some(lease) = body["lease"].as_str() else {
                return Ok(json!({"state": "invalid"}));
            };
            let release = crate::dispatch_execution::current(tx, &request.task, lease, None).await?;
            Ok(match release {
                Some(id) => json!({"state": "unchanged", "release_attempt_id": id}),
                None => json!({"state": "missing"}),
            })
        }
        Operation::Activity | Operation::Event => {
            let Some(attempt) = &request.attempt else {
                return Ok(json!({"state": "invalid"}));
            };
            match request.operation {
                Operation::Activity => match body["run"].as_str() {
                    Some(run) => run_control::activity(tx, &request.task, attempt, run).await,
                    None => Ok(json!({"state": "invalid"})),
                },
                _ => run_control::append(tx, &request.task, attempt, body).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_only_a_revision_with_the_promised_prefixes() {
        let base = || Base {
            revision: 6,
            prefixes: Prefixes {
                message_history: 1,
                effects: 2,
            },
        };
        let checkpoint = json!({"data": {"message_history": [1, 2], "effects": ["a", "b", "c"]}});
        let mut next = checkpoint.clone();
        let prefixes = trim_checkpoint(&mut next, Some(base()), 6, [1, 2]);
        assert_eq!([prefixes.message_history, prefixes.effects], [1, 2]);
        assert_eq!(
            next["data"],
            json!({"message_history": [2], "effects": ["c"]})
        );
        for (revision, lengths) in [(7, [1, 2]), (6, [1, 1])] {
            let mut next = checkpoint.clone();
            let prefixes = trim_checkpoint(&mut next, Some(base()), revision, lengths);
            assert_eq!([prefixes.message_history, prefixes.effects], [0, 0]);
            assert_eq!(next, checkpoint);
        }
    }

    #[test]
    fn progress_only_coalesces_recent_activity_from_the_same_run() {
        let now: DateTime<Utc> = "2026-01-01T10:00:01.100Z".parse().unwrap();
        let recent = Some(json!({"run_id": "current", "at": "2026-01-01T10:00:01Z"}));
        assert!(runtime_activity(recent.clone(), json!("current"), now, false).is_none());
        assert!(runtime_activity(recent.clone(), json!("new-run"), now, false).is_some());
        assert!(runtime_activity(recent, json!("current"), now, true).is_some());
        let stale = Some(json!({"run_id": "current", "at": "2026-01-01T10:00:00Z"}));
        assert!(runtime_activity(stale, json!("current"), now, false).is_some());
    }
}
