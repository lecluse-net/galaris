//! Persist the invocation before contacting the runner. Poll outside the
//! database transaction and fence late responses on the exact claim.
use super::{Next, Node, Plan, Run, broker, fail};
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
    if node.started || node.waiting || !native_launch::interactive(snapshot)
        || !native_launch::still_allowed(db, id, snapshot, true).await?
    {
        return fail(db, id, "process_unavailable").await;
    }
    let Some(runner) = Runner::configured() else {
        return fail(db, id, "remote_python_unavailable").await;
    };
    let Some(inputs) = plan.python_inputs(&node.node_key, data) else {
        return fail(db, id, "invalid_python_inputs").await;
    };
    let files = python_runner::input_files(snapshot, native, &inputs);
    let Some(bytes) = python_runner::payload(plan, &node.node_key, data, &files, node.id) else {
        return fail(db, id, "invalid_python_inputs").await;
    };
    native["python"] = json!({
        "id":node.id, "node":node.node_key, "origin":runner.identity(),
        "input_files":files, "submitted":null, "digest":hex::encode(Sha256::digest(bytes)), "started":Utc::now().timestamp()
    });
    sqlx::query("UPDATE public.process_node_runs SET started_at=clock_timestamp(),
        context=jsonb_set(context,'{values}',jsonb_build_object('data',$2::jsonb,'results',$3::jsonb))
        WHERE id=$1")
        .bind(node.id).bind(data).bind(snapshot["retry_checkpoint"]["results"].as_object()
            .map_or_else(||json!({}),|m|json!(m))).execute(&mut *db).await?;
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',$2),
        updated_at=clock_timestamp() WHERE id=$1")
        .bind(id).bind(&*native).execute(db).await?;
    Ok(Next::Ready)
}

/// Keep already authorized inputs and validate new file references under
/// the actual executor before the next activity can observe them.
pub(super) async fn publish_files(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: Uuid,
    executor: i32,
    native: &mut Value,
    context: &mut Value,
) -> Result<bool, sqlx::Error> {
    let job = &native["python"];
    let Some(outputs) = python_runner::output_files(&job["result"]) else {
        return Ok(false);
    };
    let inputs = job["input_files"].as_array().cloned().unwrap_or_default();
    let mut seen = inputs
        .iter()
        .filter_map(|item| item["uri"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let mut fields = Vec::new();
    let mut selected = serde_json::Map::new();
    let mut files = native["workspace_files"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for item in &outputs {
        let Some(uri) = item["uri"].as_str() else {
            return Ok(false);
        };
        if seen.insert(uri) {
            let name = fields.len().to_string();
            fields.push(json!({"name":name,"type":"File"}));
            selected.insert(name, json!({"type":"File","value":uri}));
            files.push(item.clone());
        }
    }
    if !super::super::run_inputs::verify_resources(tx, run, executor, &fields, &selected).await? {
        return Ok(false);
    }
    if !files.is_empty() {
        native["workspace_files"] = Value::Array(files);
    }
    context["input_files"] = Value::Array(inputs);
    context["output_files"] = Value::Array(outputs);
    Ok(true)
}

// The supervisor removes completed receipts on subsequent admissions
// after RETENTION seconds. A PUT can otherwise start the same program twice.
// At that point keep observing; never abandon an active invocation.
pub(super) fn can_submit(job: &Value, now: i64) -> bool {
    if job["accepted"] == true {
        return false;
    }
    match job.get("submitted").unwrap_or(&job["started"]) {
        Value::Null => true,
        value => value
            .as_i64()
            .is_some_and(|sent| (0..86_400).contains(&now.saturating_sub(sent))),
    }
}

async fn during<T>(
    pool: &PgPool,
    run: Uuid,
    claim: &Value,
    future: impl std::future::Future<Output = T>,
) -> Result<Option<T>, sqlx::Error> {
    tokio::pin!(future);
    loop {
        tokio::select! {
            result=&mut future=>return Ok(Some(result)),
            _=tokio::time::sleep(Duration::from_secs(2))=>{
                let renewed=sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
                    '{native,decision_poll_after}',to_jsonb(clock_timestamp()+interval '6 seconds'))
                    WHERE id=$1 AND status='running' AND deleted_at IS NULL AND engine_metadata#>'{native,python}'=$2")
                    .bind(run).bind(claim).execute(pool).await?;
                if renewed.rows_affected()!=1 {return Ok(None)}
            }
        }
    }
}

pub(super) async fn store(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    job: &Value,
    delay: u32,
) -> Result<Next, sqlx::Error> {
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(jsonb_set(engine_metadata,
        '{native,python}',$2),'{native,decision_poll_after}',to_jsonb(clock_timestamp()+$3*interval '1 second')),
        updated_at=clock_timestamp() WHERE id=$1")
        .bind(run).bind(job).bind(f64::from(delay)).execute(&mut **tx).await?;
    Ok(if delay == 0 {
        Next::Ready
    } else {
        Next::After(Duration::from_secs(delay.into()))
    })
}

async fn recover(
    pool: &PgPool,
    run: Uuid,
    job: &Value,
) -> Result<Option<Transaction<'static, Postgres>>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let current = sqlx::query(
        "SELECT id FROM public.process_runs WHERE id=$1 AND status='running'
        AND deleted_at IS NULL AND engine_metadata#>'{native,python}'=$2 FOR UPDATE",
    )
    .bind(run)
    .bind(job)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(current.map(|_| tx))
}

