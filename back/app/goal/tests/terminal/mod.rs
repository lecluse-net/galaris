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
    http::{StatusCode, header::CONTENT_TYPE},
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
        },
        inference::{embedded_anthropic,worker}, llm::fixture_catalog::with_catalog_slot,
        orchestration::work::native_text,
    },
    core::{http::AppState, crypto::Encryption},
};

pub(in crate::app::goal) mod executor;

pub(in crate::app::goal) const OBSERVED: &str =
    "Synthetic recorded Work result, preserved without rewriting.";

pub(in crate::app::goal) async fn model(
    State(calls): State<Arc<AtomicUsize>>,
    Json(request): Json<Value>,
) -> ([(axum::http::HeaderName, &'static str); 1], String) {
    calls.fetch_add(1, Ordering::SeqCst);
    // A Work executor may offer ordinary tools as well. Only a dispatcher
    // asks this provider for a routing decision.
    let (delta, reason) = if request["tools"].as_array().is_some_and(|tools| {
        tools.iter().any(|tool| {
            tool["function"]["name"] == "final_result"
                && tool["function"]["parameters"]["properties"].get("route").is_some()
        })
    }) {
        let args =
            json!({"route":"EXEC","effort":"standard","organization":"direct","language":"en"});
        (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":"goal_end_tool","type":"function",
         "function":{"name":"final_result","arguments":args.to_string()}}]}),
            "tool_calls",
        )
    } else {
        (json!({"role":"assistant","content":OBSERVED}), "stop")
    };
    let first = json!({"id":"goal_end","object":"chat.completion.chunk","created":1,"model":"synthetic-work",
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"goal_end","object":"chat.completion.chunk","created":1,"model":"synthetic-work",
        "choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {first}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_goal_terminal_reconciles_exact_work_once_and_never_fakes_a_declared_judge()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    with_catalog_slot(&pool, "anthropic-api", async {
        exercise_terminal(pool.clone()).await.unwrap();
    }).await;
    Ok(())
}

