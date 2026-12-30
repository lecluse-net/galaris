//! Human n8n starts. Only retry failures known to precede the webhook.
//! Once a delivery may have happened, a callback or observation must settle it.
use std::{collections::BTreeMap, time::Instant};

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{
    external_admission::{eligible, validate_origin},
    external_callback as callback,
    external_worker::{PENDING, SCOPE, START_TIMEOUT, timeout},
    metrics,
};
use crate::{
    bridge::n8n,
    core::{
        http::{ApiError, AppState},
        params,
    },
};

mod files;
#[cfg(test)]
#[path = "tests/external_dispatch/mod.rs"]
pub(super) mod tests;

const JOB: &str = "SELECT j.id,j.run_id,j.created_at,j.locked_at,r.status,r.launcher_agent_id,
          r.requester_user_id,r.process_id,r.correlation_id,r.callback_token,r.engine_run_id,
          r.work_id,r.await_work_id,r.parent_run_id,r.root_run_id,r.caller_node_attempt_id,
          r.launch_snapshot,coalesce(r.launch_snapshot->>'workflow_id','') AS workflow
         FROM public.process_start_jobs j JOIN public.process_runs r ON r.id=j.run_id";

#[derive(FromRow, PartialEq)]
struct Job {
    id: i32,
    run_id: Uuid,
    created_at: DateTime<Utc>,
    locked_at: Option<DateTime<Utc>>,
    status: String,
    launcher_agent_id: i32,
    requester_user_id: Option<i32>,
    process_id: i32,
    work_id: Option<Uuid>,
    await_work_id: Option<Uuid>,
    parent_run_id: Option<Uuid>,
    root_run_id: Option<Uuid>,
    caller_node_attempt_id: Option<Uuid>,
    correlation_id: String,
    callback_token: String,
    engine_run_id: Option<String>,
    launch_snapshot: Value,
    workflow: String,
}

#[derive(Deserialize)]
struct Launch {
    version: i32,
    workflow_id: String,
    service_code: String,
    #[serde(rename = "process_label")]
    _label: String,
    input: Map<String, Value>,
    files: Vec<Value>,
    // A missing binding must not silently broaden a role-specific launch to
    // every assignment. Admission persists an explicit null for unscoped users.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    external_dispatch_role_id: Option<i32>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    external_dispatch_work_id: Option<Uuid>,
    external_dispatch_retry_source: Option<Uuid>,
}

