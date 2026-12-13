//! Only the model is replaced. A synthetic file_read must reach the second
//! turn as a case-owned receipt, without ever opening the resource.
use crate::{
    app::lab::{
        routes::tests::{reader, serve},
        worker::process_next,
    },
    core::{http::AppState, params::crypto::Encryption},
};
use axum::{Json, Router, extract::State, http::header::CONTENT_TYPE, routing::post};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

async fn provider(
    State(calls): State<Arc<AtomicUsize>>,
    Json(body): Json<Value>,
) -> impl axum::response::IntoResponse {
    let model = &body["model"];
    let messages = body["messages"].as_array().unwrap();
    assert!(!body.to_string().contains("hidden_reference"));
    assert_eq!(body["tools"][0]["function"]["name"], "file_read");
    let (delta, reason) = match calls.fetch_add(1, Ordering::SeqCst) {
        0 => {
            assert!(!body.to_string().contains("fixture_ack"));
            (
                json!({"role":"assistant","tool_calls":[{"index":0,"type":"function","id":"read_synthetic",
              "function":{"name":"file_read","arguments":json!({"uri":"document://synthetic"}).to_string()}}]}),
                "tool_calls",
            )
        }
        1 => {
            let answer = messages.last().unwrap();
            assert_eq!(answer["role"], "tool");
            assert!(answer["content"].to_string().contains("fixture_ack"));
            (
                json!({"role":"assistant","content":"Synthetic response"}),
                "stop",
            )
        }
        _ => panic!("Excess physical calls"),
    };
    let id = Uuid::new_v4();
    let first = json!({"id":id,"object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let last = json!({"id":id,"object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n"),
    )
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_executor_replays_only_simulated_tool_receipts()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let mock = Router::new()
        .route("/v1/chat/completions", post(provider))
        .with_state(calls.clone());
    let task = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let (token, _) = reader(&pool, "CONVERSATION_EXECUTOR_EVALUATION_EDIT").await;
    let dataset = Uuid::new_v4();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,max_concurrent_calls,is_active)
         VALUES($1,$2,2,true) RETURNING id",
    )
    .bind(format!("Synthetic recorder {dataset}"))
    .bind(endpoint)
    .fetch_one(&pool)
    .await?;
    let model = async |name: &str| {
        sqlx::query_scalar::<_,i32>(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token,pricing_updated_at)
         VALUES($1,$2,$3,$3,1000,2000,now()) RETURNING id")
        .bind(provider).bind(format!("{name}-{dataset}")).bind(name).fetch_one(&pool).await
    };
    let candidate = model("synthetic-executor").await?;
    let judge = model("synthetic-judge").await?;
    let parameters = json!({"available_tools":["file_read"],"tool_calls_limit":1,
        "tool_responses":{"file_read":[{"uri":"document://synthetic","content":"fixture_ack"}]}});
    sqlx::query(
        "WITH d AS (
        INSERT INTO lab_evaluation_datasets(id,mechanism,name,parameters)
        VALUES($1,'conversation_executor',$2,$3) RETURNING id)
        INSERT INTO lab_evaluation_cases(id,dataset_id,name,input_data,expected_output,readiness)
        SELECT gen_random_uuid(),id,'Synthetic read',$4,$5,'ready' FROM d",
    )
    .bind(dataset)
    .bind(format!("Synthetic read {dataset}"))
    .bind(parameters)
    .bind(json!({"variable_value":"Read the synthetic resource."}))
    .bind(json!({"action":"reply","response":"hidden_reference","tool_calls":[],"tool_results":[]}))
    .execute(&pool)
    .await?;
    let (base, shutdown, server) = serve(&pool).await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let response = client
        .post(format!(
            "{base}/conversation_executor/datasets/{dataset}/runs"
        ))
        .bearer_auth(token)
        .json(&json!({"llm_id":candidate,"judge_llm_id":judge}))
        .send()
        .await?;
    let status = response.status();
    let body: Value = response.json().await?;
    assert_eq!(status, axum::http::StatusCode::ACCEPTED, "{body}");
    let id = Uuid::parse_str(body["id"].as_str().unwrap())?;
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        shutdown: shutdown.clone(),
        encryption: Some(Arc::new(Encryption::from_master_key(
            Some("synthetic executor encryption fixture"),
            false,
        )?)),
    };
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(30), process_next(&state, Some(id))).await??,
        1
    );
    let (output, error, cost, details): (Option<Value>, Option<String>, f64, Value) = sqlx::query_as(
        "SELECT c.actual_output,c.error,r.candidate_cost,c.score_details FROM lab_evaluation_run_cases c
         JOIN lab_evaluation_runs r ON r.id=c.run_id WHERE c.run_id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert!(error.is_none(), "{error:?}");
    let output = output.unwrap();
    assert_eq!(output["response"], "Synthetic response");
    assert_eq!(output["action"], "use_tool");
    assert_eq!(
        output["tool_calls"],
        json!([{"name":"file_read","arguments":{"uri":"document://synthetic"}}])
    );
    assert_eq!(
        output["tool_results"][0]["result"]["content"],
        "fixture_ack"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!((cost - 0.026).abs() < 1e-8, "{cost}");
    let performance = &details["performance"];
    let first = performance["first_output_seconds"].as_f64().unwrap();
    let text = performance["first_text_seconds"].as_f64().unwrap();
    assert!(first >= 0.0 && text >= first);
    shutdown.cancel();
    server.await?;
    task.abort();
    Ok(())
}