async fn exercise_terminal(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    let (owner, editor) = user(&pool, &["GOAL_EDIT"]).await;
    let (requester, _) = user(&pool, &[]).await;

    let upstream_socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let upstream_uri = format!("http://{}/v1", upstream_socket.local_addr()?);
    let calls = Arc::new(AtomicUsize::new(0));
    let fixture_router = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state(calls.clone())
        .merge(executor::provider(calls.clone()));
    let upstream_task =
        tokio::spawn(async move { axum::serve(upstream_socket, fixture_router).await.unwrap() });
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let execution = executor::install(&pool, &upstream_uri, &encryption).await?;
    let (agent, profile, judge) = agent_fixture(&pool, owner, requester, upstream_uri, execution).await?;
    sqlx::query("INSERT INTO services (code,label,description,connection_schema,can_disable)
                VALUES ('chat','Chat','Synthetic native Chat','{}',false) ON CONFLICT (code) DO NOTHING")
        .execute(&pool).await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections (service_id,agent_id,active)
         SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;

    let app = routes().merge(embedded_anthropic::routes()).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:8000").await?;
    let uri = format!("http://{}/api/goals", socket.local_addr()?);
    let server = tokio::spawn(async move {
        axum::serve(socket, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .await.unwrap()
    });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build()?;
    let body = |label| {
        json!({"title":label,"description":"<p>Verify terminal persistence.</p>","agent_id":agent,
        "cycle_delay_seconds":600,"referrer":{"type":"MESSENGER","connection_id":connection,
           "user_id":format!("user:{requester}"),"display_name":"Synthetic requester"}})
    };
    let (status, initial) = call(
        &client,
        Method::POST,
        &uri,
        Some(&editor),
        Some(body("Synthetic terminal Goal")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{initial}");
    let goal = Uuid::parse_str(initial["id"].as_str().unwrap())?;
    let (status, child) = call(
        &client,
        Method::POST,
        &uri,
        Some(&editor),
        Some(body("Synthetic direct child")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{child}");
    let child = Uuid::parse_str(child["id"].as_str().unwrap())?;
    sqlx::query("UPDATE goals SET parent_goal_id=$2,cycle_delay_seconds=NULL WHERE id=$1")
        .bind(child)
        .bind(goal)
        .execute(&pool)
        .await?;
    let detail = format!("{uri}/{goal}");
    let (status, queued) = call(
        &client,
        Method::POST,
        &format!("{detail}/run-now"),
        Some(&editor),
        Some(json!({"expected_revision":initial["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{queued}");
    let goal_shutdown = CancellationToken::new();
    let goal_worker = tokio::spawn(serve_manual_runs(
        pool.clone(),
        encryption.clone(),
        goal_shutdown.clone(),
    ));
    let (cycle, work): (Uuid, Uuid) = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(pair) =
                sqlx::query_as("SELECT id,work_id FROM goal_cycles WHERE goal_id=$1")
                    .bind(goal)
                    .fetch_optional(&pool)
                    .await
                    .unwrap()
            {
                return pair;
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await?;
    goal_shutdown.cancel();
    goal_worker.await?;

    let runtime: Option<String> =
        sqlx::query_scalar("SELECT value FROM params WHERE name='goal.runtime.settings'")
            .fetch_one(&pool)
            .await?;
    sqlx::query("UPDATE params SET value=$1 WHERE name='goal.runtime.settings'")
        .bind(r#"{"goals_paused":true}"#)
        .execute(&pool)
        .await?;
    let work_shutdown = CancellationToken::new();
    let work_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        work_shutdown.clone(),
    ));
    let inference = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption),
        work_shutdown.clone(),
    ));
    let status: String = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let status: String = sqlx::query_scalar("SELECT status::text FROM work WHERE id=$1")
                .bind(work)
                .fetch_one(&pool)
                .await
                .unwrap();
            if matches!(status.as_str(), "SUCCESS" | "ERROR") {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await?;
    if status != "SUCCESS" {
        let error: Option<String> = sqlx::query_scalar("SELECT last_error FROM work WHERE id=$1")
            .bind(work).fetch_one(&pool).await?;
        panic!("Goal Work ended in {status} with {error:?}");
    }
    work_shutdown.cancel();
    work_worker.await?;
    inference.await?;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // Switch the profile between Work completion and Goal reconciliation.
    sqlx::query("UPDATE llm_profiles SET decision_llm_id=$2 WHERE id=$1")
        .bind(profile)
        .bind(judge)
        .execute(&pool)
        .await?;

    let stale = candidates(&pool, None)
        .await?
        .into_iter()
        .find(|row| row.cycle == cycle)
        .unwrap();
    sqlx::query(
        "UPDATE work SET revision=revision+1,data=jsonb_set(data,'{retention_reasons}', $2)
        WHERE id=$1",
    )
    .bind(work)
    .bind(json!(["goal_judgement", "synthetic_other"]))
    .execute(&pool)
    .await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        reconcile(&mut tx, &stale, None).await?,
        Transition::Unchanged
    );
    tx.commit().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status::text FROM goal_cycles WHERE id=$1")
            .bind(cycle)
            .fetch_one(&pool)
            .await?,
        "RUNNING"
    );
    advance(&pool, None, &mut None).await?;
    let (state, verdict, finished, cost): (String,Option<String>,DateTime<Utc>,f64) = sqlx::query_as(
        "SELECT status::text,verdict::text,work_finished_at,work_cost FROM goal_cycles WHERE id=$1",
    ).bind(cycle).fetch_one(&pool).await?;
    assert_eq!((state.as_str(), verdict), ("JUDGING", None));
    let reasons = || async {
        sqlx::query_scalar::<_, Value>("SELECT data->'retention_reasons' FROM work WHERE id=$1")
            .bind(work)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert_eq!(
        reasons().await,
        json!(["goal_judgement", "synthetic_other"])
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);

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
    sqlx::query("UPDATE llm_profiles SET decision_llm_id=NULL WHERE id=$1")
        .bind(profile)
        .execute(&pool)
        .await?;
    let (mut first, mut second) = (None, None);
    let (a, b) = tokio::join!(
        advance(&pool, None, &mut first),
        advance(&pool, None, &mut second)
    );
    a?;
    b?;
    advance(&pool, None, &mut None).await?;
    let snapshot: (String,String,String,DateTime<Utc>,f64,i32) = sqlx::query_as(
        "SELECT status::text,verdict::text,continuation_context,work_finished_at,work_cost,judge_attempt_count
         FROM goal_cycles WHERE id=$1",
    ).bind(cycle).fetch_one(&pool).await?;
    assert_eq!(
        snapshot,
        (
            "DECIDED".to_owned(),
            "CONTINUE".to_owned(),
            OBSERVED.to_owned(),
            finished,
            cost,
            0
        )
    );
    assert_eq!(reasons().await, json!(["synthetic_other"]));
    let (_, outcome) = call(&client, Method::GET, &detail, Some(&editor), None).await;
    assert_eq!(outcome["status"], "PAUSED");
    assert_eq!(outcome["pause_reason"], "MANUAL");
    assert!(outcome["current_work_id"].is_null());
    assert_eq!(outcome["last_verdict"], "CONTINUE");
    // The global pause hides eligibility without discarding the deadline.
    assert_eq!(outcome.get("next_cycle_at"), Some(&Value::Null));
    sqlx::query("UPDATE params SET value=$1 WHERE name='goal.runtime.settings'")
        .bind(runtime)
        .execute(&pool)
        .await?;
    let (_, outcome) = call(&client, Method::GET, &detail, Some(&editor), None).await;
    assert_eq!(outcome["pause_reason"], "MANUAL");
    assert_eq!(
        outcome["next_cycle_at"]
            .as_str()
            .unwrap()
            .parse::<DateTime<Utc>>()?,
        finished + chrono::TimeDelta::minutes(10)
    );
    let triggers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM goal_cycle_triggers WHERE goal_id=$1 AND source_cycle_id=$2 AND consumed_at IS NULL",
    ).bind(child).bind(cycle).fetch_one(&pool).await?;
    assert_eq!(triggers, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    server.abort();
    upstream_task.abort();
    Ok(())
}

mod review;
// Preserve the aggregate test name for the cross-module Messenger scenario.
#[path = "../../../messenger/tests/referrer.rs"]
mod referrer;
async fn agent_fixture(
    pool: &PgPool,
    owner: i32,
    requester: i32,
    upstream_uri: String,
    execution: impl Into<Option<i32>>,
) -> Result<(i32, i32, i32), sqlx::Error> {
    let fixture = Uuid::new_v4().simple();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,max_concurrent_calls,user_id) VALUES($1,$2,2,$3) RETURNING id",
    ).bind(format!("Synthetic terminal Work {fixture}")).bind(upstream_uri).bind(requester).fetch_one(pool).await?;
    let unavailable: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,is_active,user_id)
         VALUES($1,'http://127.0.0.1:9/v1',false,$2) RETURNING id",
    )
    .bind(format!("Synthetic unavailable judge {fixture}"))
    .bind(requester)
    .fetch_one(pool)
    .await?;
    let work_model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label)
         VALUES($1,$2,'synthetic-work','Synthetic terminal Work') RETURNING id",
    )
    .bind(provider)
    .bind(format!("terminal-work-{fixture}"))
    .fetch_one(pool)
    .await?;
    let judge: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
         VALUES($1,$2,'synthetic-judge','Synthetic judge','decision','[\"decision\"]') RETURNING id",
    ).bind(unavailable).bind(format!("terminal-judge-{fixture}")).fetch_one(pool).await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id)
         VALUES($1,'Synthetic Goal terminal',now(),now(),$2,$3) RETURNING id",
    ).bind(format!("terminal-profile-{fixture}")).bind(work_model).bind(execution.into().unwrap_or(work_model)).fetch_one(pool).await?;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id")
            .fetch_one(pool)
            .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
         VALUES($1,$2,$3,'Synthetic','Terminal runner','internal',$4) RETURNING id",
    )
    .bind(format!("goal-end-{fixture}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(pool)
    .await?;

    Ok((agent, profile, judge))
}
