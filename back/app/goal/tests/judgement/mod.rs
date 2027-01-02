use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::{
        goal::{
            manual_run::serve_manual_runs,
            router::{
                routes,
                tests::{call, user},
            },
            terminal::{
                advance,
                tests::{OBSERVED, executor, model},
            },
        },
        llm::fixture_catalog::with_catalog_slot, inference::worker,
        goal::execution_port::work::native_text,
    },
    core::http::AppState,
};

async fn decide(
    State((calls, dispatch, fail_final)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>, bool)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(headers["authorization"], "Bearer synthetic-goal-decision");
    assert_eq!(body["model"], "synthetic-goal-judge");
    let assert_scope = body["questions"].as_object().unwrap();
    if assert_scope.contains_key("dispatch") {
        dispatch.fetch_add(1, Ordering::SeqCst);
        assert_eq!(assert_scope.len(), 3);
        return Json(
            json!({"model":"synthetic-goal-judge","id":"synthetic-work-route",
            "answers":{"dispatch":{"choice":"EXEC:standard"},"language":{"choice":"en"},
                "organization":{"choice":"direct"}},
            "usage":{"input_tokens":11,"output_tokens":2,"cost":0.012}}),
        )
        .into_response();
    }
    let number = calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(assert_scope.len(), 1);
    let criteria = assert_scope["action"]["criteria"].as_object().unwrap();
    assert_eq!(
        criteria.keys().map(String::as_str).collect::<Vec<_>>(),
        ["CONTINUE", "STOP"]
    );
    let state = body["state"].as_str().unwrap();
    assert!(state.contains("Follow the synthetic inventory until verified."));
    assert!(state.contains(OBSERVED));
    assert!(state.contains("end-of-full-tracking-evidence"));
    if fail_final && number == 1 {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    Json(
        json!({"model":"synthetic-goal-judge","id":"synthetic-paid-goal-verdict",
        "answers":{"action":{"choice":"STOP","confidence":0.95}},
        "usage":{"input_tokens":11,"output_tokens":2,"cost":0.031}}),
    )
    .into_response()
}

async fn wait_state(pool: &PgPool, operation: Uuid) -> String {
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let state: String = sqlx::query_scalar("SELECT status FROM llm_inferences WHERE id=$1")
                .bind(operation)
                .fetch_one(pool)
                .await
                .unwrap();
            if matches!(
                state.as_str(),
                "completed" | "failed" | "interrupted" | "stopped"
            ) {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Goal Decision operation did not settle")
}

async fn assert_terminal(pool: &PgPool, operation: Uuid, expected: &str) {
    let status = wait_state(pool, operation).await;
    if status != expected {
        let error = InferenceStore::new(pool.clone())
            .read(operation)
            .await
            .unwrap()
            .attempts
            .pop()
            .and_then(|attempt| attempt.result)
            .map(|result| result["metadata"]["error"].clone());
        panic!("Expected Goal decision {expected}, got {status}: {error:?}");
    }
}

async fn lease(pool: &PgPool, cycle: Uuid) -> Uuid {
    sqlx::query_scalar::<_, Uuid>("SELECT lease_token FROM goal_cycles WHERE id=$1")
        .bind(cycle)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn call_count(pool: &PgPool, work: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM llm_calls WHERE work_id=$1 AND purpose='goal.tracking'",
    )
    .bind(work)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_goal_native_decision_fences_revisions_and_replays_one_paid_call() {
    run(Final::Stop).await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_goal_native_decision_provider_failure_continues_without_text_fallback() {
    run(Final::ProviderFailure).await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_goal_native_decision_lost_receipt_preserves_cost_without_reissuing_stop() {
    run(Final::LostReceipt).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Final {
    Stop,
    ProviderFailure,
    LostReceipt,
}

async fn run(outcome: Final) {
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    with_catalog_slot(&pool, "openrouter", with_catalog_slot(&pool, "anthropic-api", async {
        exercise(&pool, outcome).await.unwrap();
    })).await;
}

async fn exercise(pool: &PgPool, outcome: Final) -> Result<(), Box<dyn std::error::Error>> {
    let fail_final = outcome == Final::ProviderFailure;
    let (owner, editor) = user(pool, &["GOAL_EDIT"]).await;
    let (requester, referrer) = user(pool, &["LLM_API_ACCESS"]).await;
    let fixture = Uuid::new_v4().simple();
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host = format!("http://{}", upstream.local_addr()?);
    let calls = Arc::new(AtomicUsize::new(0));
    let decisions = Arc::new(AtomicUsize::new(0));
    let dispatched = Arc::new(AtomicUsize::new(0));
    let fake = Router::new()
        .merge(executor::provider(calls.clone()))
        .merge(
            Router::new()
                .route("/work/v1/chat/completions", post(model))
                .with_state(calls.clone()),
        )
        .merge(
            Router::new()
                .route("/api/alpha/decisions", post(decide))
                .with_state((decisions.clone(), dispatched.clone(), fail_final)),
        );
    let upstream = tokio::spawn(async move { axum::serve(upstream, fake).await.unwrap() });
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let execution = executor::install(pool, &format!("{host}/v1"), &encryption).await?;
    let provider:i32=sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,max_concurrent_calls,user_id) VALUES($1,$2,2,$3) RETURNING id",
    ).bind(format!("Synthetic Goal Work {fixture}")).bind(format!("{host}/work/v1"))
        .bind(requester).fetch_one(pool).await?;
    let decision_provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key)
            VALUES($1,'openrouter','openai_compatible',$2,'synthetic-goal-decision') RETURNING id",
    )
    .bind(format!("Synthetic Goal judge {fixture}"))
    .bind(format!("{host}/api/v1"))
    .fetch_one(pool)
    .await?;
    let work_model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label)
            VALUES($1,$2,'synthetic-work','Synthetic Goal Work model') RETURNING id",
    )
    .bind(provider)
    .bind(format!("goal-dec-work-{fixture}"))
    .fetch_one(pool)
    .await?;
    let judge:i32=sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
         VALUES($1,$2,'synthetic-goal-judge','Synthetic Goal Decision','decision','[\"decision\"]') RETURNING id",
    ).bind(decision_provider).bind(format!("goal-dec-judge-{fixture}")).fetch_one(pool).await?;
    let profile:i32=sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id,
            decision_fallback_policy,decision_llm_id)
            VALUES($1,'Synthetic Goal profile',now(),now(),$2,$4,'text_on_failure',$3) RETURNING id",
    ).bind(format!("goal-dec-profile-{fixture}")).bind(work_model).bind(judge).bind(execution).fetch_one(pool).await?;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id")
            .fetch_one(pool)
            .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
            VALUES($1,$2,$3,'Synthetic','Judge','internal',$4) RETURNING id",
    )
    .bind(format!("goal-dec-{fixture}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema,can_disable)
        VALUES('chat','Chat','Synthetic native Chat','{}',false) ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await?;
    let server = tokio::net::TcpListener::bind("127.0.0.1:8000").await?;
    let api = format!("http://{}/api", server.local_addr()?);
    let uri = format!("{api}/goals");
    let app = routes()
        .merge(crate::app::inference::inference_router::routes())
        .merge(crate::app::inference::embedded_anthropic::routes())
        .with_state(AppState {
            pool: pool.clone(),
            encryption: Some(encryption.clone()),
            secure_cookies: false,
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move {
        axum::serve(server, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .await.unwrap()
    });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build()?;
    let (status,goal)=call(&client,Method::POST,&uri,Some(&editor),Some(json!({
        "title":"Synthetic native Goal judgement","description":"<p>Follow the synthetic inventory until verified.</p>",
        "agent_id":agent,"referrer":{"type":"MESSENGER","connection_id":connection,
           "user_id":format!("user:{requester}"),"display_name":"Synthetic requester"}
    }))).await;
    assert_eq!(status, StatusCode::CREATED, "{goal}");
    let goal_id = Uuid::parse_str(goal["id"].as_str().unwrap())?;
    let document = Uuid::parse_str(goal["tracking_document_id"].as_str().unwrap())?;
    let detail = format!("{uri}/{goal_id}");
    let (status, queued) = call(
        &client,
        Method::POST,
        &format!("{detail}/run-now"),
        Some(&editor),
        Some(json!({"expected_revision":goal["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{queued}");
    let goal_stop = CancellationToken::new();
    let goal_worker = tokio::spawn(serve_manual_runs(
        pool.clone(),
        encryption.clone(),
        goal_stop.clone(),
    ));
    let (cycle, work): (Uuid, Uuid) = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(pair) =
                sqlx::query_as("SELECT id,work_id FROM goal_cycles WHERE goal_id=$1")
                    .bind(goal_id)
                    .fetch_optional(pool)
                    .await
                    .unwrap()
            {
                return pair;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    goal_stop.cancel();
    goal_worker.await?;
    let work_stop = CancellationToken::new();
    let work_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        work_stop.clone(),
    ));
    let inference = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        work_stop.clone(),
    ));
    let status = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let status: String = sqlx::query_scalar("SELECT status::text FROM work WHERE id=$1")
                .bind(work)
                .fetch_one(pool)
                .await
                .unwrap();
            if matches!(status.as_str(), "SUCCESS" | "ERROR") {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    })
    .await?;
    if status != "SUCCESS" {
        let error: Option<String> = sqlx::query_scalar("SELECT last_error FROM work WHERE id=$1")
            .bind(work).fetch_one(pool).await?;
        panic!("Goal Work ended in {status} with {error:?}");
    }
    work_stop.cancel();
    work_worker.await?;
    inference.await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(dispatched.load(Ordering::SeqCst), 1);

    advance(pool, Some(&encryption), &mut None).await?;
    let invalid = lease(pool, cycle).await;
    let protected = format!("{api}/llm/openai/inferences/{invalid}");
    assert_eq!(
        call(&client, Method::GET, &protected, Some(&referrer), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(
            &client,
            Method::POST,
            &format!("{protected}/commands"),
            Some(&referrer),
            Some(json!({"action":"replay"}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    advance(pool, Some(&encryption), &mut None).await?;
    assert_eq!(lease(pool, cycle).await, invalid);
    // Revoke the stored proof before the first physical admission. The
    // Document write is synthetic, but its revision/lock counters are real.
    let text = format!("<p>{} end-of-full-tracking-evidence</p>", "a".repeat(21500));
    sqlx::query("UPDATE documents SET content=$2,revision=revision+1,lock_version=lock_version+1 WHERE id=$1")
        .bind(document).bind(&text).execute(pool).await?;
    let stop = CancellationToken::new();
    let worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        stop.clone(),
    ));
    assert_ne!(wait_state(pool, invalid).await, "completed");
    assert_eq!(decisions.load(Ordering::SeqCst), 0);
    assert_eq!(call_count(pool, work).await, 0);
    stop.cancel();
    worker.await?;
    advance(pool, Some(&encryption), &mut None).await?;
    advance(pool, Some(&encryption), &mut None).await?;
    let before_pause = lease(pool, cycle).await;
    assert_ne!(before_pause, invalid);
    let settings: Option<String> =
        sqlx::query_scalar("SELECT value FROM params WHERE name='goal.runtime.settings'")
            .fetch_one(pool)
            .await?;
    sqlx::query("UPDATE params SET value=$1 WHERE name='goal.runtime.settings'")
        .bind(r#"{"goals_paused":true}"#)
        .execute(pool)
        .await?;
    let stop = CancellationToken::new();
    let worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        stop.clone(),
    ));
    assert_ne!(wait_state(pool, before_pause).await, "completed");
    assert_eq!(call_count(pool, work).await, 0);
    sqlx::query("UPDATE params SET value=$1 WHERE name='goal.runtime.settings'")
        .bind(settings)
        .execute(pool)
        .await?;
    advance(pool, Some(&encryption), &mut None).await?;
    advance(pool, Some(&encryption), &mut None).await?;
    assert_eq!(lease(pool, cycle).await, before_pause);
    stop.cancel();
    worker.await?;
    // Move the persisted retry clock rather than waiting on elapsed wall time.
    sqlx::query(
        "UPDATE goal_cycles SET lease_expires_at=statement_timestamp()-interval '1 second'
        WHERE id=$1 AND lease_owner=$2",
    )
    .bind(cycle)
    .bind(NO_CALL_OWNER)
    .execute(pool)
    .await?;
    advance(pool, Some(&encryption), &mut None).await?;
    let paid_but_stale = lease(pool, cycle).await;
    assert_ne!(paid_but_stale, before_pause);
    let mut tx = pool.begin().await?;
    let request = InferenceStore::new(pool.clone())
        .queued_request_in(&mut tx, paid_but_stale)
        .await?
        .expect("queued decision");
    assert!(request["deadline_seconds"].is_null());
    let unbounded: bool =
        sqlx::query_scalar("SELECT lease_expires_at IS NULL FROM goal_cycles WHERE id=$1")
            .bind(cycle)
            .fetch_one(&mut *tx)
            .await?;
    assert!(unbounded);
    // A previous server may have persisted a timer. The exact durable call
    // remains authorized while its agent, evidence and ownership are current.
    sqlx::query("UPDATE goal_cycles SET lease_expires_at=now()-interval '1 day' WHERE id=$1")
        .bind(cycle)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let stop = CancellationToken::new();
    let worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        stop.clone(),
    ));
    assert_terminal(pool, paid_but_stale, "completed").await;
    assert_eq!(decisions.load(Ordering::SeqCst), 1);

    // A real paid STOP must not undo the pause made before publication.
    let (_, current) = call(&client, Method::GET, &detail, Some(&editor), None).await;
    let (status, paused) = call(
        &client,
        Method::POST,
        &format!("{detail}/pause"),
        Some(&editor),
        Some(json!({"expected_revision":current["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    advance(pool, Some(&encryption), &mut None).await?;
    let state: (Option<String>, f64) =
        sqlx::query_as("SELECT verdict::text,judge_cost FROM goal_cycles WHERE id=$1")
            .bind(cycle)
            .fetch_one(pool)
            .await?;
    assert_eq!(state.0, None);
    assert!((state.1 - 0.031).abs() < 0.00001);
    let (_, stays_paused) = call(&client, Method::GET, &detail, Some(&editor), None).await;
    assert_eq!(stays_paused["status"], "PAUSED");
    let (status, resumed) = call(
        &client,
        Method::POST,
        &format!("{detail}/resume"),
        Some(&editor),
        Some(json!({"expected_revision":stays_paused["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    let (mut first, mut second) = (None, None);
    let (a, b) = tokio::join!(
        advance(pool, Some(&encryption), &mut first),
        advance(pool, Some(&encryption), &mut second)
    );
    a?;
    b?;
    let final_receipt = lease(pool, cycle).await;
    assert_ne!(final_receipt, paid_but_stale);
    assert_terminal(
        pool,
        final_receipt,
        if fail_final { "failed" } else { "completed" },
    )
    .await;
    let (input, result): (Value, Value) = sqlx::query_as(
        "SELECT i.request,a.result FROM llm_inferences i
         JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
         WHERE i.id=$1",
    )
    .bind(final_receipt)
    .fetch_one(pool)
    .await?;
    assert!(input["run_file"].is_string() && result["run_file"].is_string());
    assert!(input.get("prompt").is_none() && input.get("system_prompt").is_none());
    assert!(result.get("structured_output").is_none() && result.get("messages").is_none());
    assert!(!input.to_string().contains("end-of-full-tracking-evidence"));
    if outcome == Final::Stop {
        // Changes to the next model and to document metadata cannot
        // invalidate the completed decision or cause a second payment.
        sqlx::query("UPDATE llm_profiles SET decision_llm_id=NULL WHERE id=$1")
            .bind(profile)
            .execute(pool)
            .await?;
        sqlx::query("UPDATE documents SET lock_version=lock_version+1 WHERE id=$1")
            .bind(document)
            .execute(pool)
            .await?;
    }
    if outcome == Final::LostReceipt {
        // Simulate losing the private run directory, keeping SQL receipts intact.
        crate::app::inference::store::files::cleanup_test_run(final_receipt);
        // A transient storage outage is retried before acknowledging the loss.
        advance(pool, Some(&encryption), &mut None).await?;
        assert_eq!(lease(pool, cycle).await, final_receipt);
        sqlx::query("UPDATE goal_cycles SET lease_expires_at=now()-interval '1 second' WHERE id=$1")
            .bind(cycle)
            .execute(pool)
            .await?;
    }
    let (a, b) = tokio::join!(
        advance(pool, Some(&encryption), &mut first),
        advance(pool, Some(&encryption), &mut second)
    );
    a?;
    b?;
    advance(pool, Some(&encryption), &mut None).await?;
    let (_, done) = call(&client, Method::GET, &detail, Some(&editor), None).await;
    assert_eq!(
        done["status"],
        if outcome == Final::Stop { "COMPLETED" } else { "ACTIVE" }
    );
    assert_eq!(
        done["last_verdict"],
        if outcome == Final::Stop { "STOP" } else { "CONTINUE" }
    );
    assert_eq!(done["last_error"].is_string(), outcome != Final::Stop);
    assert_eq!(done["tracking_content"], text);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(dispatched.load(Ordering::SeqCst), 1);
    assert_eq!(decisions.load(Ordering::SeqCst), 2);
    assert_eq!(call_count(pool, work).await, 2);
    let accounting:(f64,i32,Option<i32>,Option<String>)=sqlx::query_as(
        "SELECT judge_cost,judge_attempt_count,judge_llm_id,continuation_context FROM goal_cycles WHERE id=$1",
    ).bind(cycle).fetch_one(pool).await?;
    assert!((accounting.0 - if fail_final { 0.031 } else { 0.062 }).abs() < 0.00001);
    assert_eq!(
        (accounting.1, accounting.2, accounting.3.as_deref()),
        (4, Some(judge), Some(OBSERVED))
    );
    assert!(
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT data->'retention_reasons' FROM work WHERE id=$1",
        )
        .bind(work)
        .fetch_one(pool)
        .await?
        .is_none()
    );
    stop.cancel();
    worker.await?;
    server.abort();
    upstream.abort();
    Ok(())
}
