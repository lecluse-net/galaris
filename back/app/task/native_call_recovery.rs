//! Admit a manual interruption for the exact run and live attempt. The lease
//! owner's heartbeat, not HTTP, delivers it to the driver and settles the receipt.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use galaris_user::access::{AccessIdentity, BoundCredential};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::recent_read::uuid;

pub struct Command {
    pub run_id: String,
    pub request_id: String,
    pub expected_control_version: i64,
}

pub const AUTHORITY_KEY: &str = "call_recovery_authority";

/// Private evidence for the deferred effect, never part of the HTTP receipt.
/// The consumer checks this binding against the live credential, privileges,
/// Task scope, attempt and exact pending request before closing its transport.
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Authority {
    pub user_id: i32,
    pub role_id: Option<i32>,
    pub assignment_id: Option<i32>,
    pub global: bool,
    pub credential: BoundCredential,
    pub lease_token: String,
    pub run_id: String,
    pub request_id: String,
    pub version: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Requested,
    Accepted,
    Refused,
}

#[derive(Serialize)]
pub struct Receipt {
    run_id: String,
    request_id: String,
    version: i64,
    state: State,
}

pub enum Outcome {
    Receipt(Receipt),
    NotFound,
    Unavailable,
    Stale,
}

fn receipt(raw: &Value, run: &str) -> Option<Receipt> {
    if raw["run_id"].as_str()? != run {
        return None;
    }
    Some(Receipt {
        run_id: uuid(run)?,
        request_id: uuid(raw["request_id"].as_str()?)?,
        version: raw["version"].as_i64()?,
        state: match raw["state"].as_str()? {
            "requested" => State::Requested,
            "accepted" => State::Accepted,
            "refused" => State::Refused,
            _ => return None,
        },
    })
}

/// Caller holds its live TASK_EDIT grant and any selected global-management
/// grant on the write transaction, and must commit before returning a receipt.
pub async fn request(
    db: &mut PgConnection,
    actor: &AccessIdentity,
    global: bool,
    task: &str,
    command: Command,
) -> Result<Outcome, Error> {
    let user = actor.user_id;
    let task_row = query(
        "WITH locked AS MATERIALIZED (
            SELECT t.agent_id, t.status::text AS status, t.paused, t.cancel_requested,
                   t.lease_token::text AS lease, t.lease_expires_at,
                   (t.data->'_agent_run_identity')::text AS identity
            FROM public.tasks t
            WHERE t.id=$1::text::uuid AND t.deleted_at IS NULL AND t.agent_id IS NOT NULL
              AND ($3 OR EXISTS (
                  SELECT 1 FROM public.agents a
                  WHERE a.id=t.agent_id AND a.user_id=$2 AND a.deleted_at IS NULL))
            FOR UPDATE OF t
         )
         SELECT *, COALESCE(lease_expires_at > clock_timestamp(), false) AS lease_live
         FROM locked",
    )
    .bind(task)
    .bind(user)
    .bind(global)
    .fetch_optional(&mut *db)
    .await?;
    let Some(task_row) = task_row else {
        return Ok(Outcome::NotFound);
    };
    let identity = decode(task_row.try_get("identity")?)?;
    let standalone =
        identity["task_admission"].as_str() == Some(crate::standalone_execution::WORKER);
    let owns_agent = if !global || standalone {
        // Agent ownership can change independently of the Task while waiting
        // on its lock. Hold the verified assignment through admission.
        let managed = query_scalar::<_, i32>(
            "SELECT id FROM public.agents
             WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(task_row.try_get::<i32, _>("agent_id")?)
        .bind(user)
        .fetch_optional(&mut *db)
        .await?;
        if !global && managed.is_none() {
            return Ok(Outcome::NotFound);
        }
        managed.is_some()
    } else {
        false
    };

    let Some(lease) = task_row.try_get::<Option<&str>, _>("lease")? else {
        return Ok(Outcome::Unavailable);
    };
    if task_row.try_get::<&str, _>("status")? != "EXEC"
        || !task_row.try_get::<bool, _>("lease_live")?
        || task_row.try_get::<bool, _>("paused")?
        || task_row.try_get::<bool, _>("cancel_requested")?
        || identity["driver_code"].as_str().is_none_or(str::is_empty)
        || identity["call_recovery"].as_bool() != Some(true)
        || identity["local_interrupt"].as_bool() != Some(true)
        || !identity["request_run_id"]
            .as_str()
            .is_some_and(|run| !run.is_empty())
    {
        return Ok(Outcome::Unavailable);
    }
    if identity["request_run_id"].as_str() != Some(command.run_id.as_str()) {
        return Ok(Outcome::Stale);
    }

    // Same lock order as the worker: Task, then its still-open attempt.
    let attempt = query(
        "SELECT id::text AS id, (data->'call_recovery')::text AS recovery
         FROM public.task_attempts
         WHERE task_id=$1::text::uuid AND lease_token=$2::text::uuid AND finished_at IS NULL
         FOR UPDATE",
    )
    .bind(task)
    .bind(lease)
    .fetch_optional(&mut *db)
    .await?;
    let Some(attempt) = attempt else {
        return Ok(Outcome::Unavailable);
    };
    let current = receipt(&decode(attempt.try_get("recovery")?)?, &command.run_id);
    if let Some(current) = current {
        if current.request_id == command.request_id {
            return Ok(Outcome::Receipt(current));
        }
        if current.version != command.expected_control_version || current.state == State::Requested
        {
            return Ok(Outcome::Stale);
        }
    } else if command.expected_control_version != 0 {
        return Ok(Outcome::Stale);
    }
    let Some(version) = command.expected_control_version.checked_add(1) else {
        return Ok(Outcome::Stale);
    };

    let receipt = Receipt {
        run_id: command.run_id,
        request_id: command.request_id,
        version,
        state: State::Requested,
    };
    let mut fields = json!({"call_recovery": &receipt});
    if standalone {
        fields[AUTHORITY_KEY] = serde_json::to_value(Authority {
            user_id: user,
            role_id: actor.role_id,
            assignment_id: actor.assignment_id,
            // Owning an Agent is sufficient on its own. Do not bind a
            // concurrent global grant unless admission depended on it.
            global: !owns_agent,
            credential: actor.bound_credential().clone(),
            lease_token: lease.to_owned(),
            run_id: receipt.run_id.clone(),
            request_id: receipt.request_id.clone(),
            version,
        })
        .map_err(invalid_persistence)?;
    }
    let stored = query(
        "UPDATE public.task_attempts
         SET data=COALESCE(NULLIF(data, 'null'::jsonb), '{}'::jsonb) || $2::text::jsonb
         WHERE id=$1::text::uuid AND (data IS NULL OR jsonb_typeof(data) IN ('null','object'))",
    )
    .bind(attempt.try_get::<&str, _>("id")?)
    .bind(fields.to_string())
    .execute(db)
    .await?;
    if stored.rows_affected() != 1 {
        return Err(Error::Protocol("invalid attempt recovery storage".into()));
    }
    Ok(Outcome::Receipt(receipt))
}

fn decode(value: Option<&str>) -> Result<Value, Error> {
    value.map_or(Ok(Value::Null), |raw| {
        serde_json::from_str(raw).map_err(invalid_persistence)
    })
}

fn invalid_persistence(_: serde_json::Error) -> Error {
    Error::Protocol("invalid attempt recovery projection".into())
}
