//! Persist the invocation before contacting the runner. Poll outside the
//! database transaction and fence late responses on the exact claim.
use super::{Next, Node, Plan, Run, fail};
use std::time::Duration;
use crate::app::process::{native_launch, python_runner::{self, Observation, Runner}};
use chrono::Utc;
use reqwest::Method;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub(super) async fn arm(
    db: &mut PgConnection,
    id: Uuid,
    node: &Node,
    plan: &Plan,
    data: &Value,
    snapshot: &Value,
    native: &mut Value,
) -> Result<Next, sqlx::Error> {
    if node.started || node.waiting || snapshot["http_dispatch_runtime"] != "rust"
        || !native_launch::still_allowed(db, id, snapshot, true).await?
    {
        return fail(db, id, "process_unavailable").await;
    }
    let Some(runner) = Runner::configured() else {
        return fail(db, id, "remote_python_unavailable").await;
    };
    let Some(bytes) = python_runner::payload(plan, &node.node_key, data) else {
        return fail(db, id, "invalid_python_inputs").await;
    };
    native["python"] = json!({
        "id":node.id, "node":node.node_key, "origin":runner.identity(),
        "digest":hex::encode(Sha256::digest(bytes)), "started":Utc::now().timestamp()
    });
    sqlx::query("UPDATE public.process_node_runs SET started_at=clock_timestamp() WHERE id=$1")
        .bind(node.id).execute(&mut *db).await?;
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',$2),
        updated_at=clock_timestamp() WHERE id=$1")
        .bind(id).bind(&*native).execute(db).await?;
    Ok(Next::Ready)
}

pub(super) async fn poll(
    mut tx: Transaction<'_, Postgres>,
    pool: &PgPool,
    run: Run,
) -> Result<Next, sqlx::Error> {
    let mut job = run.engine_metadata["native"]["python"].clone();
    let Ok(id) = serde_json::from_value::<Uuid>(job["id"].clone()) else {
        fail(&mut tx, run.id, "invalid_python_invocation").await?;
        tx.commit().await?;
        return Ok(Next::Release);
    };
    let age = Utc::now().timestamp().saturating_sub(job["started"].as_i64().unwrap_or(0));
    // Never submit again after the supervisor's receipt retention horizon.
    // Missing stop evidence must remain distinguishable from a confirmed stop.
    if !(0..3600).contains(&age) {
        sqlx::query("UPDATE public.process_runs SET engine_metadata=engine_metadata ||
            '{\"remote_may_continue\":true}' WHERE id=$1")
            .bind(run.id).execute(&mut *tx).await?;
        fail(&mut tx, run.id, "remote_python_stop_unconfirmed").await?;
        tx.commit().await?;
        return Ok(Next::Release);
    }
    let runner = Runner::configured().filter(|r| job["origin"] == r.identity());
    let plan = Plan::running(&run.launch_snapshot["definition"]["graph"], run.id, run.launcher_agent_id);
    let key = job["node"].as_str().unwrap_or_default().to_owned();
    let mut payload = None;
    if job["stop"].is_null() {
        if age >= 960 || run.launch_snapshot["http_dispatch_runtime"] != "rust"
            || !native_launch::still_allowed(&mut tx, run.id, &run.launch_snapshot, true).await?
        {
            job["stop"] = json!("error");
        } else if job["accepted"] != true {
            payload = plan.as_ref().and_then(|p| python_runner::payload(p, &key, &run.data))
                .filter(|bytes| job["digest"] == hex::encode(Sha256::digest(bytes)));
            if payload.is_none() || age > 60 {
                job["stop"] = json!("error");
                payload = None;
            }
        }
    }
    let method = if !job["stop"].is_null() {
        Method::DELETE
    } else if payload.is_some() {
        Method::PUT
    } else {
        Method::GET
    };
    job["claim"] = json!(Uuid::new_v4());
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(jsonb_set(engine_metadata,
        '{native,python}',$2),'{native,decision_poll_after}',to_jsonb(clock_timestamp()+interval '6 seconds')),
        updated_at=clock_timestamp() WHERE id=$1")
        .bind(run.id).bind(&job).execute(&mut *tx).await?;
    tx.commit().await?;

    let observation = match runner {
        Some(runner) => runner.request(id, method, payload).await,
        None => Observation::Unavailable,
    };
    let mut next = job.clone();
    let mut delay = 1;
    match observation {
        Observation::Running => next["accepted"] = json!(true),
        Observation::Unavailable => delay = 5,
        Observation::Invalid => {
            if job["stop"].is_null() { next["stop"] = json!("error"); }
            delay = 5;
        }
        Observation::Stopped(result) => {
            delay = 0;
            next["stopped"] = json!(true);
            if job["stop"].is_null()
                && let Some(result) = result
                && plan.as_ref().is_some_and(|p| p.python_output(&key, &result, &run.data).is_some())
            {
                next["result"] = result;
            }
        }
    }
    // A concurrent cancellation replaces the claim. Even a late success
    // must then be discarded and reconciled with DELETE on the same origin.
    let stored = sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(jsonb_set(engine_metadata,
        '{native,python}',$2),'{native,decision_poll_after}',to_jsonb(clock_timestamp()+$4*interval '1 second')),
        updated_at=clock_timestamp() WHERE id=$1 AND status='running' AND deleted_at IS NULL
        AND engine_metadata#>'{native,python}'=$3")
        .bind(run.id).bind(next).bind(job).bind(f64::from(delay)).execute(pool).await?;
    Ok(if stored.rows_affected() == 0 {
        // A cancellation can supersede this claim while contacting the
        // supervisor. Recheck the new command without adopting our reply.
        Next::Ready
    } else if delay > 0 {
        Next::After(Duration::from_secs(delay as u64))
    } else {
        Next::Ready
    })
}
