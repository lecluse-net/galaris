use super::*;
use crate::app::process::{run_router::tests::seed_run, sharing_router::tests::user};
use serde_json::{Value, json};
use sqlx::Acquire;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_rest_recovery_fences_expired_claims_without_replaying_started()
-> Result<(), sqlx::Error> {
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let marker = format!("rest-{}", Uuid::new_v4().simple());
    let owner = user(&pool, &marker, true).await.0;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (
        INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
        SELECT $1,$2,id,'Synthetic','REST' FROM title RETURNING id",
    )
    .bind(&marker)
    .bind(owner)
    .fetch_one(&pool)
    .await?;
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,ai,cost,agent_id) VALUES($1,'REST fixture',false,0,$2)",
    )
    .bind(work)
    .bind(agent)
    .execute(&pool)
    .await?;
    let (_, run) = seed_run(&pool, agent, work, true).await;
    // Keep every synthetic active intent private to this transaction.
    let mut tx = pool.begin().await?;
    let node = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let request = json!({"method":"POST","path":"synthetic","json_body":null});
    let token = Uuid::new_v4().simple().to_string();
    let prepared = json!({"request":request});
    let claim = json!({"request":request,"worker_token":token,"lease_until":"2001-01-02T03:04:05.001000+00:00"});
    let graph = json!({"schema_version":"galaris.bpmn/v2","nodes":[{"id":"api","kind":"rest","config":{"service_code":"synthetic"}}]});
    sqlx::query("UPDATE public.process_runs SET status='running',engine_metadata=$2,launch_snapshot=$3 WHERE id=$1")
        .bind(run).bind(json!({"native":{"status":"running","initialized":true}}))
        .bind(json!({"definition":{"graph":graph}})).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status)
         VALUES($1,$2,'api','synthetic','waiting')",
    )
    .bind(node)
    .bind(run)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,receipt)
         VALUES($1,$2,1,'claiming',$3)",
    )
    .bind(attempt)
    .bind(node)
    .bind(&claim)
    .execute(&mut *tx)
    .await?;
    for statement in [
        "UPDATE process_runs SET status='success' WHERE id=$1",
        "UPDATE process_runs SET deleted_at=now() WHERE id=$1",
        "UPDATE process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native,lease_until}',to_jsonb(now()+interval '1 hour')) WHERE id=$1",
        "UPDATE process_node_runs SET node_key='other' WHERE run_id=$1",
        "UPDATE process_node_attempts SET receipt=jsonb_set(receipt,'{lease_until}',to_jsonb(now()+interval '1 hour')) WHERE node_run_id IN (SELECT id FROM process_node_runs WHERE run_id=$1)",
        "UPDATE process_node_attempts SET receipt=jsonb_set(receipt,'{lease_until}',to_jsonb('invalid'::text)) WHERE node_run_id IN (SELECT id FROM process_node_runs WHERE run_id=$1)",
        "INSERT INTO process_node_attempts(id,node_run_id,number,status) SELECT gen_random_uuid(),id,2,'started' FROM process_node_runs WHERE run_id=$1",
    ] {
        let mut savepoint = tx.begin().await?;
        sqlx::query(statement)
            .bind(run)
            .execute(&mut *savepoint)
            .await?;
        assert_eq!(recover(&mut savepoint, Some(run)).await?.0, 0);
        savepoint.rollback().await?;
    }
    let inspect = "SELECT status,receipt FROM process_node_attempts WHERE id=$1";
    let mut leased = tx.begin().await?;
    let until: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "UPDATE process_runs SET engine_metadata=jsonb_set(engine_metadata,
           '{native,lease_until}',to_jsonb(now()+interval '1 minute'))
         WHERE id=$1 RETURNING (engine_metadata#>>'{native,lease_until}')::timestamptz",
    )
    .bind(run)
    .fetch_one(&mut *leased)
    .await?;
    sqlx::query("UPDATE process_node_attempts SET status='returned',receipt=$2 WHERE id=$1")
        .bind(attempt)
        .bind(json!({"output":{"status_code":200}}))
        .execute(&mut *leased)
        .await?;
    assert_eq!(recover(&mut leased, Some(run)).await?, (0, Some(until)));
    assert!(page(&mut leased, None, 4, Some(run), &[]).await?.is_empty());
    sqlx::query("UPDATE process_runs SET engine_metadata=jsonb_set(engine_metadata,
        '{native,lease_until}',to_jsonb(now()-interval '1 minute')) WHERE id=$1")
        .bind(run).execute(&mut *leased).await?;
    assert_eq!(recover(&mut leased, Some(run)).await?, (0, None));
    assert_eq!(page(&mut leased, None, 4, Some(run), &[]).await?[0].id, attempt);
    leased.rollback().await?;
    for (status, receipt) in [
        ("started", &claim),
        ("returned", &json!({"output":{"status_code":403}})),
        (
            "claiming",
            &json!({"arguments":{},"worker_token":token,"lease_until":"2000-01-01T00:00:00Z"}),
        ),
        ("tool_ready", &prepared),
    ] {
        let mut savepoint = tx.begin().await?;
        sqlx::query("UPDATE process_node_attempts SET status=$2,receipt=$3 WHERE id=$1")
            .bind(attempt)
            .bind(status)
            .bind(receipt)
            .execute(&mut *savepoint)
            .await?;
        sqlx::query("UPDATE process_runs SET status='cancelling' WHERE id=$1")
            .bind(run)
            .execute(&mut *savepoint)
            .await?;
        assert_eq!(recover(&mut savepoint, Some(run)).await?.0, 0);
        assert_eq!(
            sqlx::query_as::<_, (String, Value)>(inspect)
                .bind(attempt)
                .fetch_one(&mut *savepoint)
                .await?,
            (status.into(), receipt.clone())
        );
        savepoint.rollback().await?;
    }
    assert_eq!(recover(&mut tx, Some(run)).await?.0, 1);
    assert_eq!(recover(&mut tx, Some(run)).await?.0, 0);
    assert_eq!(
        sqlx::query_as::<_, (String, Value)>(inspect)
            .bind(attempt)
            .fetch_one(&mut *tx)
            .await?,
        ("rest_ready".into(), prepared.clone())
    );
    assert_eq!(sqlx::query("UPDATE process_node_attempts SET status='started' WHERE id=$1 AND status='claiming' AND receipt->>'worker_token'=$2")
        .bind(attempt).bind(token).execute(&mut *tx).await?.rows_affected(),0);
    sqlx::query("UPDATE process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native,cancel_requested}','true') WHERE id=$1")
        .bind(run).execute(&mut *tx).await?;
    assert_eq!(recover(&mut tx, Some(run)).await?.0, 1);
    assert_eq!(
        sqlx::query_as::<_, (String, Value)>(inspect)
            .bind(attempt)
            .fetch_one(&mut *tx)
            .await?,
        ("cancelled".into(), prepared)
    );
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_rest_applies_returned_once_and_dispatches_only_live_intents()
-> Result<(), sqlx::Error> {
    use axum::{Json, Router, routing::post};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    let service = Router::new().route(
        "/synthetic",
        post(move || async move {
            observed.fetch_add(1, Ordering::SeqCst);
            Json(json!({"method":"POST"}))
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, service).await.unwrap() });
    let code = format!("rest_{}", Uuid::new_v4().simple());
    let owner = user(&pool, &code, true).await.0;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (
        INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO agents(code,user_id,title_id,first_name,last_name)
        SELECT $1,$2,id,'Synthetic','REST' FROM title RETURNING id",
    )
    .bind(&code)
    .bind(owner)
    .fetch_one(&pool)
    .await?;
    let work = Uuid::new_v4();
    sqlx::query("INSERT INTO work(id,label,ai,cost,agent_id) VALUES($1,'REST',false,0,$2)")
        .bind(work)
        .bind(agent)
        .execute(&pool)
        .await?;
    let (_, run) = seed_run(&pool, agent, work, true).await;
    let mut tx = pool.begin().await?;
    let (node, attempt) = (Uuid::new_v4(), Uuid::new_v4());
    legacy_graph::fixture(&mut tx, run, node, attempt, &code).await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('galaris','Galaris','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE process_definitions SET service_id=(SELECT id FROM services WHERE code='galaris'),bpmn_xml='<definitions/>'
        WHERE id=(SELECT process_id FROM process_runs WHERE id=$1)").bind(run).execute(&mut *tx).await?;
    sqlx::query("UPDATE process_runs r SET launch_snapshot=jsonb_build_object('workflow_id',d.engine_process_id,
       'definition',r.launch_snapshot->'definition') FROM process_definitions d WHERE d.id=r.process_id AND r.id=$1")
        .bind(run).execute(&mut *tx).await?;
    let connection:i32=sqlx::query_scalar("WITH s AS (
        INSERT INTO services(code,label,description,connection_schema,rest_config)
        VALUES($1,$1,'','{}',$2) RETURNING id)
        INSERT INTO connections(service_id,agent_id,active,singleton_key) SELECT id,$3,true,NULL FROM s RETURNING id")
        .bind(&code).bind(json!({"base_url":base})).bind(agent).fetch_one(&mut *tx).await?;
    let mut rotation = tx.begin().await?;
    sqlx::query("WITH extra AS(
        INSERT INTO process_node_runs(id,run_id,node_key,occurrence,status)
        SELECT gen_random_uuid(),$1,'api','other-'||i,'waiting' FROM generate_series(1,4) i RETURNING id)
        INSERT INTO process_node_attempts(id,node_run_id,number,status,receipt,created_at)
        SELECT gen_random_uuid(),id,1,'rest_ready','{}',now()-interval '1 minute' FROM extra")
        .bind(run).execute(&mut *rotation).await?;
    let first = page(&mut rotation, None, 4, Some(run), &[]).await?;
    assert_eq!(first.len(), 4);
    for entry in &first {
        assert!(advance(&mut rotation, entry.id, None).await?.is_none());
    }
    let next = page(&mut rotation, first.last().copied(), 1, Some(run), &[]).await?;
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].id, attempt);
    let wrapped = page(&mut rotation, next.last().copied(), 4, Some(run), &[]).await?;
    assert!(wrapped.iter().map(|p| p.id).eq(first.iter().map(|p| p.id)));

    // The last transport has returned. A full newer page would keep
    // pushing the cursor forward even though this result is already due.
    sqlx::query("UPDATE process_node_runs SET status='completed' WHERE run_id=$1 AND id<>$2")
        .bind(run).bind(node).execute(&mut *rotation).await?;
    sqlx::query("UPDATE process_node_attempts SET status='returned',receipt=$2 WHERE id=$1")
        .bind(attempt)
        .bind(json!({"output":{"body":{"method":"POST"},"headers":{},"status_code":200}}))
        .execute(&mut *rotation).await?;
    sqlx::query("WITH extra AS(
        INSERT INTO process_node_runs(id,run_id,node_key,occurrence,status)
        SELECT gen_random_uuid(),$1,'api','new-'||i,'waiting' FROM generate_series(1,4) i RETURNING id)
        INSERT INTO process_node_attempts(id,node_run_id,number,status,receipt,created_at)
        SELECT gen_random_uuid(),id,1,'rest_ready','{}',clock_timestamp() FROM extra")
        .bind(run).execute(&mut *rotation).await?;
    let eligible = page(&mut rotation, next.last().copied(), 4, Some(run), &[]).await?;
    assert_eq!(eligible.len(), 4);
    assert_eq!(eligible[0].id, attempt);
    rotation.rollback().await?;
    let mut disabled = tx.begin().await?;
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *disabled)
        .await?;
    assert!(advance(&mut disabled, attempt, None).await?.is_none());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM process_node_attempts WHERE id=$1")
            .bind(attempt)
            .fetch_one(&mut *disabled)
            .await?,
        "failed"
    );
    disabled.rollback().await?;
    let mut expired = tx.begin().await?;
    sqlx::query("UPDATE process_node_attempts SET status='started',receipt=receipt||jsonb_build_object('lease_until',now()-interval '1 minute') WHERE id=$1")
        .bind(attempt).execute(&mut *expired).await?;
    assert!(advance(&mut expired, attempt, None).await?.is_none());
    assert!(advance(&mut expired, attempt, None).await?.is_none());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT error_code FROM process_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&mut *expired)
            .await?,
        "effect_outcome_unknown"
    );
    expired.rollback().await?;
    for (http, conflict) in [(200, false), (403, false), (200, true)] {
        let mut test = tx.begin().await?;
        sqlx::query("UPDATE process_node_attempts SET status='returned',receipt=$2 WHERE id=$1")
            .bind(attempt)
            .bind(json!({"output":{"body":{"method":"POST"},"headers":{},"status_code":http}}))
            .execute(&mut *test)
            .await?;
        if conflict {
            sqlx::query("UPDATE process_runs SET data=$2 WHERE id=$1")
                .bind(run)
                .bind(json!({"method":{"type":"string","value":"prior"}}))
                .execute(&mut *test)
                .await?;
        }
        assert!(advance(&mut test, attempt, None).await?.is_none());
        assert!(advance(&mut test, attempt, None).await?.is_none());
        let (status, error, data, revision): (String, Option<String>, Value, i32) = sqlx::query_as(
            "SELECT status,error_code,data,data_revision FROM process_runs WHERE id=$1",
        )
        .bind(run)
        .fetch_one(&mut *test)
        .await?;
        if conflict {
            assert_eq!(error.as_deref(), Some("node_failed"));
            assert_eq!(data["method"]["value"], "prior");
        } else if http == 403 {
            assert_eq!(error.as_deref(), Some("rest_http_error"));
            assert_eq!(revision, 1);
        } else {
            assert_eq!(status, "success");
            assert_eq!(revision, 2);
            assert_eq!(data["method"]["value"], "POST");
            let hash: String = sqlx::query_scalar(
                "SELECT execution_state->'integrations'->>$2 FROM process_runs WHERE id=$1",
            )
            .bind(run)
            .bind(format!("activity:{node}"))
            .fetch_one(&mut *test)
            .await?;
            assert_eq!(
                hash,
                "bbfc6550c7e3fc0d85b3522350cecd51e2962a90c69104520a7699a9f3047796"
            );
        }
        test.rollback().await?;
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    sqlx::query("UPDATE process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native,paused}','true') WHERE id=$1")
        .bind(run).execute(&mut *tx).await?;
    assert!(page(&mut tx, None, 4, Some(run), &[]).await?.is_empty());
    assert!(advance(&mut tx, attempt, None).await?.is_none());
    sqlx::query("UPDATE process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native,paused}','false') WHERE id=$1")
        .bind(run).execute(&mut *tx).await?;
    assert!(page(&mut tx, None, 4, Some(run), &[attempt]).await?.is_empty());
    assert_eq!(page(&mut tx, None, 4, Some(run), &[]).await?.len(), 1);
    tx.commit().await?;
    let (left, right) = tokio::join!(step(&pool, attempt, None), step(&pool, attempt, None));
    left?;
    right?;
    step(&pool, attempt, None).await?;
    step(&pool, attempt, None).await?;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let output:Value=sqlx::query_scalar("SELECT output FROM process_runs WHERE id=$1 AND status='success'
      AND data_revision=2 AND (SELECT count(*) FROM process_variable_changes WHERE occurrence_id=$2)=1")
        .bind(run).bind(node).fetch_one(&pool).await?;
    assert_eq!(output, json!({"method":{"type":"string","value":"POST"}}));
    server.abort();
    Ok(())
}
