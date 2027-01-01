use std::time::Duration;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::inference::{inference_router::ownership_tests::token, transport::provider_transport, worker};

#[derive(Default)]
struct ProviderProbe {
    primary: AtomicUsize,
    text: AtomicUsize,
    anonymous: bool,
}

async fn decide_upstream(
    State(probe): State<Arc<ProviderProbe>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    probe.primary.fetch_add(1, Ordering::SeqCst);
    if probe.anonymous {
        assert!(!headers.contains_key("authorization"));
    } else {
        assert_eq!(headers["authorization"], "Bearer synthetic-primary-key");
    }
    assert_eq!(body["model"], "fixture-decision");
    assert_eq!(body["questions"]["route"]["type"], "choice");
    assert_eq!(
        body["questions"]["route"]["criteria"],
        json!({"go":"Proceed", "wait":"Hold"})
    );
    match body["state"].as_str().unwrap() {
        "Synthetic system\n\nChoose natively" => Json(json!({
            "model":"fixture-specialized-effective", "id":"decision-receipt",
            "answers":{"route":{"choice":"go","probabilities":{"go":0.8,"wait":0.2},"confidence":0.8}},
            "usage":{"input_tokens":8,"output_tokens":2,"cost":0.02},
        })).into_response(),
        "Synthetic system\n\nNeed fallback" | "Synthetic system\n\nFallback disabled" => {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        "Synthetic system\n\nInvalid decision" => Json(json!({
            "model":"fixture-rejected-effective", "id":"rejected-decision-receipt",
            "answers":{"route":{"choice":"UNKNOWN_SYNTHETIC_OPTION"}},
            "usage":{"input_tokens":11,"output_tokens":4,"cost":0.027},
        })).into_response(),
        "Synthetic system\n\nAccess denied" => StatusCode::PAYMENT_REQUIRED.into_response(),
        state => panic!("Unexpected synthetic state {state}"),
    }
}

async fn complete_text(
    State(probe): State<Arc<ProviderProbe>>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    probe.text.fetch_add(1, Ordering::SeqCst);
    assert_eq!(body["model"], "fixture-text");
    assert_eq!(body["temperature"], 0.0);
    assert_eq!(body["tools"][0]["function"]["name"], "final_result");
    let prompt = body["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(prompt.contains("Decision questions (JSON):"));
    let chunk = json!({
        "id":"synthetic_txt", "object":"chat.completion.chunk", "created":1,"model":"fixture-text",
        "choices":[{"index":0,"finish_reason":null,"delta":{"role":"assistant","tool_calls":[
            {"index":0,"id":"call_synthetic_decision","type":"function",
             "function":{"name":"final_result","arguments":"{\"selections\":{\"route\":\"wait\"}}"}}
        ]}}]
    });
    let finish = json!({
        "id":"synthetic_txt", "object":"chat.completion.chunk", "created":1, "model":"fixture-text",
        "choices":[{"index":0,"finish_reason":"tool_calls","delta":{}}],
        "usage":{"prompt_tokens":12,"completion_tokens":3,"total_tokens":15},
    });
    (
        [("content-type", "text/event-stream")],
        format!("data: {chunk}\n\ndata: {finish}\n\ndata: [DONE]\n\n"),
    )
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_named_decision_http_uses_frozen_specialized_and_text_legs() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool,
        "openrouter",
        exercise_named_decision_http(pool.clone(), "openai_compatible", "openrouter"),
    )
    .await;
    exercise_named_decision_http(pool.clone(), "decision", "systemone").await;
    exercise_named_decision_http(pool, "ollama", "ollama").await;
}

async fn exercise_named_decision_http(pool: PgPool, kind: &str, expected_code: &str) {
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (requester, bearer) = token(&pool, "decision", false).await;
    let openrouter = kind == "openai_compatible";
    let probe = Arc::new(ProviderProbe {
        anonymous: kind == "ollama",
        ..Default::default()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_url = format!("http://{}", listener.local_addr().unwrap());
    let upstream = Router::new()
        .route(
            if openrouter {
                "/api/alpha/decisions"
            } else {
                "/api/v1/systemone"
            },
            post(decide_upstream),
        )
        .route("/text/v1/chat/completions", post(complete_text))
        .with_state(probe.clone());
    let provider_server =
        tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let code = format!("decision-test-{}", Uuid::new_v4().simple());
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key)
         VALUES($1,$2,$3,$4,$5) RETURNING id",
    )
    .bind(&code)
    .bind(openrouter.then_some("openrouter"))
    .bind(kind)
    .bind(if kind == "ollama" {
        format!("{provider_url}/api")
    } else {
        format!("{provider_url}/api/v1")
    })
    .bind((!probe.anonymous).then_some("synthetic-primary-key"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let text_provider: i32 =
        sqlx::query_scalar("INSERT INTO llm_providers(name,base_url) VALUES($1,$2) RETURNING id")
            .bind(format!("Text {code}"))
            .bind(format!("{provider_url}/text/v1"))
            .fetch_one(&pool)
            .await
            .unwrap();
    let primary: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
         VALUES($1,$2,'fixture-decision','Decision fixture','decision','[\"decision\"]') RETURNING id",
    ).bind(provider).bind(format!("{code}-decision")).fetch_one(&pool).await.unwrap();
    let secondary: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'fixture-text','Text fixture',1000,2000) RETURNING id",
    ).bind(text_provider).bind(format!("{code}-text")).fetch_one(&pool).await.unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,decision_llm_id,text_standard_llm_id)
         VALUES($1,'Decision fixture',now(),now(),$2,$3) RETURNING id",
    ).bind(&code).bind(primary).bind(secondary).fetch_one(&pool).await.unwrap();

    use crate::app::inference::process::resolve_selector;
    let gate = crate::app::process::capabilities::Selector::Gate {
        profile: Some(profile),
        alternate: None,
    };
    let mut db = pool.acquire().await.unwrap();
    let (model, tier) = resolve_selector(&gate, &mut db).await.unwrap().unwrap();
    assert_eq!(model, primary);
    let decision = crate::app::inference::process::Decision {
        run: Uuid::new_v4(),
        node: Uuid::new_v4(),
        attempt: Uuid::new_v4(),
        agent: 1,
        requester,
        model,
        tier,
        backup: None,
        task: false,
    };
    assert!(decision.can_admit(&mut db).await.unwrap());
    if kind == "decision" {
        // A models endpoint or a configured decision label alone cannot
        // authorize System One calls to a generic Chat connection.
        use sqlx::Connection;
        let mut tx = db.begin().await.unwrap();
        sqlx::query("UPDATE llm_providers SET provider_type='openai_compatible' WHERE id=$1")
            .bind(provider)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(resolve_selector(&gate, &mut tx).await.unwrap().is_none());
        assert!(!decision.can_admit(&mut tx).await.unwrap());
        tx.rollback().await.unwrap();
    }
    drop(db);

    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: shutdown.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/profile/decisions",
        listener.local_addr().unwrap()
    );
    let api = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let decision_worker = {
        let pool = pool.clone();
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            let store = InferenceStore::new(pool.clone());
            while !shutdown.is_cancelled() {
                let id = sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM llm_inferences WHERE status='queued'
                     AND requester_user_id=$1 AND request->>'purpose'='profile.decision' ORDER BY created_at LIMIT 1",
                ).bind(requester).fetch_optional(&pool).await.unwrap();
                if let Some(id) = id {
                    worker::execute(id, &store, &pool, None, &shutdown)
                        .await
                        .unwrap();
                } else {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
        })
    };
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    for (prompt, expected_status, expected_source) in [
        ("Choose natively", StatusCode::OK, Some("specialized")),
        ("Need fallback", StatusCode::OK, Some("text")),
        ("Invalid decision", StatusCode::OK, Some("text")),
        ("Access denied", StatusCode::BAD_GATEWAY, None),
        ("Fallback disabled", StatusCode::BAD_GATEWAY, None),
    ] {
        if prompt == "Fallback disabled" {
            sqlx::query("UPDATE llm_profiles SET decision_fallback_policy='disabled' WHERE id=$1")
                .bind(profile)
                .execute(&pool)
                .await
                .unwrap();
        }
        let response = client.post(&url).bearer_auth(&bearer).header("content-type", "application/json")
            .body(json!({"model":format!("{code}/decision/default"),"prompt":prompt,"system_prompt":"Synthetic system",
                "questions":{"route":{"instructions":"Select a route", "criteria":{"go":"Proceed","wait":"Hold"}}}
            }).to_string()).send().await.unwrap();
        let status = response.status();
        let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(status, expected_status, "{body}");
        if let Some(source) = expected_source {
            assert_eq!(body["source"], source);
            assert_eq!(
                body["answers"]["route"]["choice"],
                if source == "text" { "wait" } else { "go" }
            );
            if source == "text" {
                assert!(body["answers"]["route"]["confidence"].is_null());
            }
        } else {
            let detail = match prompt {
                "Access denied" => "Decision provider budget is exhausted.",
                _ => "Decision provider returned HTTP 503.",
            };
            assert_eq!(body["detail"], detail);
        }
    }
    shutdown.cancel();
    decision_worker.await.unwrap();
    api.abort();
    provider_server.abort();
    #[derive(sqlx::FromRow)]
    struct StoredCall {
        provider_code: Option<String>,
        stream: bool,
        effective_model: String,
        upstream_request_id: Option<String>,
        cost: f64,
        input_tokens: i32,
        output_tokens: i32,
        cost_estimated: bool,
        status: String,
        response_text: String,
    }

    let rows = sqlx::query_as::<_, StoredCall>(
        "SELECT provider_code,stream,effective_model,upstream_request_id,cost,input_tokens,output_tokens,
         cost_estimated,status,response_text FROM llm_calls
         WHERE purpose='profile.decision' AND requester_user_id=$1 ORDER BY started_at,id",
    )
    .bind(requester)
    .fetch_all(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE llm_providers SET catalog_code=NULL,is_active=false WHERE id=$1")
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();
    assert!(profile > 0);
    assert_eq!(probe.primary.load(Ordering::SeqCst), 5);
    assert_eq!(probe.text.load(Ordering::SeqCst), 2);
    assert_eq!(rows.len(), 7);
    assert!(
        rows.iter()
            .filter(|row| !row.stream)
            .all(|row| row.provider_code.as_deref() == Some(expected_code))
    );
    let completed = &rows[0];
    assert!(!completed.stream);
    assert_eq!(completed.effective_model, "fixture-specialized-effective");
    assert_eq!(
        completed.upstream_request_id.as_deref(),
        Some("decision-receipt")
    );
    assert!((completed.cost - 0.02).abs() < 1e-8);

    let rejected = rows
        .iter()
        .find(|row| row.upstream_request_id.as_deref() == Some("rejected-decision-receipt"))
        .expect("Rejected choice must preserve the specialized receipt.");
    assert_eq!(rejected.status, "failed");
    assert_eq!(rejected.effective_model, "fixture-rejected-effective");
    assert_eq!((rejected.input_tokens, rejected.output_tokens), (11, 4));
    assert!(!rejected.cost_estimated);
    assert!((rejected.cost - 0.027).abs() < 1e-8);
    assert!(rejected.response_text.is_empty());

    let (run, attempt, reference): (Uuid, Uuid, Value) = sqlx::query_as(
        "SELECT a.inference_id,a.id,a.result FROM llm_inference_attempts a
         JOIN llm_calls c ON c.inference_attempt_id=a.id
         WHERE c.requester_user_id=$1 AND c.upstream_request_id='rejected-decision-receipt'",
    )
    .bind(requester)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(reference["run_file"].is_string());
    assert!(reference.get("structured_output").is_none());
    let aggregate = crate::app::inference::store::hydrate_result(run, attempt, reference)
        .await
        .unwrap();
    assert_eq!(aggregate["usage"]["input_tokens"], 23);
    assert_eq!(aggregate["usage"]["output_tokens"], 7);
    assert_eq!(aggregate["usage"]["requests"], 2);
    assert!((aggregate["cost"].as_f64().unwrap() - 0.045).abs() < 1e-8);
    assert!(!aggregate.to_string().contains("UNKNOWN_SYNTHETIC_OPTION"));

    assert_eq!(rows.last().unwrap().status, "failed");
    assert_eq!(rows.iter().filter(|row| row.stream).count(), 2);
    assert!(
        rows.iter()
            .filter(|row| row.stream)
            .all(|row| (row.cost - 0.018).abs() < 1e-8)
    );
}
