pub(crate) mod recall;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;

use super::*;
mod arbitration;
use crate::app::{
    inference::{
        contracts::{ModelParameters, Output},
        structured_output::{StructuredMode, StructuredOutputSpec},
    },
    llm::profile_selection::FallbackModel, inference::store::{EventData, InferenceAuthority, InferenceState},
};

#[derive(Default)]
struct ProviderCalls {
    responses: AtomicUsize,
    chat: AtomicUsize,
}

async fn reject_responses(
    State(calls): State<Arc<ProviderCalls>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers["authorization"], "Bearer synthetic-key");
    assert_eq!(request["model"], "sonar-fixture");
    assert_eq!(request["stream"], true);
    calls.responses.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"error":{"message":"synthetic upstream refusal"}})),
    )
}

async fn complete_chat(
    State(calls): State<Arc<ProviderCalls>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers["authorization"], "Bearer synthetic-key");
    assert_eq!(request["model"], "sonar-fixture");
    assert_eq!(
        request["messages"][0]["content"],
        "Give the fixture answer."
    );
    assert_eq!(request["stream"], true);
    assert_eq!(calls.responses.load(Ordering::SeqCst), 1);
    calls.chat.fetch_add(1, Ordering::SeqCst);
    answer("sonar-fixture")
}

fn answer(model: &str) -> impl IntoResponse + use<> {
    stream_answer(model, "Synthetic answer")
}

