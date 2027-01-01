use std::{sync::Arc, time::Duration};

use serde_json::Value;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::app::process::sharing_router::tests::{token, user};
use crate::core::crypto::Encryption;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_retention_preview_checks_global_rights_and_protected_work() {
    crate::subscribe_process_events();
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
    crate::core::tls::install_default();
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