async fn unconfirmed(
    mut tx: Transaction<'_, Postgres>,
    run: Uuid,
    job: &Value,
) -> Result<Next, sqlx::Error> {
    broker::close(&mut tx, run, job).await?;
    sqlx::query(
        "UPDATE public.process_runs SET engine_metadata=engine_metadata ||
        '{\"remote_may_continue\":true}' WHERE id=$1",
    )
    .bind(run)
    .execute(&mut *tx)
    .await?;
    fail(&mut tx, run, "remote_python_stop_unconfirmed").await?;
    tx.commit().await?;
    Ok(Next::Release)
}

pub(super) async fn poll(
    mut tx: Transaction<'_, Postgres>,
    pool: &PgPool,
    run: Run,
    encryption: Option<&crate::core::params::crypto::Encryption>,
) -> Result<Next, sqlx::Error> {
    let mut job = run.engine_metadata["native"]["python"].clone();
    let Ok(id) = serde_json::from_value::<Uuid>(job["id"].clone()) else {
        fail(&mut tx, run.id, "invalid_python_invocation").await?;
        tx.commit().await?;
        return Ok(Next::Release);
    };
    let Some(runner) = Runner::configured().filter(|r| job["origin"] == r.identity()) else {
        // Never redirect a pending program, service request or cancellation
        // to an unrelated supervisor after changing the installation.
        return unconfirmed(tx, run.id, &job).await;
    };
    let plan = Plan::in_run(&run.launch_snapshot, run.id, run.launcher_agent_id);
    let key = job["node"].as_str().unwrap_or_default().to_owned();
    let mut payload = None;
    let mut reply_to = None;
    let now = Utc::now().timestamp();
    let first = job.get("submitted") == Some(&Value::Null);
    if job["stop"].is_null() {
        if !native_launch::interactive(&run.launch_snapshot)
            || !native_launch::still_allowed(&mut tx, run.id, &run.launch_snapshot, true).await?
        {
            job["stop"] = json!("error");
        } else if let Some(reply) = job["broker"].get("reply") {
            reply_to = serde_json::from_value::<Uuid>(job["broker"]["call"]["id"].clone()).ok();
            payload = python_runner::reply_bytes(reply);
            if reply_to.is_none() || payload.is_none() {
                job["stop"] = json!("error");
            }
        } else if can_submit(&job, now) {
            payload = plan
                .as_ref()
                .and_then(|p| {
                    if job["phase"].is_string() {
                        super::rest::payload(&run.launch_snapshot, &key, &job)
                    } else {
                        python_runner::payload(
                            p,
                            &key,
                            &run.data,
                            job["input_files"]
                                .as_array()
                                .map(Vec::as_slice)
                                .unwrap_or_default(),
                            id,
                        )
                    }
                })
                .filter(|bytes| job["digest"] == hex::encode(Sha256::digest(bytes)));
            if payload.is_none() {
                job["stop"] = json!("error");
            } else if first {
                job["submitted"] = json!(now);
            }
        }
    }
    let method = if !job["stop"].is_null() {
        if broker::unresolved(&job) {
            job["uncertain"] = json!(true);
        }
        payload = None;
        reply_to = None;
        broker::close(&mut tx, run.id, &job).await?;
        Method::DELETE
    } else if payload.is_some() {
        Method::PUT
    } else {
        Method::GET
    };
    // The supervisor returns an observation, even for long-running code.
    // Limit only the HTTP exchange. A missing reply keeps the same invocation
    // and its original submission time, including the receipt retention fence.
    let timeout_key = if method == Method::PUT && reply_to.is_none() {
        super::super::external_worker::START_TIMEOUT
    } else {
        "PROCESS_REFRESH_TIMEOUT_SECONDS"
    };
    let configured = crate::core::params::stored_value_in(&mut *tx, timeout_key).await?;
    let timeout = crate::core::params::normalized_runtime_value(timeout_key, configured.as_deref())
        .and_then(|value| value.parse::<f64>().ok())
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    job["claim"] = json!(Uuid::new_v4());
    store(&mut tx, run.id, &job, 6).await?;
    tx.commit().await?;
    let Some(observation) = during(
        pool,
        run.id,
        &job,
        observe(timeout, runner.request(id, method.clone(), payload, reply_to)),
    )
    .await?
    else {
        return Ok(Next::Ready);
    };
    // A concurrent cancellation replaces the claim. Even a late success
    // must then be discarded and reconciled with DELETE on the same origin.
    let Some(mut tx) = recover(pool, run.id, &job).await? else {
        return Ok(Next::Ready);
    };
    let mut delay = 1;
    let mut outbound = None;
    match observation {
        Observation::Running => {
            job["accepted"] = json!(true);
            if reply_to.is_some() {
                job["broker"] = Value::Null
            }
        }
        Observation::Capacity => {
            if first && method == Method::PUT && reply_to.is_none() {
                job["submitted"] = Value::Null;
            }
            delay = 5;
        }
        Observation::Unavailable => delay = 5,
        Observation::Invalid if method == Method::DELETE => {
            return unconfirmed(tx, run.id, &job).await;
        }
        Observation::Unknown => return unconfirmed(tx, run.id, &job).await,
        Observation::Invalid => {
            job["stop"] = json!("error");
            delay = 0;
        }
        Observation::Call(call) => {
            job["accepted"] = json!(true);
            if job["stop"].is_null() {
                if job["phase"].is_string() || !broker::register(&mut job, call) {
                    job["stop"] = json!("error");
                    delay = 0;
                } else if job["broker"].get("reply").is_none() {
                    // Stage the exact request before dispatch. A recovered
                    // worker first observes the sandbox again.
                    if job["broker"].get("staged").is_none() {
                        job["broker"]["staged"] = json!(true);
                        delay = 0;
                    } else if let Some(plan) = &plan {
                        outbound =
                            Box::pin(broker::prepare(&mut tx, &run, plan, &mut job, encryption))
                                .await?;
                        if job["broker"].get("reply").is_some() || !job["stop"].is_null() {
                            delay = 0
                        }
                    } else {
                        job["stop"] = json!("error");
                    }
                }
            }
        }
        Observation::Stopped(result) => {
            broker::close(&mut tx, run.id, &job).await?;
            delay = 0;
            mark_stopped(&mut job);
            if job["stop"].is_null()
                && let Some(result) = result
                && plan.as_ref().is_some_and(|p| {
                    if job["phase"].is_string() {
                        result["output"].is_object()
                            && python_runner::output_files(&result).is_some()
                    } else {
                        p.python_output(&key, &result, &run.data).is_some()
                    }
                })
            {
                job["result"] = result;
            }
        }
    }
    if let Some(request) = outbound {
        store(&mut tx, run.id, &job, 6).await?;
        tx.commit().await?;
        let Some(result) = during(pool, run.id, &job, request.send()).await? else {
            return Ok(Next::Ready);
        };
        let Some(current) = recover(pool, run.id, &job).await? else {
            return Ok(Next::Ready);
        };
        tx = current;
        broker::finish(&mut job, result);
        delay = 0;
    }
    let next = store(&mut tx, run.id, &job, delay).await?;
    tx.commit().await?;
    Ok(next)
}

