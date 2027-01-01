use std::{sync::Arc, time::Duration};

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::process::{
        external_dispatch, external_refresh,
        sharing_router::tests::{token, user},
    },
    core::crypto::Encryption,
};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and exclusive n8n parameters"]
async fn postgres_process_external_admission_serializes_replays_before_dispatch() {
    crate::subscribe_process_events();
    let _settings = crate::bridge::n8n::TEST_SETTINGS.lock().await;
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
    let workflow = format!("report{}", Uuid::new_v4().simple());
    let owner = user(&pool, &format!("launch-{workflow}"), false).await;
    let outsider = user(&pool, &format!("other-{workflow}"), false).await;
    let denied = user(&pool, &format!("denied-{workflow}"), false).await;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT r.id,p.id FROM public.roles r,public.privileges p WHERE r.id IN ($1,$2) AND p.code='PROCESS_LAUNCH'")
        .bind(owner.1).bind(outsider.1).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES('n8n','Synthetic','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (definition,agent):(i32,i32)=sqlx::query_as(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
         agent AS (
            INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
            SELECT $1,$2,id,'Synthetic','Process' FROM title RETURNING id
         ), config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'process') RETURNING id
         )
         INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
         SELECT agent.id,s.id,$1,'Synthetic report',config.id,'process'
         FROM public.services s,agent,config WHERE s.code='n8n' RETURNING id,agent_id"
    ).bind(&workflow).bind(owner.0).fetch_one(&pool).await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/processes", listener.local_addr().unwrap());
    let app = routes()
        .merge(external_refresh::routes())
        .merge(super::super::run_download::routes())
        .merge(crate::app::process::external_cancel::routes())
        .merge(external_callback::routes())
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let owner_token = token(&owner, &key);
    let launch = |bearer: &str, body: &Value| {
        client
            .post(format!("{base}/runs"))
            .bearer_auth(bearer)
            .json(body)
            .send()
    };
    let body = json!({"workflow_id":workflow,"agent_id":agent,"input":{"count":1},"idempotency_key":" first "});
    for (account, status) in [
        (&denied, StatusCode::FORBIDDEN),
        (&outsider, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            launch(&token(account, &key), &body).await.unwrap().status(),
            status
        );
    }
    let mut invalid = body.clone();
    invalid["idempotency_key"] = json!("other");
    invalid["files"] = json!([{"uri":"file:///tmp/report.txt"}]);
    assert_eq!(
        launch(&owner_token, &invalid).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    invalid["files"] = json!([]);
    invalid["work_id"] = json!(Uuid::new_v4());
    assert_eq!(
        launch(&owner_token, &invalid).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let (a, b) = tokio::join!(launch(&owner_token, &body), launch(&owner_token, &body));
    let mut first = Vec::new();
    for response in [a.unwrap(), b.unwrap()] {
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        first.push(response.json::<Value>().await.unwrap());
    }
    let id = first[0]["run_id"].as_str().unwrap();
    assert_eq!(first[0]["run_id"], first[1]["run_id"]);
    assert_ne!(first[0]["deduplicated"], first[1]["deduplicated"]);
    assert_eq!(first[0]["status"], "queued");
    assert_eq!(first[0]["tool"], "n8n");
    assert!(first[0]["tracking_message"].as_str().unwrap().contains(id));
    assert!(first[0].get("callback_token").is_none());
    let saved:bool=sqlx::query_scalar(
        "SELECT count(*)=1 AND bool_and(r.idempotency_key='first' AND r.requester_user_id=$2
           AND j.status='pending' AND j.attempts=0 AND r.engine_run_id IS NULL
           AND r.input=r.launch_snapshot->'input' AND r.input=$3
           AND r.launch_snapshot->>'external_dispatch_runtime'='rust'
           AND r.launch_snapshot->>'external_dispatch_role_id'=$4
           AND length(r.callback_token)=56 AND length(r.content_fingerprint)=64
           AND (SELECT array_agg(e.event_type::text ORDER BY e.id)
                FROM public.process_run_events e WHERE e.run_id=r.id)=ARRAY['run.created','engine.start.requested'])
         FROM public.process_runs r JOIN public.process_start_jobs j ON j.run_id=r.id WHERE process_id=$1"
    ).bind(definition).bind(owner.0).bind(&body["input"]).bind(owner.1.to_string()).fetch_one(&pool).await.unwrap();
    assert!(saved);
    // Older versions accepted public keys with reserved prefixes. Only a
    // matching public receipt is eligible for replay under the new spelling.
    let mut legacy = body.clone();
    legacy["idempotency_key"] = json!("goal-cycle:legacy");
    sqlx::query("UPDATE public.process_runs SET idempotency_key=$2 WHERE id=$1")
        .bind(Uuid::parse_str(id).unwrap())
        .bind("goal-cycle:legacy")
        .execute(&pool)
        .await
        .unwrap();
    let previous = launch(&owner_token, &legacy)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(previous["deduplicated"], true);
    assert_eq!(previous["run_id"], id);
    sqlx::query("UPDATE public.process_runs SET idempotency_key='first' WHERE id=$1")
        .bind(Uuid::parse_str(id).unwrap())
        .execute(&pool)
        .await
        .unwrap();

    external_dispatch::tests::verify(
        &state,
        agent,
        (owner.0, owner.1),
        definition,
        &workflow,
        (&base, &owner_token),
    )
    .await;

    let implicit = json!({"workflow_id":workflow,"agent_id":agent,"input":{"count":42}});
    let (a, b) = tokio::join!(
        launch(&owner_token, &implicit),
        launch(&owner_token, &implicit)
    );
    let a = a.unwrap().json::<Value>().await.unwrap();
    let b = b.unwrap().json::<Value>().await.unwrap();
    assert_eq!(a["run_id"], b["run_id"]);
    assert_ne!(a["run_id"], id);
    assert_ne!(a["deduplicated"], b["deduplicated"]);

    for (account, status) in [
        (&denied, StatusCode::FORBIDDEN),
        (&outsider, StatusCode::NOT_FOUND),
        (&owner, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let response = client
            .post(format!("{base}/runs/{id}/retry"))
            .bearer_auth(token(account, &key))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }

    // Work launched from an activity inherits the engine-owned attempt.
    // Cancelling that activity must prevent admission before any job exists.
    let owner_work = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work(id,label,ai,cost,agent_id) VALUES($1,'Origin',true,0,$2)")
        .bind(owner_work)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    let (_, parent) =
        crate::app::process::run_router::tests::seed_run(&pool, agent, owner_work, true).await;
    let work = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    sqlx::query("UPDATE public.process_runs SET status='running' WHERE id=$1")
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "WITH work AS (
           INSERT INTO public.work(id,label,ai,cost,agent_id,status,data)
           VALUES($1,'Synthetic activity',true,0,$2,'DISPATCH','{}') RETURNING id
         ), node AS (
           INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status)
           VALUES(gen_random_uuid(),$3,'example','example','cancelling') RETURNING id
         )
         INSERT INTO public.process_node_attempts(id,node_run_id,number,work_id,status)
         SELECT $4,node.id,1,work.id,'accepted' FROM work,node",
    )
    .bind(work)
    .bind(agent)
    .bind(parent)
    .bind(attempt)
    .execute(&pool)
    .await
    .unwrap();
    let nested =
        json!({"workflow_id":workflow,"agent_id":agent,"work_id":work,"idempotency_key":"nested"});
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT r.id,p.id FROM public.roles r,public.privileges p
        WHERE (r.id IN ($1,$2) AND p.code='WORK_EDIT') OR (r.id=$2 AND p.code='AGENT_MANAGE_ALL')",
    )
    .bind(owner.1)
    .bind(outsider.1)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        launch(&owner_token, &nested).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE public.process_node_runs SET status='running' WHERE run_id=$1")
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    let other:Uuid=sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
         agent AS (
           INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
           SELECT $1,$2,id,'Other','Agent' FROM title RETURNING id
         ), moved AS (
           UPDATE public.process_runs SET launcher_agent_id=agent.id FROM agent WHERE process_runs.id=$3
         )
         INSERT INTO public.work(id,label,ai,cost,agent_id,status,data)
         VALUES(gen_random_uuid(),'Other',true,0,$4,'DISPATCH','{}') RETURNING id"
    ).bind(format!("other-{workflow}")).bind(owner.0).bind(parent).bind(agent)
    .fetch_one(&pool).await.unwrap();
    assert_eq!(
        launch(&owner_token, &nested).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE public.process_runs SET launcher_agent_id=$2 WHERE id=$1")
        .bind(parent)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    for (phase, cancelled) in [("SUCCESS", false), ("DISPATCH", true), ("DISPATCH", false)] {
        sqlx::query(
            "UPDATE public.work SET status=$2::text::workstatus,cancel_requested=$3 WHERE id=$1",
        )
        .bind(work)
        .bind(phase)
        .bind(cancelled)
        .execute(&pool)
        .await
        .unwrap();
        if cancelled || phase == "SUCCESS" {
            assert_eq!(
                launch(&owner_token, &nested).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
    }
    // Long acyclic histories remain admissible. A cycle cannot resolve
    // an ancestor, and must fail without leaving a queued child.
    let mut tx = pool.begin().await.unwrap();
    let mut ancestor = parent;
    for _ in 0..40 {
        ancestor = sqlx::query_scalar(
            "WITH next AS (
               INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
                  correlation_id,callback_token,status,launch_snapshot)
               SELECT gen_random_uuid(),process_id,launcher_agent_id,engine_code,
                  gen_random_uuid()::text,'synthetic-token','running','{}'
               FROM public.process_runs WHERE id=$1 RETURNING id)
             UPDATE public.process_runs SET parent_run_id=next.id FROM next
             WHERE process_runs.id=$1 RETURNING next.id",
        )
        .bind(ancestor)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    }
    assert_eq!(
        validate_origin(&mut tx, work, agent).await.unwrap(),
        Some((parent, parent, attempt))
    );
    sqlx::query("UPDATE public.process_runs SET parent_run_id=$2 WHERE id=$1")
        .bind(ancestor)
        .bind(parent)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        validate_origin(&mut tx, work, agent)
            .await
            .unwrap_err()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    tx.rollback().await.unwrap();
    let child = launch(&owner_token, &nested).await.unwrap();
    assert_eq!(child.status(), StatusCode::ACCEPTED);
    let child = child.json::<Value>().await.unwrap();
    assert_eq!(child["deduplicated"], false);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT parent_run_id=$2 AND root_run_id=$2 AND caller_node_attempt_id=$3 AND work_id=$4
         FROM public.process_runs WHERE id=$1"
    ).bind(Uuid::parse_str(child["run_id"].as_str().unwrap()).unwrap())
      .bind(parent).bind(attempt).bind(work).fetch_one(&pool).await.unwrap());
    let child_id = Uuid::parse_str(child["run_id"].as_str().unwrap()).unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE public.work SET status='SUCCESS' WHERE id=$1")
        .bind(work).execute(&mut *tx).await.unwrap();
    assert!(external_dispatch::check_scheduled_delivery(&mut tx, child_id).await.unwrap());
    tx.rollback().await.unwrap();
    sqlx::query(
        "UPDATE public.process_runs SET status='success',finished_at=now(),output='{}' WHERE id=$1",
    )
    .bind(child_id)
    .execute(&pool)
    .await
    .unwrap();
    let other_token = token(&outsider, &key);
    for invocation in [Some("nested"), None] {
        let mut replay = nested.clone();
        replay["idempotency_key"] = json!(invocation);
        replay["wait_for_completion"] = json!(true);
        for (bearer, requested) in [
            (&owner_token, None),
            (&owner_token, Some(other)),
            (&other_token, Some(work)),
        ] {
            replay["work_id"] = json!(requested);
            assert_eq!(
                launch(bearer, &replay).await.unwrap().status(),
                StatusCode::CONFLICT
            );
        }
    }
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT await_work_id IS NULL AND await_resolved_at IS NULL
          AND NOT EXISTS(SELECT FROM public.work WHERE parent_id IN ($2,$3))
          FROM public.process_runs WHERE id=$1"
        )
        .bind(child_id)
        .bind(work)
        .bind(other)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    let mut replay = nested.clone();
    replay["wait_for_completion"] = json!(true);
    sqlx::query("UPDATE public.work SET paused=true,data=$2 WHERE id=$1")
        .bind(work)
        .bind(json!({"pause_reasons":["await"]}))
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..2 {
        let response = launch(&owner_token, &replay).await.unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let receipt = response.json::<Value>().await.unwrap();
        assert_eq!(receipt["run_id"], child["run_id"]);
        assert_eq!(receipt["deduplicated"], true);
        sqlx::query("UPDATE public.work SET status='SUCCESS' WHERE id=$1")
            .bind(work)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT r.await_resolved_at IS NOT NULL AND c.status='SUCCESS'
           AND c.parent_id=$2 AND (SELECT count(*) FROM public.work WHERE parent_id=$2)=1
           FROM public.process_runs r JOIN public.work c ON c.id=r.await_work_id WHERE r.id=$1"
        )
        .bind(child_id)
        .bind(work)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    sqlx::query("UPDATE public.process_definitions SET agent_id=NULL WHERE id=$1")
        .bind(definition)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        launch(&owner_token, &body).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "UPDATE public.process_start_jobs j SET status='cancelled' FROM public.process_runs r
        WHERE j.run_id=r.id AND r.process_id=$1 AND j.status='pending'",
    )
    .bind(definition)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.process_runs SET status='cancelled',finished_at=now() WHERE id=$1")
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    server.abort();
}
