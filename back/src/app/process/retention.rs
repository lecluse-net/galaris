//! Preview and hourly retention share the same bounded Process history policy.
//! Each durable consumer must have released its result before the batch limit.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Serialize;
use sqlx::{FromRow, PgConnection};
use std::{collections::BTreeMap, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    params,
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/retention/preview", get(preview))
}

const POLICIES: [&str; 4] = [
    "PROCESS_RETENTION_RAW_SNAPSHOT_DAYS",
    "PROCESS_RETENTION_EVENTS_DAYS",
    "PROCESS_RETENTION_OUTPUT_DAYS",
    "PROCESS_RETENTION_RUN_DAYS",
];

#[derive(Default, FromRow, Serialize, Debug, PartialEq)]
struct Counts {
    raw_snapshot: i64,
    events: i64,
    output: i64,
    runs: i64,
}

async fn preview(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Counts>, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let admin = &["PROCESS_ADMIN"];
    if !authorize::check_any_in(&mut *tx, &actor, admin).await? {
        return Err(authorize::missing_privileges(&headers, admin));
    }
    if !authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Global Agent management is required",
        ));
    }
    let stored = params::stored_values_in(&mut *tx, &POLICIES).await?;
    let result = batch(&mut tx, policies(&stored)?).await?;
    tx.commit().await?;
    Ok(Json(result))
}

fn policies(stored: &BTreeMap<String, Option<String>>) -> Result<[i32; 4], ApiError> {
    let mut days = [0; 4];
    for (name, value) in POLICIES.into_iter().zip(&mut days) {
        *value =
            params::normalized_runtime_value(name, stored.get(name).and_then(Option::as_deref))
                .and_then(|s| s.parse().ok())
                .ok_or_else(ApiError::internal)?;
    }
    Ok(days)
}

async fn batch(db: &mut PgConnection, days: [i32; 4]) -> Result<Counts, ApiError> {
    evaluate(db, days, false, None).await
}

pub(crate) async fn serve(pool: sqlx::PgPool, shutdown: CancellationToken) {
    let mut timer = tokio::time::interval(Duration::from_secs(3600));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = purge(&pool) => match result {
                Ok(counts) if counts != Counts::default() => tracing::info!(?counts,"Process retention completed"),
                Ok(_) => {}
                Err(_) => tracing::warn!("Process retention failed"),
            }
        }
    }
}

async fn purge(pool: &sqlx::PgPool) -> Result<Counts, ApiError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL statement_timeout = '60s'")
        .execute(&mut *tx)
        .await?;
    let stored = params::lock_stored_values(&mut tx, &POLICIES).await?;
    let counts = evaluate(&mut tx, policies(&stored)?, true, None).await?;
    tx.commit().await?;
    Ok(counts)
}

