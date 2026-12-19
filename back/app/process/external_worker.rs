//! Poll only the n8n outbox owned by this runtime. Discovery is advisory:
//! dispatch rechecks eligibility and claims a single job in its own transaction.

use std::time::Duration;

use futures_util::{StreamExt, stream::FuturesUnordered};
use sqlx::{PgExecutor, PgPool};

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
    AND coalesce(r.launch_snapshot->>'calendar_trigger','false')='false'";

// The lease lasts at least 30 seconds, or twice the configured start timeout.
// Parameter $1 is the engine start timeout, in seconds.
pub(super) const PENDING: &str = "
    j.status='pending' AND j.available_at<=statement_timestamp()
    AND (j.locked_at IS NULL OR
         extract(epoch FROM statement_timestamp()-j.locked_at) > greatest(30.0,2*$1::float8))";

pub(super) async fn timeout(pool: &PgPool) -> Result<f64, ApiError> {
    const NAME: &str = "PROCESS_START_TIMEOUT_SECONDS";
    let value = params::stored_value(pool, NAME).await?;
    params::normalized_runtime_value(NAME, value.as_deref())
        .and_then(|seconds| seconds.parse().ok())
        .ok_or_else(ApiError::internal)
}

async fn discover(db: impl PgExecutor<'_>, timeout: f64) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT id FROM (
             SELECT j.id,j.available_at,
                    row_number() OVER (PARTITION BY r.launcher_agent_id
                                       ORDER BY j.available_at,j.id) AS position
             FROM public.process_start_jobs j JOIN public.process_runs r ON r.id=j.run_id
             WHERE {SCOPE} AND {PENDING}
         ) eligible ORDER BY position,available_at,id LIMIT 4"
    ))
    .bind(timeout)
    .fetch_all(db)
    .await
}

pub(super) async fn tick(state: &AppState, app_host: &str) -> Result<usize, ApiError> {
    let ids = discover(&state.pool, timeout(&state.pool).await?).await?;
    let mut pending = FuturesUnordered::new();
    for id in ids {
        pending.push(async move {
            if state.shutdown.is_cancelled() {
                return false;
            }
            match external_dispatch::dispatch(state, app_host, id).await {
                Ok(processed) => processed,
                Err(error) => {
                    tracing::warn!(job_id=id, status=%error.status(), "External Process admission failed");
                    false
                }
            }
        });
    }
    let mut count = 0;
    while let Some(processed) = pending.next().await {
        count += usize::from(processed);
    }
    Ok(count)
}

pub(crate) async fn serve(state: AppState, app_host: String) {
    tokio::join!(start_jobs(&state, &app_host), monitor::serve(&state));
}

async fn start_jobs(state: &AppState, app_host: &str) {
    let mut ticks = crate::app::signals::START.clock(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => return,
            _ = ticks.tick() => {}
        }
        let Some(_permit) = crate::core::health::rollout::enter() else { continue };
        // Drain already claimed starts so a late webhook receipt is not lost.
        if let Err(error) = tick(state, app_host).await {
            ticks.retry();
            tracing::warn!(status=%error.status(), "External Process discovery failed");
        }
        ticks.deadline(sqlx::query_scalar(&format!(
            "SELECT min(greatest(j.available_at,j.locked_at + interval '30 seconds'))
             FROM public.process_start_jobs j JOIN public.process_runs r ON r.id=j.run_id
             WHERE {SCOPE} AND j.status='pending'"
        )).fetch_one(&state.pool).await);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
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
        let long = discover(&mut *tx, 120.0).await.unwrap();
        assert_eq!(long, [ids[9], ids[13], ids[10], ids[11]]);
        let short = discover(&mut *tx, 0.1).await.unwrap();
        assert_eq!(short, [ids[8], ids[13], ids[9], ids[10]]);
        tx.rollback().await.unwrap();
    }
}