pub(crate) fn stream_answer(model: &str, content: &str) -> impl IntoResponse + use<> {
    let text = json!({
        "id":"completion_fixture", "object":"chat.completion.chunk", "created":1,
        "model":model, "choices":[{"index":0,"delta":{
            "role":"assistant", "content":content
        },"finish_reason":null}]
    });
    let end = json!({
        "id":"completion_fixture", "object":"chat.completion.chunk", "created":1,
        "model":model, "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
    });
    (
        [("content-type", "text/event-stream")],
        format!("data: {text}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_context_warning_precedes_dispatch_and_preserves_input_usage_and_result() {
    use crate::app::inference::call_read::{Selection, list};
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(&pool).await.unwrap(), "rust_test");
    let id = Uuid::new_v4();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (owner, model): (i32, i32) = sqlx::query_as(
        "WITH owner AS (INSERT INTO users(email,hashed_password,is_active)
            VALUES($1,'synthetic',true) RETURNING id),
         provider AS (INSERT INTO llm_providers(name,provider_type,base_url,api_key,is_active)
            VALUES($2,'openai_compatible',$3,'synthetic-key',true) RETURNING id),
         model AS (INSERT INTO llms(llm_provider_id,code,llm_name,label,context_length)
            SELECT id,$2,'test-context','Synthetic context',128 FROM provider RETURNING id)
         SELECT owner.id,model.id FROM owner,model",
    ).bind(format!("context-{id}@example.invalid")).bind(format!("context-{id}"))
        .bind(endpoint).fetch_one(&pool).await.unwrap();
    let check = async move |State(pool): State<PgPool>, Json(body): Json<Value>| {
        let warning: Value = sqlx::query_scalar(
            "SELECT usage->'context_warning' FROM llm_calls WHERE agent_run_id=$1 AND status='running'"
        ).bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(warning["context_length"], 128);
        assert!(warning["estimated_input_tokens"].as_u64().unwrap() > 128);
        // Chat can encode a single text block directly or as a content array.
        for (message, expected) in [(0, "Private instruction. ".repeat(100)), (1, "Respond.".into())] {
            let content = &body["messages"][message]["content"];
            if content.is_array() {
                assert_eq!(content, &json!([{"type":"text","text":expected}]));
            } else {
                assert_eq!(content, &json!(expected));
            }
        }
        answer("test-context")
    };
    let app = Router::new().route("/v1/chat/completions", post(check)).with_state(pool.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let store = InferenceStore::new(pool.clone());
    let request = InferenceRequest {
        run_id: id,
        llm_id: model,
        origin: InferenceOrigin::Standalone,
        prompt: "Respond.".into(),
        system_prompt: "Private instruction. ".repeat(100),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "inference.fixture".into(),
        deadline_seconds: None,
    };
    let authority = InferenceAuthority { requester_user_id: Some(owner), ..Default::default() };
    store.create(id, &json!(request), &authority, false).await.unwrap();
    execute(id, &store, &pool, None, &CancellationToken::new()).await.unwrap();
    server.abort();
    let snapshot = store.read(id).await.unwrap();
    assert_eq!(snapshot.status, InferenceState::Completed);
    let attempt = &snapshot.attempts[0];
    assert_eq!(attempt.call_ids.len(), 1);
    let result = attempt.result.as_ref().unwrap();
    assert_eq!(result["result"], "Synthetic answer");
    assert_eq!(result["usage"]["input_tokens"], 7);
    let mut db = pool.acquire().await.unwrap();
    let selection = || Selection { id: Some(attempt.call_ids[0]), ..Default::default() };
    let calls = list(&mut db, None, selection()).await.unwrap();
    let receipt = json!(&calls[0]);
    assert_eq!(receipt["usage"]["context_warning"]["context_length"], 128);
    assert!(!receipt["usage"]["context_warning"].to_string().contains("Private"));
    assert_eq!(receipt["input_tokens"], 7);
    assert!(list(&mut db, Some(owner), selection()).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_output_validation_retry_counts_calls_and_keeps_rejected_text_private() {
    const WRONG_VALUE: &str = "fixture-invalid-output";
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let appraisal = async move |State(requests): State<Arc<Mutex<Vec<Value>>>>,
                                Json(request): Json<Value>| {
        let messages = request["messages"].as_array().unwrap();
        let corrected = messages.iter().any(|message| {
            message["role"] == "assistant" && message["content"].to_string().contains(WRONG_VALUE)
        });
        let exhausting = messages.iter().any(|message| {
            message["role"] == "user" && message["content"].to_string().contains("keep failing")
        });
        requests.lock().unwrap().push(request);
        let answer = if corrected && !exhausting {
            r#"{"decision":true}"#.to_owned()
        } else {
            json!({"decision": WRONG_VALUE}).to_string()
        };
        stream_answer("synthetic-structured", &answer)
    };
    let app = Router::new()
        .route("/v1/chat/completions", post(appraisal))
        .with_state(requests.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let fixture = Uuid::new_v4().simple().to_string();
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("output-retry-{fixture}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
         VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id",
    )
    .bind(format!("Structured output fixture {fixture}"))
    .bind(endpoint)
    .fetch_one(&pool)
    .await
    .unwrap();
    let model_id: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,
                          cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'synthetic-structured','Fixture model',1000,2000) RETURNING id",
    )
    .bind(provider_id)
    .bind(format!("structured-{fixture}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let authority = InferenceAuthority {
        requester_user_id: Some(requester),
        authenticated_direct: true,
        ..Default::default()
    };
    let store = InferenceStore::new(pool.clone());
    for (prompt, policy, expected_count, expected_error) in [
        ("Correct the fixture.", json!({"request_limit":3}), 2, None),
        (
            "Do not retry.",
            json!({"request_limit":3,"output_retries":0}),
            1,
            Some("Exceeded maximum output retries (0)"),
        ),
        (
            "One request permitted.",
            json!({"request_limit":1,"output_retries":2}),
            1,
            Some("The next request would exceed the request_limit of 1"),
        ),
        (
            "Please keep failing.",
            json!({"request_limit":4,"output_retries":2}),
            3,
            Some("Exceeded maximum output retries (2)"),
        ),
    ] {
        let id = Uuid::new_v4();
        let spec = StructuredOutputSpec::specification(
            "galaris.process.binary-answer/v1",
            StructuredMode::Prompted,
            Default::default(),
        )
        .unwrap();
        let mut request = serde_json::to_value(InferenceRequest {
            run_id: id,
            llm_id: model_id,
            origin: InferenceOrigin::Standalone,
            prompt: prompt.into(),
            system_prompt: String::new(),
            history: Vec::new(),
            parameters: ModelParameters::default(),
            output: Output::Registered { spec: spec.clone() },
            purpose: "inference.fixture".into(),
            deadline_seconds: Some(5.0),
        })
        .unwrap();
        request["api_request"] = policy;
        request["api_request"]["output"] = serde_json::to_value(spec).unwrap();
        let previous_count = requests.lock().unwrap().len();
        store.create(id, &request, &authority, false).await.unwrap();
        execute(id, &store, &pool, None, &CancellationToken::new())
            .await
            .unwrap();
        let snapshot = store.read(id).await.unwrap();
        assert_eq!(
            requests.lock().unwrap().len() - previous_count,
            expected_count
        );
        let [attempt] = snapshot.attempts.as_slice() else {
            panic!("expected one attempt")
        };
        assert_eq!(attempt.call_ids.len(), expected_count);
        let result = attempt.result.as_ref().unwrap();
        assert_eq!(result["success"], expected_error.is_none(), "{result}");
        assert_eq!(result["prompt"], prompt);
        assert_eq!(result["usage"]["requests"], expected_count);
        assert!((snapshot.cost - 0.013 * expected_count as f64).abs() < 1e-8);
        if let Some(expected_error) = expected_error {
            assert!(
                result["metadata"]["error"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with(expected_error),
                "{result}"
            );
        } else {
            assert_eq!(result["structured_output"], json!({"decision":true}));
        }
        let events = store
            .read_events(id, attempt.id, 0, 100)
            .await
            .unwrap()
            .events;
        assert!(matches!(
            events.last().unwrap().data,
            EventData::Result { .. }
        ));
        assert!(
            events[..events.len() - 1]
                .iter()
                .all(|event| { matches!(event.data, EventData::Message { .. }) })
        );
        let journal: Vec<Value> =
            sqlx::query_scalar("SELECT payload FROM llm_call_events WHERE call_id=ANY($1)")
                .bind(&attempt.call_ids)
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(
            journal
                .iter()
                .all(|event| !event.to_string().contains(WRONG_VALUE))
        );
    }
    server.abort();
}

#[derive(Default)]
struct ProfileCalls {
    primary: AtomicUsize,
    secondary: AtomicUsize,
}

const PROFILE_PROMPT: &str = "Give the fixture answer.";
const PARTIAL_PROFILE_PROMPT: &str = "Use the fallback after the visible fragment.";
const PRIMARY_FRAGMENT: &str = "Synthetic primary fragment";

async fn fail_primary(
    State(calls): State<Arc<ProfileCalls>>,
    Json(request): Json<Value>,
) -> axum::response::Response {
    assert_eq!(request["model"], "profile-primary");
    let order = calls.primary.fetch_add(1, Ordering::SeqCst);
    if request["messages"][0]["content"] == PARTIAL_PROFILE_PROMPT {
        let chunk = json!({
            "id":"completion_primary", "object":"chat.completion.chunk", "created":1,
            "model":"profile-primary", "choices":[{"index":0,"delta":{
                "role":"assistant", "content":PRIMARY_FRAGMENT
            },"finish_reason":null}]
        });
        let usage = json!({
            "id":"completion_primary", "object":"chat.completion.chunk", "created":1,
            "model":"profile-primary", "choices":[],
            "usage":{"prompt_tokens":8,"completion_tokens":2,"total_tokens":10}
        });
        let error =
            json!({"error":{"code":"overloaded_error","message":"Synthetic provider overload"}});
        return (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: {usage}\n\ndata: {error}\n\n"),
        )
            .into_response();
    }
    let status = if order == 0 {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::BAD_REQUEST
    };
    (
        status,
        Json(json!({"error":{
            "code":if order == 0 { "untrusted upstream code" } else { "invalid_function_parameters" },
            "message":"untrusted provider response"
        }})),
    )
        .into_response()
}

async fn complete_secondary(
    State(calls): State<Arc<ProfileCalls>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(request["model"], "profile-secondary");
    assert!(matches!(
        request["messages"][0]["content"].as_str(),
        Some(PROFILE_PROMPT | PARTIAL_PROFILE_PROMPT)
    ));
    calls.secondary.fetch_add(1, Ordering::SeqCst);
    answer("profile-secondary")
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_profile_fallback_switches_on_a_provider_failure_and_keeps_one_result() {
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let calls = Arc::new(ProfileCalls::default());
    let app = Router::new()
        .route("/primary/v1/chat/completions", post(fail_primary))
        .route("/secondary/v1/chat/completions", post(complete_secondary))
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let fixture = Uuid::new_v4().simple().to_string();
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("profile-fallback-{fixture}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(code,user_id,title_id,first_name,last_name)
         VALUES($1,$2,$3,'Synthetic','Fallback') RETURNING id",
    )
    .bind(format!("profile-fallback-{fixture}"))
    .bind(requester)
    .bind(title)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut models = Vec::new();
    for role in ["primary", "secondary"] {
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO llm_providers(name,base_url,max_concurrent_calls)
             VALUES($1,$2,1) RETURNING id",
        )
        .bind(format!("Synthetic {role} {fixture}"))
        .bind(format!("http://{addr}/{role}/v1"))
        .fetch_one(&pool)
        .await
        .unwrap();
        let model: i32 = sqlx::query_scalar(
            "INSERT INTO llms(llm_provider_id,code,llm_name,label,
                             cost_per_input_token,cost_per_output_token)
             VALUES($1,$2,$3,'Synthetic',1000,2000) RETURNING id",
        )
        .bind(provider)
        .bind(format!("profile-{role}-{fixture}"))
        .bind(format!("profile-{role}"))
        .fetch_one(&pool)
        .await
        .unwrap();
        models.push(model);
    }
    let [primary, secondary] = models.try_into().unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
         VALUES($1,'Synthetic alternate',now(),now(),$2) RETURNING id",
    )
    .bind(format!("profile-fallback-{fixture}"))
    .bind(secondary)
    .fetch_one(&pool)
    .await
    .unwrap();
    let authority = InferenceAuthority {
        requester_user_id: Some(requester),
        authenticated_direct: true,
        profile_fallback: Some(FallbackModel {
            profile_id: profile,
            llm_id: secondary,
            reasoning_effort: None,
        }),
        ..Default::default()
    };
    let store = InferenceStore::new(pool.clone());
    for (prompt, request_limit, should_resume) in [
        (PROFILE_PROMPT, 2, true),
        (PROFILE_PROMPT, 2, false),
        (PARTIAL_PROFILE_PROMPT, 1, true),
    ] {
        let id = Uuid::new_v4();
        let request = InferenceRequest {
            run_id: id,
            llm_id: primary,
            origin: InferenceOrigin::Standalone,
            prompt: prompt.into(),
            system_prompt: String::new(),
            history: vec![],
            parameters: ModelParameters::default(),
            output: Output::Text,
            purpose: "inference.fixture".into(),
            deadline_seconds: Some(5.0),
        };
        let mut stored = serde_json::to_value(request).unwrap();
        stored["agent_id"] = json!(agent);
        stored["api_request"] =
            json!({"request_limit":request_limit,"allow_profile_fallback":true});
        store.create(id, &stored, &authority, false).await.unwrap();
        execute(id, &store, &pool, None, &CancellationToken::new())
            .await
            .unwrap();
        let snapshot = store.read(id).await.unwrap();
        let attempt = &snapshot.attempts[0];
        let result = attempt.result.as_ref().unwrap();
        assert_eq!(result["success"], should_resume, "{result:?}");
        assert_eq!(attempt.call_ids.len(), if should_resume { 2 } else { 1 });
        if prompt == PROFILE_PROMPT {
            let receipt: Value = sqlx::query_scalar(
                "SELECT payload->'result' FROM llm_call_events
                 WHERE call_id=$1 AND payload->>'kind'='result'",
            )
            .bind(attempt.call_ids[0])
            .fetch_one(&pool)
            .await
            .unwrap();
            let metadata = &receipt["metadata"];
            if should_resume {
                assert_eq!(metadata["provider_http_status"], 503);
                assert!(metadata.get("provider_error_code").is_none());
            } else {
                assert_eq!(metadata["provider_http_status"], 400);
                assert_eq!(metadata["provider_error_code"], "invalid_function_parameters");
            }
            assert!(!receipt.to_string().contains("untrusted"));
        }
        if should_resume {
            assert_eq!(result["result"], "Synthetic answer");
            let fallback: (Option<i32>, Option<i32>) = sqlx::query_as(
                "SELECT fallback_profile_id,fallback_from_llm_id FROM llm_calls WHERE id=$1",
            )
            .bind(attempt.call_ids[1])
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(fallback, (Some(profile), Some(primary)));
        } else {
            assert_eq!(result["metadata"]["provider_http_status"], 400);
            assert_eq!(result["metadata"]["provider_error_code"], "invalid_function_parameters");
            assert!(!result.to_string().contains("untrusted provider response"));
        }
        let events = store.read_events(id, attempt.id, 0, 100).await.unwrap();
        assert_eq!(
            events
                .events
                .iter()
                .filter(|event| matches!(event.data, EventData::Result { .. }))
                .count(),
            1
        );
        if prompt == PARTIAL_PROFILE_PROMPT {
            let [primary_call, alternate_call] = attempt.call_ids.as_slice() else {
                panic!("one logical request needs both physical receipts")
            };
            assert_ne!(primary_call, alternate_call);
            assert_eq!(result["usage"]["requests"], 2);
            assert_eq!(result["usage"]["input_tokens"], 15);
            assert_eq!(result["usage"]["output_tokens"], 5);
            assert!((snapshot.cost - 0.025).abs() < 1e-8, "{snapshot:?}");
            let fragments = events
                .events
                .iter()
                .filter_map(|event| match &event.data {
                    EventData::Message { call_id, message } => Some((*call_id, message)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let (origin, first) = fragments.first().unwrap();
            assert_eq!(
                (*origin, first["content"].as_str()),
                (*primary_call, Some(PRIMARY_FRAGMENT))
            );
            let (origin, last) = fragments.last().unwrap();
            assert_eq!(
                (*origin, last["content"].as_str()),
                (*alternate_call, Some("Synthetic answer"))
            );
            assert!(
                first["stream_id"]
                    .as_str()
                    .unwrap()
                    .starts_with(&primary_call.to_string())
            );
            assert!(
                last["stream_id"]
                    .as_str()
                    .unwrap()
                    .starts_with(&alternate_call.to_string())
            );
            let receipts = sqlx::query_as::<_, (i32, i32, Option<i32>)>(
                "SELECT input_tokens,output_tokens,fallback_profile_id FROM llm_calls
                 WHERE id=ANY($1) ORDER BY started_at,id",
            )
            .bind(&attempt.call_ids)
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(receipts, [(8, 2, Some(profile)), (7, 3, Some(profile))]);
        }
    }
    exercise_subscription_preflight(
        &pool, &store, requester, agent, profile, secondary, &fixture,
    )
    .await;
    server.abort();
    assert_eq!(calls.primary.load(Ordering::SeqCst), 3);
    assert_eq!(calls.secondary.load(Ordering::SeqCst), 3);
}

async fn exercise_subscription_preflight(
    pool: &PgPool,
    store: &InferenceStore,
    requester: i32,
    agent: i32,
    secondary_profile: i32,
    secondary: i32,
    fixture: &str,
) {
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,user_id,subscription_acknowledged)
         VALUES($1,'openai-chatgpt','openai_chatgpt','https://chatgpt.com/backend-api/codex',$2,false)
         RETURNING id",
    ).bind(format!("Synthetic Codex {fixture}")).bind(requester)
        .fetch_one(pool).await.unwrap();
    let primary: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,is_subscription)
         VALUES($1,$2,'synthetic-codex','Synthetic',true) RETURNING id",
    )
    .bind(provider)
    .bind(format!("fx-codex-{fixture}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let primary_profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
         VALUES($1,'Synthetic primary',now(),now(),$2) RETURNING id",
    )
    .bind(format!("fx-primary-{fixture}"))
    .bind(primary)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE agents SET profile_id=$2,fallback_profile_id=$3 WHERE id=$1")
        .bind(agent)
        .bind(primary_profile)
        .bind(secondary_profile)
        .execute(pool)
        .await
        .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("fx-role-{fixture}"))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='LLM_API_ACCESS'")
        .bind(role).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(requester)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_synthetic_profile_{fixture}");
    sqlx::query("INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled) VALUES($1,'Fixture','synthetic',$2,true)")
        .bind(requester).bind(hex::encode(Sha256::digest(token.as_bytes()))).execute(pool).await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/llm/openai/inferences",
        listener.local_addr().unwrap()
    );
    let shutdown = CancellationToken::new();
    let state = crate::core::http::AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: shutdown.clone(),
    };
    let router = super::super::inference_router::routes().with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = crate::app::inference::transport::provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let response = client
        .post(format!("{endpoint}?prepared=true"))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body(
            json!({
                "agent_id":agent,"llm_id":primary,"model_field":"text_standard_llm_id",
                "request_limit":1,"prompt":"Give the fixture answer.","purpose":"agent.exec"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let snapshot: Value = serde_json::from_str(&body).unwrap();
    let id: Uuid = serde_json::from_value(snapshot["id"].clone()).unwrap();
    assert_eq!(snapshot["request"]["llm_id"], secondary);
    assert_eq!(
        snapshot["request"]["profile_fallback"]["from_llm_id"],
        primary
    );
    sqlx::query("UPDATE llm_providers SET subscription_acknowledged=true WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        client
            .post(format!("{endpoint}/{id}/commands"))
            .bearer_auth(&token)
            .header("content-type", "application/json")
            .body(r#"{"action":"start"}"#)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK,
    );
    execute(id, store, pool, None, &shutdown).await.unwrap();
    sqlx::query("UPDATE llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await
        .unwrap();
    server.abort();
    let attempt = store.read(id).await.unwrap().attempts.remove(0);
    assert_eq!(attempt.status, InferenceState::Completed, "{attempt:?}");
    assert_eq!(attempt.call_ids.len(), 1);
    let receipt: (i32, Option<i32>, Option<i32>) = sqlx::query_as(
        "SELECT llm_id,fallback_from_llm_id,fallback_profile_id FROM llm_calls WHERE id=$1",
    )
    .bind(attempt.call_ids[0])
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(receipt, (secondary, Some(primary), Some(secondary_profile)));
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_perplexity_protocol_fallback_admits_two_physical_calls() {
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let calls = Arc::new(ProviderCalls::default());
    let app = Router::new()
        .route("/v1/responses", post(reject_responses))
        .route("/v1/chat/completions", post(complete_chat))
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let run_id = Uuid::new_v4();
    let fixture = run_id.simple().to_string();
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("perplexity-{fixture}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key,max_concurrent_calls,is_active)
         VALUES($1,'perplexity','openai_compatible',$2,'synthetic-key',1,true) RETURNING id",
    )
    .bind(format!("Perplexity fixture {fixture}"))
    .bind(endpoint)
    .fetch_one(&pool)
    .await
    .unwrap();
    let model_id: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,
                          cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'sonar-fixture','Fixture model',1000,2000) RETURNING id",
    )
    .bind(provider_id)
    .bind(format!("sonar-fixture-{fixture}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let request = InferenceRequest {
        run_id,
        llm_id: model_id,
        origin: InferenceOrigin::Standalone,
        prompt: "Give the fixture answer.".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "inference.fixture".into(),
        deadline_seconds: Some(5.0),
    };
    let store = InferenceStore::new(pool.clone());
    store
        .create(
            run_id,
            &serde_json::to_value(&request).unwrap(),
            &InferenceAuthority {
                requester_user_id: Some(requester),
                ..InferenceAuthority::default()
            },
            false,
        )
        .await
        .unwrap();
    execute(run_id, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    server.abort();
    sqlx::query("UPDATE llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(provider_id)
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(calls.responses.load(Ordering::SeqCst), 1);
    assert_eq!(calls.chat.load(Ordering::SeqCst), 1);
    let snapshot = store.read(run_id).await.unwrap();
    assert_eq!(snapshot.status, InferenceState::Completed);
    assert_eq!(snapshot.attempts.len(), 1);
    let attempt = &snapshot.attempts[0];
    assert_eq!(attempt.call_ids.len(), 2);
    let result = attempt.result.as_ref().unwrap();
    assert_eq!(result["result"], "Synthetic answer");
    assert_eq!(result["usage"]["input_tokens"], 7);
    assert_eq!(result["usage"]["output_tokens"], 3);
    assert_eq!(result["usage"]["requests"], 2);
    assert!((result["cost"].as_f64().unwrap() - 0.013).abs() < 1e-8);
    let states = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT status,finish_reason FROM llm_calls WHERE id=ANY($1) ORDER BY started_at,id",
    )
    .bind(&attempt.call_ids)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(states[0].0, "failed");
    assert_eq!(states[0].1.as_deref(), Some("responses_protocol_rejected"));
    assert_eq!(states[1].0, "completed");
    let journal = store.read_events(run_id, attempt.id, 0, 100).await.unwrap();
    assert!(matches!(
        journal.events.last().unwrap().data,
        EventData::Result { .. }
    ));
    assert!(
        journal.events[..journal.events.len() - 1]
            .iter()
            .all(|event| matches!(event.data, EventData::Message { .. }))
    );
}