fn mark_stopped(job: &mut Value) {
    // The supervisor can report a terminal result during recovery, before
    // this worker has sent DELETE or received the outstanding REST reply.
    if broker::unresolved(job) {
        job["uncertain"] = json!(true);
    }
    job["stopped"] = json!(true);
}

#[test]
fn terminal_runner_receipt_does_not_clear_a_lost_service_call() {
    let mut pending = json!({"broker":{"started":true}});
    mark_stopped(&mut pending);
    assert_eq!(pending["uncertain"], true);
    let mut confirmed = json!({"broker":{"started":true,"reply":{"status":"completed"}}});
    mark_stopped(&mut confirmed);
    assert!(confirmed.get("uncertain").is_none());
}

async fn observe(
    timeout: Option<Duration>,
    request: impl Future<Output = Observation>,
) -> Observation {
    match timeout {
        Some(duration) => tokio::time::timeout(duration, request)
            .await
            .unwrap_or(Observation::Unavailable),
        None => request.await,
    }
}

#[tokio::test]
async fn silent_runner_yields_without_restarting_accepted_code() {
    let reply = observe(Some(Duration::from_millis(10)), std::future::pending()).await;
    assert!(matches!(reply, Observation::Unavailable));
    let accepted = json!({"accepted":true,"submitted":10});
    assert!(!can_submit(&accepted, 11));
    assert!(!can_submit(&json!({"submitted":10}), 86_410));
    assert!(matches!(observe(None, async { Observation::Running }).await, Observation::Running));
}