async fn evaluate(
    db: &mut PgConnection,
    days: [i32; 4],
    apply: bool,
    only: Option<&[Uuid]>,
) -> Result<Counts, ApiError> {
    let Some(minimum) = days.iter().copied().filter(|d| *d > 0).min() else {
        return Ok(Counts::default());
    };
    // A disabled policy has no cutoff. Use elapsed time to match UTC timedeltas
    // even when a session's local timezone crosses a daylight-saving boundary.
    let now = chrono::Utc::now();
    let cutoff = |n: i32| {
        (n > 0)
            .then(|| chrono::TimeDelta::try_days(i64::from(n)))
            .flatten()
            .and_then(|span| now.checked_sub_signed(span))
    };
    let [raw, events, output, runs] = days.map(cutoff);
    let selection = "WITH RECURSIVE protected AS (
            SELECT id,parent_id,source_work_id FROM public.work
            WHERE deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR')
            UNION
            SELECT w.id,w.parent_id,w.source_work_id
            FROM public.work w JOIN protected p
              ON w.id IN (p.parent_id,p.source_work_id)
              OR w.parent_id=p.id OR w.source_work_id=p.id
            WHERE w.deleted_at IS NULL
         ), batch AS MATERIALIZED (
            SELECT r.id,r.finished_at,
                flags.clear_raw,flags.clear_output,flags.remove_run
            FROM public.process_runs r CROSS JOIN LATERAL (
                SELECT r.finished_at < $1 AND r.raw_snapshot <> 'null'::jsonb AS clear_raw,
                       r.finished_at < $3 AND r.output <> 'null'::jsonb AS clear_output,
                       coalesce(r.finished_at < $4,false) AS remove_run
            ) flags
            WHERE ($6::uuid[] IS NULL OR r.id=ANY($6)) AND r.deleted_at IS NULL AND r.engine_code <> 'galaris'
              AND r.parent_run_id IS NULL AND r.status IN ('success','error','cancelled')
              AND r.finished_at < $5
              AND (r.await_work_id IS NULL OR r.await_resolved_at IS NOT NULL)
              AND NOT EXISTS (SELECT FROM protected p WHERE p.id=r.work_id)
              AND NOT EXISTS (
                 SELECT FROM public.conversation_process_links l WHERE l.process_run_id=r.id
                 AND l.notification_state NOT IN ('DELIVERED','SKIPPED')
              )
              AND NOT EXISTS (SELECT FROM public.process_runs child WHERE child.parent_run_id=r.id OR child.root_run_id=r.id)
              AND NOT EXISTS (SELECT FROM public.process_node_attempts a WHERE a.child_run_id=r.id)
              AND NOT EXISTS (SELECT FROM public.lab_process_cases c WHERE c.run_id=r.id)
              AND (clear_raw OR clear_output OR remove_run OR EXISTS (
                  SELECT FROM public.process_run_events e WHERE e.run_id=r.id AND e.created_at < $2
              ))
            ORDER BY r.finished_at,r.id LIMIT 100";
    // Lock the runs before counting events. A fresh snapshot then sees any
    // consumer or event that committed just before the FK exclusion lock.
    let locked;
    let scope = if apply {
        let claim = format!("{selection} FOR UPDATE OF r SKIP LOCKED) SELECT id FROM batch");
        locked = sqlx::query_scalar::<_, Uuid>(&claim)
            .bind(raw)
            .bind(events)
            .bind(output)
            .bind(runs)
            .bind(cutoff(minimum))
            .bind(only)
            .fetch_all(&mut *db)
            .await?;
        if locked.is_empty() {
            return Ok(Counts::default());
        }
        Some(locked.as_slice())
    } else {
        only
    };
    // When the whole run fits in this batch its events are removed by FK
    // cascade. Never update and delete the same tuple in two modifying CTEs.
    let effects = if apply {
        ", cleared AS (
            UPDATE public.process_runs r
            SET raw_snapshot=CASE WHEN t.clear_raw THEN 'null'::jsonb ELSE r.raw_snapshot END,
                output=CASE WHEN t.clear_output THEN 'null'::jsonb ELSE r.output END
            FROM targets t WHERE r.id=t.id AND NOT t.drop_run AND (t.clear_raw OR t.clear_output)
         ), expired AS (
            DELETE FROM public.process_run_events e USING targets t
            WHERE NOT t.drop_run AND e.run_id=t.id AND e.id=ANY(t.ids[1:500])
         ), removed AS (
            DELETE FROM public.process_runs r USING targets t WHERE r.id=t.id AND t.drop_run
         )"
    } else {
        ""
    };
    let query = format!(
        "{selection}
         ), sampled AS MATERIALIZED (
            SELECT b.*, ARRAY(SELECT e.id FROM public.process_run_events e
                WHERE e.run_id=b.id AND (b.remove_run OR e.created_at < $2)
                ORDER BY e.id LIMIT 501) AS ids FROM batch b
         ), targets AS MATERIALIZED (
            SELECT *,remove_run AND cardinality(ids)<=500 AS drop_run FROM sampled
         ) {effects}
         SELECT count(*) FILTER (WHERE clear_raw) AS raw_snapshot,
                coalesce(sum(least(cardinality(ids),500)),0)::bigint AS events,
                count(*) FILTER (WHERE clear_output) AS output,
                count(*) FILTER (WHERE drop_run) AS runs FROM targets"
    );
    Ok(sqlx::query_as(&query)
        .bind(raw)
        .bind(events)
        .bind(output)
        .bind(runs)
        .bind(cutoff(minimum))
        .bind(scope)
        .fetch_one(db)
        .await?)
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use serde_json::Value;
    use sqlx::PgPool;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use super::*;
    use crate::app::process::sharing_router::tests::{token, user};
    use crate::core::params::crypto::Encryption;

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_process_retention_preview_checks_global_rights_and_protected_work() {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "rust_test"
        );
        let account = user(&pool, &format!("retention-{}", Uuid::new_v4()), false).await;
        let master = std::env::var("ENCRYPTION_MASTER_KEY")
            .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
        let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
        let key = params::auth_key(&pool, &encryption).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/api/processes/retention/preview",
            listener.local_addr().unwrap()
        );
        let shutdown = CancellationToken::new();
        let state = AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption),
            shutdown: shutdown.clone(),
        };
        let stop = shutdown.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, crate::app::process::routes().with_state(state))
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
        });
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap();
        let bearer = token(&account, &key);
        let get = || client.get(&url).bearer_auth(&bearer).send();
        for code in ["PROCESS_ADMIN", "AGENT_MANAGE_ALL"] {
            assert_eq!(get().await.unwrap().status(), StatusCode::FORBIDDEN);
            sqlx::query(
                "INSERT INTO public.role_privileges(role_id,privilege_id)
                         SELECT $1,id FROM public.privileges WHERE code=$2",
            )
            .bind(account.1)
            .bind(code)
            .execute(&pool)
            .await
            .unwrap();
        }
        let response: Value = get()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(response["raw_snapshot"].is_number() && response["runs"].is_number());
        shutdown.cancel();
        server.await.unwrap().unwrap();

        // Exercise custom retention periods without changing global parameters.
        let mut tx = pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .await
            .unwrap();
        let baseline = batch(&mut tx, [1; 4]).await.unwrap();
        let run = Uuid::new_v4();
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();
        sqlx::query(
            "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
             agent AS (
                INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
                SELECT $1,$2,id,'Synthetic','Retention' FROM title RETURNING id
             ), config AS (
                INSERT INTO public.share_configs(id,resource_kind)
                VALUES(gen_random_uuid(),'process') RETURNING id
             ), service AS (
                INSERT INTO public.services(code,label,description,connection_schema)
                VALUES($1,'Synthetic','','{}') RETURNING id
             ), definition AS (
                INSERT INTO public.process_definitions(service_id,engine_process_id,label,share_id,share_kind)
                SELECT service.id,$1,'Synthetic',config.id,'process' FROM service,config RETURNING id
             ), owner AS (
                INSERT INTO public.work(id,label,ai,cost,agent_id,status)
                SELECT $3,'Synthetic',false,0,id,'SUCCESS' FROM agent RETURNING id,agent_id
             ), active AS (
                INSERT INTO public.work(id,label,ai,cost,agent_id,source_work_id)
                SELECT $4,'Synthetic',false,0,agent_id,id FROM owner
             ), run AS (
                INSERT INTO public.process_runs(id,process_id,launcher_agent_id,work_id,engine_code,
                    correlation_id,callback_token,status,output,raw_snapshot,finished_at)
                SELECT $5,definition.id,owner.agent_id,owner.id,'fixture',$1,'synthetic',
                    'success','null'::jsonb,'{}',now()-interval '10 days'
                FROM definition,owner RETURNING id
             )
             INSERT INTO public.process_run_events(run_id,source,event_type)
             SELECT run.id,'fixture','synthetic' FROM run,generate_series(1,501)"
        ).bind(format!("retain-{run}")).bind(account.0).bind(parent).bind(child).bind(run)
            .execute(&mut *tx).await.unwrap();
        assert_eq!(batch(&mut tx, [1; 4]).await.unwrap(), baseline);
        let scope = Some(std::slice::from_ref(&run));
        assert_eq!(
            evaluate(&mut tx, [1; 4], true, scope).await.unwrap(),
            Counts::default()
        );
        sqlx::query("UPDATE public.work SET status='SUCCESS' WHERE id=$1")
            .bind(child)
            .execute(&mut *tx)
            .await
            .unwrap();
        let pending = batch(&mut tx, [1; 4]).await.unwrap();
        assert_eq!(
            pending,
            Counts {
                raw_snapshot: baseline.raw_snapshot + 1,
                events: baseline.events + 500,
                output: baseline.output,
                runs: baseline.runs
            }
        );
        assert_eq!(batch(&mut tx, [1; 4]).await.unwrap(), pending);
        sqlx::query("UPDATE public.process_runs SET await_work_id=$2 WHERE id=$1")
            .bind(run)
            .bind(parent)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            evaluate(&mut tx, [1; 4], true, scope).await.unwrap(),
            Counts::default()
        );
        sqlx::query("UPDATE public.process_runs SET await_resolved_at=now(),engine_code='galaris' WHERE id=$1")
            .bind(run).execute(&mut *tx).await.unwrap();
        assert_eq!(
            evaluate(&mut tx, [1; 4], true, scope).await.unwrap(),
            Counts::default()
        );
        sqlx::query("UPDATE public.process_runs SET engine_code='fixture',output='{}' WHERE id=$1")
            .bind(run)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            evaluate(&mut tx, [0; 4], true, scope).await.unwrap(),
            Counts::default()
        );
        assert_eq!(
            evaluate(&mut tx, [0, 1, 1, 0], true, scope).await.unwrap(),
            Counts {
                output: 1,
                ..Default::default()
            }
        );
        assert_eq!(
            evaluate(&mut tx, [1; 4], true, scope).await.unwrap(),
            Counts {
                raw_snapshot: 1,
                events: 500,
                ..Default::default()
            }
        );
        let remaining: (bool, i64) = sqlx::query_as(
            "SELECT raw_snapshot='null'::jsonb AND output='null'::jsonb,
             (SELECT count(*) FROM public.process_run_events WHERE run_id=$1)
             FROM public.process_runs WHERE id=$1",
        )
        .bind(run)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(remaining, (true, 1));
        assert_eq!(
            batch(&mut tx, [1; 4]).await.unwrap().runs,
            baseline.runs + 1
        );
        assert_eq!(batch(&mut tx, [0; 4]).await.unwrap(), Counts::default());
        assert_eq!(
            evaluate(&mut tx, [1; 4], true, scope).await.unwrap(),
            Counts {
                events: 1,
                runs: 1,
                ..Default::default()
            }
        );
        assert_eq!(
            evaluate(&mut tx, [1; 4], true, scope).await.unwrap(),
            Counts::default()
        );
        let gone: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT FROM public.process_runs WHERE id=$1)
             AND NOT EXISTS(SELECT FROM public.process_run_events WHERE run_id=$1)",
        )
        .bind(run)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert!(gone);
        tx.rollback().await.unwrap();
    }
}
