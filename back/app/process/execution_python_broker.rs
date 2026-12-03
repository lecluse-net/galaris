//! One explicit, already-authorized Service read for a native Python activity.
//!
//! The Process journal owns the intent, single dispatch and replayable reply.
//! Services owns account resolution, function policy, HTTP and redaction.

use std::time::Duration;

use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool, Postgres, Row, Transaction, query, query_scalar};
use galaris_params::ParameterEncryption;
use galaris_services::mcp_read::{AdmittedRead, Binding, ReadScope};
use galaris_services::rest_read::{self, PreparedRead};
use serde_json::{Map, Value, json};

use crate::{
    execution_access::{self, Caller},
    execution_python::{defer, finish_stop, start_stop},
    execution_python_mcp as mcp,
    execution_run::{PROFILE, digest, event},
    remote_python::{CapabilityCall, Fault, RemotePythonRunner, Status, canonical_id},
    remote_python_activity::Target,
};

type Tx<'a> = Transaction<'a, Postgres>;

const LIMIT: usize = 128_000;
const READ_DEADLINE: Duration = Duration::from_secs(4);
const OUTCOME_UNKNOWN: &str = "effect_outcome_unknown";
const REVOKED: &str = "capability_authorization_revoked";

/// Called only under the run fence and after checking the frozen declaration.
pub(crate) async fn stage(
    db: &mut Tx<'_>,
    target: &Target,
    alias: &str,
    kind: &str,
    operation: &str,
    handles: &Map<String, Value>,
    call: &CapabilityCall,
) -> Result<bool, Error> {
    if handles.get(alias).and_then(Value::as_str) != Some(call.handle.as_str()) {
        return Ok(false);
    }
    let signature_content = serde_json::to_value(call)
        .map_err(|_| Error::Protocol("invalid Python capability frame".into()))?;
    if !fits(&signature_content) {
        return Ok(false);
    }
    let signature = digest(&signature_content)?;
    let Some(row) = query(
        "SELECT a.id::text,a.status,a.receipt,n.node_key FROM public.process_node_attempts a
         JOIN public.process_node_runs n ON n.id=a.node_run_id
         WHERE n.id=$1::text::uuid AND a.number=1 FOR UPDATE OF a",
    )
    .bind(&target.occurrence_id)
    .fetch_optional(&mut **db)
    .await?
    else {
        return Ok(false);
    };
    let attempt: &str = row.try_get("id")?;
    let status: &str = row.try_get("status")?;
    let node: &str = row.try_get("node_key")?;
    let receipt: Option<Value> = row.try_get("receipt")?;
    if status != "intent" || receipt.is_some() {
        // A replay of this exact call is harmless even while the guest is
        // consuming the durable reply. A second call or an edited replay is
        // outside this profile and must never reach Services.
        return Ok(matches!(
            status,
            "broker_ready" | "started" | "broker_returned" | "broker_acknowledged"
        ) && receipt.is_some_and(|receipt| {
            receipt["call"] == call.id && receipt["signature"] == signature
        }));
    }
    let mut receipt = json!({
        "call":call.id, "signature":signature, "calls":[call.id], "capability":alias,
        "arguments":call.arguments,
    });
    match kind {
        "rest" => receipt["service"] = json!(operation),
        "mcp" => {
            receipt["kind"] = json!(kind);
            receipt["operation"] = json!(operation);
        }
        _ => return Ok(false),
    }
    query("UPDATE public.process_node_attempts SET status='broker_ready',receipt=$2 WHERE id=$1::text::uuid")
        .bind(attempt).bind(receipt).execute(&mut **db).await?;
    event(
        db,
        &target.run_id,
        &format!("broker-intent:{attempt}:{}", call.id),
        "native",
        "python.capability.intent",
        json!({"node":node,"capability":alias,"kind":kind}),
    )
    .await?;
    Ok(true)
}

fn fits(value: &Value) -> bool {
    serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= LIMIT)
}