#[cfg(test)]
pub(crate) async fn check_scheduled_delivery(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<bool, ApiError> {
    let job = sqlx::query_as::<_, Job>(sqlx::AssertSqlSafe(format!(
        "{JOB} WHERE {SCOPE} AND r.id=$1 AND j.status='pending' FOR UPDATE OF j,r"
    )))
    .bind(run)
    .fetch_one(&mut **tx)
    .await?;
    let launch = Launch::deserialize(&job.launch_snapshot).map_err(|_| ApiError::internal())?;
    authorized(tx, &job, &launch).await
}

async fn authorized(
    tx: &mut Transaction<'_, Postgres>,
    job: &Job,
    launch: &Launch,
) -> Result<bool, ApiError> {
    if job.launch_snapshot["calendar_trigger"] == true {
        let (Ok(trigger), Some(by_agent)) = (
            serde_json::from_value::<Uuid>(job.launch_snapshot["calendar_trigger_id"].clone()),
            job.launch_snapshot["scheduled_by_agent"].as_bool(),
        ) else {
            return Ok(false);
        };
        return Ok(job.launch_snapshot["calendar_dispatch_runtime"] == "rust"
            && job.launch_snapshot["scheduled_definition_id"] == job.process_id
            && job.work_id.is_none()
            && job.await_work_id.is_none()
            && job.parent_run_id.is_none()
            && job.root_run_id.is_none()
            && job.caller_node_attempt_id.is_none()
            && launch.external_dispatch_retry_source.is_none()
            && launch.external_dispatch_role_id.is_none()
            && launch.external_dispatch_work_id.is_none()
            && launch.files.is_empty()
            && launch.input.is_empty()
            && crate::app::calendar::owns_process(
                tx,
                job.launcher_agent_id,
                job.process_id,
                trigger,
                job.run_id,
                by_agent,
            )
            .await?
            && super::scheduled_admission::visible_definition(
                tx,
                job.launcher_agent_id,
                job.process_id,
                by_agent,
            )
            .await?
            .is_some_and(|row| row.engine == "n8n" && row.workflow == launch.workflow_id)
            && eligible(tx, job.launcher_agent_id, &launch.workflow_id)
                .await?
                .is_some_and(|(id, _)| id == job.process_id));
    }
    if job.launch_snapshot["goal_cycle"] == true {
        return Ok(job.launch_snapshot["goal_dispatch_runtime"] == "rust"
            && job.launch_snapshot["scheduled_definition_id"] == job.process_id
            && job.work_id.is_none()
            && job.parent_run_id.is_none()
            && job.root_run_id.is_none()
            && job.caller_node_attempt_id.is_none()
            && launch.external_dispatch_retry_source.is_none()
            && launch.external_dispatch_role_id.is_none()
            && launch.external_dispatch_work_id.is_none()
            && launch.files.is_empty()
            && launch.input.is_empty()
            && crate::app::goal::owns_run(tx, job.launcher_agent_id, job.run_id).await?
            && eligible(tx, job.launcher_agent_id, &launch.workflow_id)
                .await?
                .is_some_and(|(id, _)| id == job.process_id));
    }
    let Some(user) = job.requester_user_id else {
        return Ok(false);
    };
    let role = launch.external_dispatch_role_id;
    // Admission alone writes this binding. An ordinary launch can choose an
    // idempotency key starting with "retry:" but must retain PROCESS_LAUNCH.
    let grants = if launch.external_dispatch_retry_source.is_some() {
        super::external_refresh::CONTROL
    } else {
        &["PROCESS_LAUNCH"]
    };
    let granted = super::run_access::Grants::lock_execution(tx, user, role).await?;
    if !granted.any(grants) {
        return Ok(false);
    }
    let (global, _) = granted.management();
    let owner = crate::app::agent::lock_manager(tx, job.launcher_agent_id).await?;
    if !owner.is_some_and(|id| global || id == user) {
        return Ok(false);
    }
    if job.work_id != launch.external_dispatch_work_id
        || !eligible(tx, job.launcher_agent_id, &launch.workflow_id)
            .await?
            .is_some_and(|(id, _)| id == job.process_id)
    {
        return Ok(false);
    }
    let origin = if let Some(work) = job.work_id {
        if !crate::app::work::lock_process_origin(
            tx,
            user,
            role,
            work,
            job.launcher_agent_id,
            false,
        )
        .await?
        {
            return Ok(false);
        }
        match validate_origin(tx, work, job.launcher_agent_id).await {
            Ok(origin) => origin,
            Err(error) if error.status().is_client_error() => return Ok(false),
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    if origin.map(|v| v.0) != job.parent_run_id
        || origin.map(|v| v.1) != job.root_run_id
        || origin.map(|v| v.2) != job.caller_node_attempt_id
    {
        return Ok(false);
    }
    files::validate(tx, job.launcher_agent_id, job.run_id, &launch.files).await
}

async fn close(db: &mut PgConnection, id: i32, status: &str) -> Result<(), ApiError> {
    sqlx::query("UPDATE public.process_start_jobs SET status=$2,locked_at=NULL WHERE id=$1")
        .bind(id)
        .bind(status)
        .execute(db)
        .await?;
    Ok(())
}

// Never undo a final outcome because a Work lease delayed notification. The
// monitor can resume unresolved terminal waits independently of delivery.
async fn commit_outcome(
    tx: Transaction<'_, Postgres>,
    state: &AppState,
    job: &Job,
) -> Result<bool, ApiError> {
    tx.commit().await?;
    if job.await_work_id.is_some() {
        let mut wait = state.pool.begin().await?;
        callback::resolve(&mut wait, job.run_id).await?;
        wait.commit().await?;
    }
    Ok(true)
}

// Discovery made no external change. Reclaim the exact job before the
// irreversible POST and discard stale headers and file capabilities.
async fn authorize_delivery(
    state: &AppState,
    job: &mut Job,
    attempt: i32,
    launch: &Launch,
    settings: &BTreeMap<String, Option<String>>,
    resources_available: bool,
) -> Result<bool, ApiError> {
    let mut tx = state.pool.begin().await?;
    let current = sqlx::query_as::<_, Job>(sqlx::AssertSqlSafe(format!(
        "{JOB} WHERE {SCOPE} AND j.id=$1 AND j.run_id=$2 AND j.status='pending'
            AND j.attempts=$3 AND j.locked_at=$4 FOR UPDATE OF j,r"
    )))
    .bind(job.id)
    .bind(job.run_id)
    .bind(attempt)
    .bind(job.locked_at)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current) = current else {
        return Ok(false);
    };
    // A caller can attach an await to the same idempotent invocation.
    job.await_work_id = current.await_work_id;
    if current.status != "queued" || current.engine_run_id.is_some() {
        close(
            &mut tx,
            job.id,
            if current.status == "cancelled" {
                "cancelled"
            } else {
                "done"
            },
        )
        .await?;
    } else if current != *job || !authorized(&mut tx, &current, launch).await? {
        fail(&mut tx, job, revoked(job), false).await?;
    } else if !resources_available {
        fail(&mut tx, job, "process_file_unavailable", false).await?;
    } else if params::lock_stored_values(&mut tx, n8n::LAUNCH_SETTINGS).await? != *settings {
        fail(&mut tx, job, "configuration_changed", false).await?;
    } else {
        tx.commit().await?;
        return Ok(true);
    }
    commit_outcome(tx, state, job).await?;
    Ok(false)
}

pub(super) async fn dispatch(
    state: &AppState,
    app_host: &str,
    job_id: i32,
) -> Result<bool, ApiError> {
    let mut tx = state.pool.begin().await?;
    // Discovery can use the cached timeout. Recheck before expiring a claim.
    let seconds = timeout(params::stored_value_in(&mut *tx, START_TIMEOUT).await?)?;
    let Some(mut job) = sqlx::query_as::<_, Job>(sqlx::AssertSqlSafe(format!(
        "{JOB} WHERE j.id=$2 AND {SCOPE} AND {PENDING} FOR UPDATE OF j,r SKIP LOCKED"
    )))
    .bind(seconds)
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    metrics::start_job_lag((Utc::now() - job.created_at).num_milliseconds() as f64 / 1000.);
    if job.status != "queued" {
        close(
            &mut tx,
            job.id,
            if job.status == "cancelled" {
                "cancelled"
            } else {
                "done"
            },
        )
        .await?;
        return commit_outcome(tx, state, &job).await;
    }
    // A worker may have died after n8n received the webhook but before it
    // stored the receipt. An expired claim is not permission to resend it.
    if job.locked_at.is_some() || job.engine_run_id.is_some() {
        fail(&mut tx, &job, "start_interrupted", true).await?;
        return commit_outcome(tx, state, &job).await;
    }
    let (attempt, locked): (i32, DateTime<Utc>) = sqlx::query_as(
        "UPDATE public.process_start_jobs SET attempts=attempts+1,locked_at=clock_timestamp()
         WHERE id=$1 RETURNING attempts,locked_at",
    )
    .bind(job.id)
    .fetch_one(&mut *tx)
    .await?;
    job.locked_at = Some(locked);
    let Ok(mut launch) = Launch::deserialize(&job.launch_snapshot) else {
        fail(&mut tx, &job, "invalid_launch_snapshot", false).await?;
        return commit_outcome(tx, state, &job).await;
    };
    let Some(_) = files::project(&launch.files).filter(|_| {
        launch.version == 1
            && launch.service_code == n8n::SERVICE_CODE
            && !launch.workflow_id.is_empty()
    }) else {
        fail(&mut tx, &job, "invalid_launch_snapshot", false).await?;
        return commit_outcome(tx, state, &job).await;
    };
    if !authorized(&mut tx, &job, &launch).await? {
        fail(&mut tx, &job, revoked(&job), false).await?;
        return commit_outcome(tx, state, &job).await;
    }
    let settings = params::lock_stored_values(&mut tx, n8n::LAUNCH_SETTINGS).await?;
    tx.commit().await?;

    let started = Instant::now();
    let reference = n8n::RunReference {
        id: job.run_id,
        engine_run_id: None,
        correlation_id: &job.correlation_id,
        callback_token: &job.callback_token,
    };
    let result = match n8n::prepare_launch(state.encryption.as_deref(), &settings, app_host) {
        Ok(engine) => match engine.prepare_start(&launch.workflow_id, &reference).await {
            Ok(prepared) => {
                let ready =
                    Box::pin(files::describe(state, &mut job, attempt, &mut launch.files)).await?;
                if !authorize_delivery(state, &mut job, attempt, &launch, &settings, ready).await? {
                    return Ok(true);
                }
                let files = files::project(&launch.files).ok_or_else(ApiError::internal)?;
                engine.deliver_start(prepared, launch.input, &files).await
            }
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    let elapsed = started.elapsed();
    let mut tx = state.pool.begin().await?;
    let current: Option<(String, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT r.status,r.engine_run_id FROM public.process_start_jobs j
         JOIN public.process_runs r ON r.id=j.run_id
         WHERE {SCOPE} AND j.id=$1 AND j.run_id=$2 AND j.status='pending'
           AND j.attempts=$3 AND j.locked_at=$4 FOR UPDATE OF j,r"
    )))
    .bind(job.id)
    .bind(job.run_id)
    .bind(attempt)
    // Provider lookups may have renewed the claim before delivery.
    .bind(job.locked_at)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((status, remote)) = current else {
        return Ok(true);
    };
    if status != "queued" || remote.is_some() {
        // Preserve the authoritative callback, including when a late POST failed.
        let (kind, payload) = match result {
            Ok(receipt) => {
                // Progress can precede the start receipt without carrying an
                // execution id. Retain the missing polling key, never replace
                // a callback's id, status, snapshot or business output.
                if matches!(
                    status.as_str(),
                    "running" | "waiting" | "unknown" | "cancelling"
                ) && remote.is_none()
                {
                    sqlx::query("UPDATE public.process_runs SET engine_run_id=$2,updated_at=clock_timestamp()
                         WHERE id=$1 AND engine_run_id IS NULL")
                        .bind(job.run_id).bind(&receipt.engine_run_id).execute(&mut *tx).await?;
                    callback::notify(&mut tx, job.run_id, &status).await?;
                }
                (
                    "engine.start.accepted",
                    json!({"engine_run_id":receipt.engine_run_id,"status_preserved":status}),
                )
            }
            Err(error) => (
                "engine.start.failed",
                json!({"code":error.code,"status_preserved":status}),
            ),
        };
        callback::append(&mut tx, job.run_id, kind, "galaris", None, payload).await?;
        close(&mut tx, job.id, "done").await?;
    } else {
        match result {
            Ok(receipt) => {
                accept(&mut tx, &job, receipt).await?;
                metrics::start_latency(n8n::SERVICE_CODE, elapsed.as_secs_f64());
            }
            Err(error) => {
                if error.code == "engine_timeout" {
                    metrics::start_timeout(n8n::SERVICE_CODE);
                }
                if error.webhook_attempted {
                    fail(&mut tx, &job, error.code, true).await?;
                } else if error.retryable {
                    retry(&mut tx, &job, attempt, error.code).await?;
                } else {
                    fail(&mut tx, &job, error.code, false).await?;
                }
            }
        }
    }
    commit_outcome(tx, state, &job).await
}

async fn accept(
    tx: &mut Transaction<'_, Postgres>,
    job: &Job,
    receipt: n8n::StartReceipt,
) -> Result<(), ApiError> {
    let raw = callback::clean(receipt.raw, callback::limit(tx).await?)?;
    sqlx::query("UPDATE public.process_runs SET engine_run_id=$2,raw_snapshot=$3 WHERE id=$1")
        .bind(job.run_id)
        .bind(&receipt.engine_run_id)
        .bind(raw)
        .execute(&mut **tx)
        .await?;
    callback::transition(
        tx,
        job.run_id,
        "running",
        "engine.start.accepted",
        "galaris",
        json!({"engine_run_id":receipt.engine_run_id}),
    )
    .await?;
    close(tx, job.id, "done").await?;
    callback::notify(tx, job.run_id, "running").await
}

fn revoked(job: &Job) -> &'static str {
    if job.launch_snapshot["goal_cycle"] == true {
        "goal_process_unavailable"
    } else {
        "authorization_invalidated"
    }
}

async fn fail(
    tx: &mut Transaction<'_, Postgres>,
    job: &Job,
    code: &str,
    uncertain: bool,
) -> Result<(), ApiError> {
    let (status, kind) = if uncertain {
        ("unknown", "run.outcome_unknown")
    } else {
        sqlx::query("UPDATE public.process_runs SET error_code=$2,error_message=$2 WHERE id=$1")
            .bind(job.run_id)
            .bind(code)
            .execute(&mut **tx)
            .await?;
        ("error", "run.failed")
    };
    callback::transition(
        tx,
        job.run_id,
        status,
        kind,
        "galaris",
        json!({"code":code}),
    )
    .await?;
    close(tx, job.id, "failed").await?;
    callback::notify(tx, job.run_id, status).await?;
    metrics::run_failed(&job.workflow, n8n::SERVICE_CODE, code);
    Ok(())
}

async fn retry(
    tx: &mut Transaction<'_, Postgres>,
    job: &Job,
    attempt: i32,
    code: &str,
) -> Result<(), ApiError> {
    const MAX: &str = "PROCESS_START_MAX_RETRIES";
    const BASE: &str = "PROCESS_START_RETRY_BACKOFF_SECONDS";
    let values = params::stored_values_in(&mut **tx, &[MAX, BASE]).await?;
    let number = |key| {
        params::normalized_runtime_value(key, values.get(key).and_then(Option::as_deref))
            .and_then(|value| value.parse::<f64>().ok())
            .ok_or_else(ApiError::internal)
    };
    if f64::from(attempt) >= number(MAX)? {
        return fail(tx, job, "engine_unreachable", false).await;
    }
    let delay = (number(BASE)? * 2f64.powi((attempt - 1).clamp(0, 16))).min(3600.);
    sqlx::query(
        "UPDATE public.process_start_jobs SET locked_at=NULL,
        available_at=clock_timestamp()+make_interval(secs=>$2::float8) WHERE id=$1",
    )
    .bind(job.id)
    .bind(delay)
    .execute(&mut **tx)
    .await?;
    callback::append(
        tx,
        job.run_id,
        "engine.start.retry",
        "galaris",
        None,
        json!({"code":code,"attempt":attempt,"delay_seconds":delay}),
    )
    .await?;
    metrics::start_retry(&job.workflow);
    Ok(())
}
