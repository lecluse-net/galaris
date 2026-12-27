//! Poll only the n8n outbox owned by this runtime. Discovery is advisory:
//! dispatch rechecks eligibility and claims a single job in its own transaction.

use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::{StreamExt, stream::FuturesUnordered};
use sqlx::PgExecutor;

use super::external_dispatch;
use crate::core::{
    http::{ApiError, AppState},
    params,
};

pub(super) mod monitor;

pub(super) const SCOPE: &str = "
    r.deleted_at IS NULL AND r.engine_code='n8n'
    AND r.launch_snapshot->>'external_dispatch_runtime'='rust'
    AND r.launch_snapshot->>'authorization_permit' IS NULL
    AND (coalesce(r.launch_snapshot->>'goal_cycle','false')='false'
      OR (r.launch_snapshot->'goal_cycle'='true'::jsonb AND r.launch_snapshot->>'goal_dispatch_runtime'='rust'
          AND starts_with(r.idempotency_key,'goal-cycle:')))
    AND (coalesce(r.launch_snapshot->>'calendar_trigger','false')='false'
      OR (r.launch_snapshot->'calendar_trigger'='true'::jsonb
          AND r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
          AND coalesce(r.launch_snapshot->>'goal_cycle','false')='false'
          AND r.idempotency_key='calendar-trigger:' || (r.launch_snapshot->>'calendar_trigger_id')))";

// The lease lasts at least 30 seconds, or twice the configured start timeout.
// Parameter $1 is the engine start timeout, in seconds.
pub(super) const PENDING: &str = "
    j.status='pending' AND j.available_at<=statement_timestamp()
    AND (j.locked_at IS NULL OR
         extract(epoch FROM statement_timestamp()-j.locked_at) > greatest(30.0,2*$1::float8))";

pub(super) const START_TIMEOUT: &str = "PROCESS_START_TIMEOUT_SECONDS";

pub(super) fn timeout(value: Option<String>) -> Result<f64, ApiError> {
    params::normalized_runtime_value(START_TIMEOUT, value.as_deref())
        .and_then(|seconds| seconds.parse().ok())
        .ok_or_else(ApiError::internal)
}

// Discovery and the next lease boundary use the same parameters and snapshot.
// Only IDs leave PostgreSQL. Dispatch locks and reauthorizes each start.
async fn discover(
    db: impl PgExecutor<'_>,
    timeout: f64,
) -> Result<(Vec<i32>, Option<DateTime<Utc>>), sqlx::Error> {
    sqlx::query_as(&format!(
        "WITH jobs AS (
             SELECT j.id,j.available_at,r.launcher_agent_id,({PENDING}) AS ready,
                    greatest(j.available_at,
                        j.locked_at + make_interval(secs=>greatest(30.0,2*$1::float8))) AS due
             FROM public.process_start_jobs j JOIN public.process_runs r ON r.id=j.run_id
             WHERE {SCOPE} AND j.status='pending'
         )
         SELECT ARRAY(
             SELECT id FROM (
                 SELECT id,available_at,row_number() OVER (
                     PARTITION BY launcher_agent_id ORDER BY available_at,id) AS position
                 FROM jobs WHERE ready
             ) eligible ORDER BY position,available_at,id LIMIT 4
         ),min(due) FROM jobs"
    ))
    .bind(timeout)
    .fetch_one(db)
    .await
}

async fn tick(state: &AppState, app_host: &str) -> Result<Option<DateTime<Utc>>, ApiError> {
    let seconds = timeout(params::stored_value(&state.pool, START_TIMEOUT).await?)?;
    let (ids, next) = discover(&state.pool, seconds).await?;
    let mut pending = FuturesUnordered::new();
    for id in ids {
        pending.push(async move {
            if state.shutdown.is_cancelled() {
                return;
            }
            if let Err(error) = external_dispatch::dispatch(state, app_host, id).await {
                tracing::warn!(job_id=id, status=%error.status(), "External Process admission failed");
            }
        });
    }
    while pending.next().await.is_some() {}
    // A due page needs another pass for locked jobs, newly staged backoff
    // and any remaining starts beyond the admission limit.
    Ok(next)
}

pub(crate) async fn serve(state: AppState, app_host: String) {
    tokio::join!(start_jobs(&state, &app_host), monitor::serve(&state));
}