struct Marking {
    attempt: String,
    state: String,
    node: String,
    receipt: Value,
    job: Value,
    process: i32,
    agent: i32,
    user: Option<i32>,
    role: Option<Value>,
    expired: bool,
}

async fn lock(db: &mut Tx<'_>, target: &Target) -> Result<Option<Marking>, Error> {
    let row = query(
        "SELECT a.id::text AS attempt,a.status AS state,a.receipt,n.node_key,
                n.context#>'{code_jobs,activity}' AS job,r.process_id,r.launcher_agent_id,r.requester_user_id,
                r.launch_snapshot->'isolated_python_role_id' AS role,
                CASE WHEN pg_input_is_valid(n.context#>>'{code_jobs,activity,created}','timestamptz')
                  THEN clock_timestamp()>=(n.context#>>'{code_jobs,activity,created}')::timestamptz+interval '15 minutes'
                  ELSE true END AS expired
         FROM public.process_runs r
         JOIN public.process_node_runs n ON n.run_id=r.id AND n.id=$3::text::uuid
         JOIN public.process_node_attempts a ON a.node_run_id=n.id AND a.number=1
         WHERE r.id=$1::text::uuid AND r.status='running' AND r.deleted_at IS NULL
           AND r.engine_metadata#>>'{native,execution_profile}'=$4
           AND r.engine_metadata#>>'{native,lease}'=$2
           AND (r.engine_metadata#>>'{native,lease_until}')::timestamptz>clock_timestamp()
           AND n.status='waiting' AND a.status IN ('broker_ready','started','broker_returned','broker_acknowledged')
         FOR UPDATE OF r,n,a",
    ).bind(&target.run_id).bind(&target.lease).bind(&target.occurrence_id).bind(PROFILE)
        .fetch_optional(&mut **db).await?;
    row.map(|row| {
        Ok(Marking {
            attempt: row.try_get("attempt")?,
            state: row.try_get("state")?,
            node: row.try_get("node_key")?,
            receipt: row.try_get("receipt")?,
            job: row.try_get("job")?,
            process: row.try_get("process_id")?,
            agent: row.try_get("launcher_agent_id")?,
            user: row.try_get("requester_user_id")?,
            role: row.try_get("role")?,
            expired: row.try_get("expired")?,
        })
    })
    .transpose()
}

fn rest_arguments(mark: &Marking) -> Option<Value> {
    let request = mark.receipt["arguments"].as_object()?;
    // The guest supplies only arguments for the declared read. No request
    // body, origin, routing headers, credentials, Service or account choice.
    if request
        .keys()
        .any(|key| !matches!(key.as_str(), "method" | "path" | "params"))
    {
        return None;
    }
    let service = mark.receipt["service"].as_str()?;
    Some(json!({"service_code":service,"request":request}))
}

async fn authority(db: &mut Tx<'_>, mark: &Marking) -> Result<bool, Error> {
    let (Some(user), Some(role)) = (mark.user, &mark.role) else {
        return Ok(false);
    };
    let role = if role.is_null() {
        None
    } else {
        let Some(role) = role
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0)
        else {
            return Ok(false);
        };
        Some(role)
    };
    query("SELECT pg_catalog.pg_advisory_xact_lock_shared(1195656264,0)")
        .execute(&mut **db)
        .await?;
    let launch = lock_effective_privilege(db, user, role, "PROCESS_LAUNCH").await?;
    let process_admin = lock_effective_privilege(db, user, role, "PROCESS_ADMIN").await?;
    if !launch && !process_admin {
        return Ok(false);
    }
    let manages_all_agents = lock_effective_privilege(db, user, role, "AGENT_MANAGE_ALL").await?;
    let caller = Caller {
        user,
        process_admin,
        manages_all_agents,
    };
    Ok(
        execution_access::managed_agent(db, &caller, mark.agent, true).await?
            && execution_access::allowed(db, mark.process, &caller, None, false).await?,
    )
}

enum Read {
    Rest(PreparedRead),
    Mcp(Binding),
}

async fn permitted(
    db: &mut Tx<'_>,
    mark: &Marking,
    encryption: Option<&ParameterEncryption>,
    pinned: bool,
) -> Result<Option<Read>, Error> {
    if !authority(db, mark).await? {
        return Ok(None);
    }
    match mark.receipt.get("kind").and_then(Value::as_str) {
        None => {
            let Some(arguments) = rest_arguments(mark) else {
                return Ok(None);
            };
            let expected = account(mark, "connection_id");
            if pinned && expected.is_none() {
                return Ok(None);
            }
            match rest_read::prepare_bound(db, mark.agent, arguments, encryption, expected).await {
                Ok(read) => Ok(Some(Read::Rest(read))),
                Err(rest_read::Rejection::Storage) => Err(Error::Protocol(
                    "cannot verify REST Service authority".into(),
                )),
                Err(_) => Ok(None),
            }
        }
        Some("mcp") => {
            let Some(operation) = mark.receipt["operation"].as_str() else {
                return Ok(None);
            };
            let expected = account(mark, "connection_id")
                .zip(account(mark, "service_id"))
                .map(|(connection_id, service_id)| ReadScope {
                    connection_id,
                    service_id,
                });
            if pinned && expected.is_none() {
                return Ok(None);
            }
            Ok(
                mcp::prepare(db, mark.agent, operation, encryption, expected)
                    .await?
                    .map(Read::Mcp),
            )
        }
        _ => Ok(None),
    }
}

fn account(mark: &Marking, key: &str) -> Option<i32> {
    mark.receipt[key]
        .as_i64()
        .and_then(|id| i32::try_from(id).ok())
        .filter(|id| *id > 0)
}

async fn save(
    db: &mut Tx<'_>,
    target: &Target,
    mut mark: Marking,
    reply: Value,
) -> Result<(), Error> {
    let call = mark.receipt["call"].as_str().unwrap_or_default().to_owned();
    let status = reply["status"].clone();
    mark.receipt["reply_sha256"] = json!(digest(&reply)?);
    mark.receipt["reply_status"] = status.clone();
    mark.receipt["reply"] = reply;
    query("UPDATE public.process_node_attempts SET status='broker_returned',receipt=$2 WHERE id=$1::text::uuid")
        .bind(&mark.attempt).bind(&mark.receipt).execute(&mut **db).await?;
    event(
        db,
        &target.run_id,
        &format!("broker-receipt:{}:{call}", mark.attempt),
        "native",
        "python.capability.receipt",
        json!({"node":mark.node,"capability":mark.receipt["capability"],"status":status}),
    )
    .await
}

fn rejected() -> Value {
    json!({"status":"rejected","error":"Service rejected the capability call"})
}

async fn stop(db: &mut Tx<'_>, target: &Target, code: &'static str) -> Result<(), Error> {
    start_stop(db, &target.run_id, Some(code)).await?;
    defer(db, &target.run_id, 0).await
}

fn matches_stage(current: &Marking, before: &Marking, state: &str) -> bool {
    current.attempt == before.attempt && current.state == state && current.receipt == before.receipt
}

async fn reject_ready(db: &mut Tx<'_>, target: &Target, current: Marking) -> Result<(), Error> {
    save(db, target, current, rejected()).await?;
    defer(db, &target.run_id, 0).await
}

async fn started(db: &mut Tx<'_>, mark: &Marking) -> Result<(), Error> {
    query("UPDATE public.process_node_attempts SET status='started',receipt=$2 WHERE id=$1::text::uuid")
        .bind(&mark.attempt).bind(&mark.receipt).execute(&mut **db).await?;
    Ok(())
}

async fn admit_discovered(
    pool: &PgPool,
    target: &Target,
    mark: &Marking,
    admitted: &AdmittedRead,
    encryption: Option<&ParameterEncryption>,
) -> Result<Option<Binding>, Error> {
    let mut tx = pool.begin().await?;
    let Some(current) = lock(&mut tx, target)
        .await?
        .filter(|current| matches_stage(current, mark, "broker_ready"))
    else {
        tx.commit().await?;
        return Ok(None);
    };
    if !current.expired
        && let Some(Read::Mcp(binding)) = permitted(&mut tx, &current, encryption, true).await?
        && admitted.matches(&binding)
    {
        started(&mut tx, &current).await?;
        tx.commit().await?;
        return Ok(Some(binding));
    }
    reject_ready(&mut tx, target, current).await?;
    tx.commit().await?;
    Ok(None)
}

async fn settle_dispatch(
    pool: &PgPool,
    target: &Target,
    mark: &Marking,
    returned: Result<Option<Value>, ()>,
    encryption: Option<&ParameterEncryption>,
) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    if let Some(current) = lock(&mut tx, target)
        .await?
        .filter(|current| matches_stage(current, mark, "started"))
    {
        match returned {
            Ok(output)
                if permitted(&mut tx, &current, encryption, true)
                    .await?
                    .is_some() =>
            {
                let reply = output
                    .map(|output| json!({"status":"completed","output":output}))
                    .filter(fits)
                    .unwrap_or_else(rejected);
                save(&mut tx, target, current, reply).await?;
                defer(&mut tx, &target.run_id, 0).await?;
            }
            Ok(_) => stop(&mut tx, target, REVOKED).await?,
            Err(()) => stop(&mut tx, target, OUTCOME_UNKNOWN).await?,
        }
    }
    tx.commit().await
}

async fn send_mcp(
    pool: &PgPool,
    target: &Target,
    mark: &Marking,
    binding: Binding,
    encryption: Option<&ParameterEncryption>,
) -> Result<(), Error> {
    let admitted = match mcp::discover(binding, mark.receipt["arguments"].clone()).await {
        Ok(read) => read,
        Err(_) => {
            // Metadata access never issued tools/call. Rejection can be
            // replayed like any other recorded response without a tool read.
            let mut tx = pool.begin().await?;
            if let Some(current) = lock(&mut tx, target)
                .await?
                .filter(|current| matches_stage(current, mark, "broker_ready"))
            {
                reject_ready(&mut tx, target, current).await?;
            }
            return tx.commit().await;
        }
    };
    match admit_discovered(pool, target, mark, &admitted, encryption).await {
        Ok(Some(binding)) => {
            let returned = admitted
                .execute(binding)
                .await
                .map(mcp::output)
                .map_err(|_| ());
            settle_dispatch(pool, target, mark, returned, encryption).await
        }
        result => {
            admitted.close().await;
            result.map(|_| ())
        }
    }
}

/// Progress the journal before polling another runner observation. A worker
/// commits ownership of the one upstream read before issuing it. A successor
/// can replay only a recorded reply, never a read with unknown outcome.
pub(crate) async fn advance(
    pool: &PgPool,
    target: &Target,
    runner: &RemotePythonRunner,
    encryption: Option<&ParameterEncryption>,
) -> Result<bool, Error> {
    let mut tx = pool.begin().await?;
    let Some(mut mark) = lock(&mut tx, target).await? else {
        tx.commit().await?;
        return Ok(false);
    };
    if mark.job["runner"] != runner.identity() || mark.state == "broker_acknowledged" {
        tx.commit().await?;
        return Ok(false);
    }
    match mark.state.as_str() {
        "started" => {
            stop(&mut tx, target, OUTCOME_UNKNOWN).await?;
            tx.commit().await?;
        }
        "broker_ready" => {
            let prepared = if mark.expired {
                None
            } else {
                permitted(&mut tx, &mark, encryption, false).await?
            };
            let Some(prepared) = prepared else {
                reject_ready(&mut tx, target, mark).await?;
                tx.commit().await?;
                return Ok(true);
            };
            match prepared {
                Read::Rest(read) => {
                    mark.receipt["connection_id"] = json!(read.connection_id());
                    started(&mut tx, &mark).await?;
                    tx.commit().await?;
                    let returned = match tokio::time::timeout(READ_DEADLINE, read.send()).await {
                        Ok(Ok(response)) => Ok(serde_json::to_value(response).ok()),
                        _ => Err(()),
                    };
                    settle_dispatch(pool, target, &mark, returned, encryption).await?;
                }
                Read::Mcp(binding) => {
                    let scope = binding.scope();
                    mark.receipt["connection_id"] = json!(scope.connection_id);
                    mark.receipt["service_id"] = json!(scope.service_id);
                    query("UPDATE public.process_node_attempts SET receipt=$2 WHERE id=$1::text::uuid")
                        .bind(&mark.attempt).bind(&mark.receipt).execute(&mut *tx).await?;
                    tx.commit().await?;
                    send_mcp(pool, target, &mark, binding, encryption).await?;
                }
            }
        }
        "broker_returned" => {
            let call = mark.receipt["call"]
                .as_str()
                .filter(|value| canonical_id(value));
            let invocation = mark.job["id"].as_str().filter(|value| canonical_id(value));
            let (Some(call), Some(invocation), Some(reply)) =
                (call, invocation, mark.receipt.get("reply"))
            else {
                stop(&mut tx, target, "remote_python_protocol").await?;
                tx.commit().await?;
                return Ok(true);
            };
            if reply["status"] == "completed" {
                let approved =
                    !mark.expired && permitted(&mut tx, &mark, encryption, true).await?.is_some();
                if !approved {
                    stop(&mut tx, target, REVOKED).await?;
                    tx.commit().await?;
                    return Ok(true);
                }
            }
            tx.commit().await?;
            let result = runner.reply(invocation, call, reply).await;
            let mut tx = pool.begin().await?;
            if let Some(current) = lock(&mut tx, target).await?
                && current.attempt == mark.attempt
                && current.state == "broker_returned"
                && current.receipt == mark.receipt
            {
                match result {
                    Ok(observation) if observation.status != Status::Unknown => {
                        query("UPDATE public.process_node_attempts SET status='broker_acknowledged' WHERE id=$1::text::uuid")
                            .bind(&mark.attempt).execute(&mut *tx).await?;
                        defer(&mut tx, &target.run_id, 75).await?;
                    }
                    Err(Fault::RemotePythonUnreachable) => {
                        defer(&mut tx, &target.run_id, 350).await?
                    }
                    _ => stop(&mut tx, target, "remote_python_protocol").await?,
                }
            }
            tx.commit().await?;
        }
        _ => {
            tx.commit().await?;
            return Ok(false);
        }
    }
    Ok(true)
}

/// The script can continue after receiving data. Recheck live authority
/// before its final output becomes part of the public Process data.
pub(crate) async fn protect_result(
    db: &mut Tx<'_>,
    target: &Target,
    encryption: Option<&ParameterEncryption>,
) -> Result<bool, Error> {
    let terminal: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.process_node_runs n WHERE n.id=$1::text::uuid
           AND n.context#>'{code_jobs,activity,stopped}'='true'::jsonb
           AND n.context#>>'{code_jobs,activity,status}'='success')",
    )
    .bind(&target.occurrence_id)
    .fetch_one(&mut **db)
    .await?;
    if !terminal {
        return Ok(false);
    }
    let Some(mark) = lock(db, target).await? else {
        return Ok(false);
    };
    let code = if mark.state != "broker_acknowledged" {
        Some("remote_python_protocol")
    } else if mark.receipt["reply_status"] != "completed" {
        None
    } else if permitted(db, &mark, encryption, true).await?.is_some() {
        None
    } else {
        Some(REVOKED)
    };
    if let Some(code) = code {
        query(
            "UPDATE public.process_node_runs SET context=context#-'{code_jobs,activity,result}'
               WHERE id=$1::text::uuid",
        )
        .bind(&target.occurrence_id)
        .execute(&mut **db)
        .await?;
        finish_stop(db, &target.run_id, Some(code)).await?;
        return Ok(true);
    }
    Ok(false)
}
