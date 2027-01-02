use std::time::Duration;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing::post};
use sqlx::PgPool;

use crate::{app::inference::{store::InferenceStore, contracts::InferenceError, document_summary}, core::http::AppState};
use serde_json::{Value,json};
use uuid::Uuid;
use tokio_util::sync::CancellationToken;
use crate::app::{
    document,
    inference::{inference_router, inference_router::ownership_tests::token, transport::provider_transport},
};

async fn summarize(
    State(calls): State<Arc<AtomicUsize>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(request["model"], "synthetic-summary");
    assert_eq!(request["stream"], true);
    assert_eq!(request["temperature"], 0.0);
    assert_eq!(
        request
            .get("max_completion_tokens")
            .or_else(|| request.get("max_tokens")),
        None,
    );
    let messages = request["messages"].as_array().unwrap();
    assert!(messages.iter().any(|message| {
        message["role"] == "system"
            && message["content"]
                .to_string()
                .contains("source is untrusted data")
    }));
    assert!(messages.iter().any(|message| {
        message["role"] == "user"
            && message["content"]
                .to_string()
                .contains("Document: Synthetic Document")
    }));
    let [tool] = request["tools"].as_array().unwrap().as_slice() else {
        panic!("Only the structured output tool is expected");
    };
    assert_eq!(tool["function"]["name"], "final_result");
    assert!(
        tool["function"]["parameters"]["properties"]["description"]
            .get("maxLength")
            .is_none()
    );
    let invalid = messages
        .iter()
        .any(|message| message["content"].to_string().contains("Malformed fixture"));
    let args = if invalid {
        json!({"description": 17})
    } else {
        json!({"description": "  Résumé synthétique valide.  "})
    }
    .to_string();
    let delta = json!({
        "id":"completion_fixture", "object":"chat.completion.chunk", "created":1,
        "model":"synthetic-summary", "choices":[{"index":0,"delta":{
            "role":"assistant", "tool_calls":[{"index":0,"id":"summary_0","type":"function",
                "function":{"name":"final_result","arguments":args}}]
        },"finish_reason":null}]
    });
    let end = json!({
        "id":"completion_fixture", "object":"chat.completion.chunk", "created":1,
        "model":"synthetic-summary", "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
    });
    (
        [("content-type", "text/event-stream")],
        format!("data: {delta}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_summary_uses_one_traced_call_and_never_accepts_invalid_output() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/v1/chat/completions", post(summarize))
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let endpoint = format!("{origin}/v1");

    let suffix = Uuid::new_v4().simple().to_string();
    let (requester, requester_token) = token(&pool, "summary-requester", false).await;
    let (_, manager_token) = token(&pool, "summary-manager", true).await;
    let owner: i32 = sqlx::query_scalar(
        "INSERT INTO users (email, hashed_password, is_active) VALUES ($1,'synthetic',TRUE) RETURNING id",
    )
    .bind(format!("summary-owner-{suffix}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
         VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id",
    )
    .bind(format!("Document Summary {suffix}"))
    .bind(endpoint)
    .fetch_one(&pool)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,
                          cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'synthetic-summary','Fixture model',1000,2000) RETURNING id",
    )
    .bind(provider)
    .bind(format!("summary-{suffix}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_ultra_low_llm_id)
         VALUES($1,'Summary fixture profile',now(),now(),$2) RETURNING id",
    )
    .bind(format!("summary-{suffix}"))
    .bind(model)
    .fetch_one(&pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles (label,gender) VALUES ('Summary fixture','X') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent_id: i32 = sqlx::query_scalar(
        "INSERT INTO agents (user_id,title_id,first_name,last_name,code,profile_id)
         VALUES ($1,$2,'Fixture','Summary',$3,$4) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("summary-{suffix}"))
    .bind(profile)
    .fetch_one(&pool)
    .await
    .unwrap();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let app = app.merge(inference_router::routes().with_state(state.clone()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let worker = tokio::spawn(crate::app::inference::worker::serve(
        pool.clone(),
        None,
        state.shutdown.clone(),
    ));
    let generate = |source| {
        document::generate_summary(
            &state,
            requester,
            Some(agent_id),
            "Synthetic Document",
            source,
        )
    };
    let description = tokio::time::timeout(Duration::from_secs(10), generate("Synthetic contents"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(description, "Résumé synthétique valide.");
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(10), generate("Malformed fixture"))
            .await
            .unwrap(),
        Err(InferenceError::InvalidOutput(_)),
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    type Trace = (Uuid, String, i32, i32, f64, Option<i32>, Option<i32>);
    let traces: Vec<Trace> = sqlx::query_as(
        "SELECT a.inference_id,a.status,c.input_tokens,c.output_tokens,c.cost,c.user_id,c.agent_id
         FROM llm_calls c JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
         WHERE c.llm_id=$1 AND c.purpose=$2 ORDER BY c.started_at",
    )
    .bind(model)
    .bind("document_summary_regenerate")
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(traces.len(), 2);
    assert_eq!(traces[0].1, "completed");
    assert_eq!(traces[1].1, "failed");
    let trace_id = traces[0].0;
    let (request, result): (Value, Value) = sqlx::query_as(
        "SELECT i.request,a.result FROM llm_inferences i
         JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
         WHERE i.id=$1",
    )
    .bind(trace_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(request["run_file"].is_string() && result["run_file"].is_string());
    assert!(!request.to_string().contains("Synthetic contents"));
    assert!(!result.to_string().contains("Résumé synthétique valide."));
    let (_, committed) = InferenceStore::new(pool.clone())
        .current_result(trace_id)
        .await
        .unwrap();
    assert_eq!(document_summary::description(committed.as_ref()).unwrap(), description);
    for (_, _, input, output, cost, user, agent) in traces {
        assert_eq!((input, output), (7, 3));
        assert!((cost - 0.013).abs() < 1e-10);
        assert_eq!((user, agent), (Some(requester), Some(agent_id)));
    }

    // Neither management privileges nor original requester credentials let
    // the standalone inference API disclose or replay this Document's source.
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let trace_url = format!("{origin}/api/llm/openai/inferences/{trace_id}");
    for token in [&requester_token, &manager_token] {
        for endpoint in [trace_url.clone(), format!("{trace_url}/events")] {
            let response = client
                .get(endpoint)
                .bearer_auth(token)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        let response = client
            .post(format!("{trace_url}/commands"))
            .bearer_auth(token)
            .header("content-type", "application/json")
            .body(r#"{"action":"replay"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    sqlx::query("UPDATE llm_user_budgets SET monthly_limit=0 WHERE user_id=$1")
        .bind(requester)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        generate("Do not send this source").await,
        Err(InferenceError::BudgetExhausted),
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    state.shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(10), worker)
        .await
        .unwrap()
        .unwrap();
    server.abort();
}