async fn start_jobs(state: &AppState, app_host: &str) {
    let mut ticks = crate::app::signals::START.clock(Duration::from_secs(1));
    loop {
        let _permit = tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => return,
            permit = async {
                ticks.tick().await;
                crate::core::health::rollout::admitted().await
            } => permit,
        };
        // Drain already claimed starts so a late webhook receipt is not lost.
        match tick(state, app_host).await {
            Ok(next) => ticks.deadline(Ok(next)),
            Err(error) => {
                ticks.retry();
                tracing::warn!(status=%error.status(), "External Process discovery failed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sqlx::PgPool;
    use uuid::Uuid;

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_process_external_worker_fair_discovery() {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&mut *tx)
                .await
                .unwrap(),
            "rust_test"
        );
        let marker = Uuid::new_v4().simple().to_string();
        let (first, second, definition): (i32,i32,i32) = sqlx::query_as(
            "WITH usr AS (INSERT INTO public.users(email,hashed_password,is_active)
                 VALUES($1,'synthetic',true) RETURNING id),
             title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','X') RETURNING id),
             agents AS (INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
                 SELECT $2::text||n,usr.id,title.id,'Test','Agent'
                 FROM usr,title,generate_series(1,2) n RETURNING id),
             service AS (INSERT INTO public.services(code,label,description,connection_schema)
                 VALUES($2,'Synthetic','','{}') RETURNING id),
             config AS (INSERT INTO public.share_configs(id,resource_kind)
                 VALUES(gen_random_uuid(),'process') RETURNING id),
             definition AS (INSERT INTO public.process_definitions(service_id,engine_process_id,
                 label,share_id,share_kind)
                 SELECT service.id,$2,'Synthetic',config.id,'process' FROM service,config RETURNING id)
             SELECT min(agents.id),max(agents.id),(SELECT id FROM definition) FROM agents"
        ).bind(format!("{marker}@example.invalid")).bind(&marker).fetch_one(&mut *tx).await.unwrap();
        // Keep all rows private to this transaction, including intentionally
        // invalid combinations. They must never reach an actual webhook.
        let mut ids = Vec::new();
        for (agent, snapshot, engine, status, delay, leased) in [
            (first, json!({}), "n8n", "pending", -300, None),
            (
                first,
                json!({"authorization_permit":"legacy"}),
                "n8n",
                "pending",
                -300,
                None,
            ),
            (
                first,
                json!({"goal_cycle":true}),
                "n8n",
                "pending",
                -300,
                None,
            ),
            (
                first,
                json!({"calendar_trigger":true}),
                "n8n",
                "pending",
                -300,
                None,
            ),
            (first, json!({}), "galaris", "pending", -300, None),
            (first, json!({}), "n8n", "done", -300, None),
            (first, json!({}), "n8n", "pending", 300, None),
            (first, json!({}), "n8n", "pending", -300, Some(1)),
            (first, json!({}), "n8n", "pending", -200, Some(60)),
            (first, json!({}), "n8n", "pending", -100, None),
            (first, json!({}), "n8n", "pending", -100, None),
            (first, json!({}), "n8n", "pending", -100, None),
            (first, json!({}), "n8n", "pending", -100, None),
            (second, json!({}), "n8n", "pending", -50, None),
        ] {
            let runtime = if ids.is_empty() { "python" } else { "rust" };
            let id: i32 = sqlx::query_scalar(
                "WITH run AS (
                   INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
                                                   correlation_id,callback_token,launch_snapshot)
                   VALUES(gen_random_uuid(),$1,$2,$3,gen_random_uuid()::text,'synthetic',
                          $4::jsonb||jsonb_build_object('external_dispatch_runtime',$5::text))
                   RETURNING id)
                 INSERT INTO public.process_start_jobs(run_id,status,available_at,locked_at)
                 SELECT id,$6,now()+make_interval(secs=>$7::integer),
                        now()-make_interval(secs=>$8::integer) FROM run RETURNING id",
            )
            .bind(definition)
            .bind(agent)
            .bind(engine)
            .bind(snapshot)
            .bind(runtime)
            .bind(status)
            .bind(delay)
            .bind(leased)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            ids.push(id);
        }
        let (long, _) = discover(&mut *tx, 120.0).await.unwrap();
        assert_eq!(long, [ids[9], ids[13], ids[10], ids[11]]);
        let (short, _) = discover(&mut *tx, 0.1).await.unwrap();
        assert_eq!(short, [ids[8], ids[13], ids[9], ids[10]]);
        sqlx::query("UPDATE public.process_start_jobs SET status='done' WHERE id=ANY($1) AND id<>$2")
            .bind(&ids).bind(ids[8]).execute(&mut *tx).await.unwrap();
        let lease: DateTime<Utc> = sqlx::query_scalar(
            "SELECT locked_at+interval '240 seconds' FROM public.process_start_jobs WHERE id=$1",
        ).bind(ids[8]).fetch_one(&mut *tx).await.unwrap();
        let (ready, deadline) = discover(&mut *tx, 120.0).await.unwrap();
        assert!(!ready.contains(&ids[8]));
        assert_eq!(deadline, Some(lease));
        tx.rollback().await.unwrap();
    }
}
