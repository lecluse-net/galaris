use crate::app::inference::rig::ProviderProtocol as _;
use crate::app::inference::rig::ModelDriver;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json,
    extract::State,
    response::{
        IntoResponse,
        sse::{Event, Sse},
    },
};
use futures_util::StreamExt;
use sqlx::PgPool;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::inference::inference_router::ownership_tests::token;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGNgAAIAAAUAAen63NgAAAAASUVORK5CYII=";

mod cohere;
mod compact;
mod fireworks;
mod messages;
mod mistral;
mod profile;
mod responses;
mod responses_sse;
mod together;
mod wire_protocol;

#[test]
fn chat_conversion_preserves_text_order_and_the_stricter_token_limit() {
    let text = json!({"model":"test-model","messages":[
        {"role":"system","content":"first"},
        {"role":"developer","content":[{"type":"text","text":"second"}]},
        {"role":"user","content":"Question précédente"},
        {"role":"assistant","content":"Réponse"},
        {"role":"user","content":[{"type":"text","text":" Ensuite "},{"type":"text","text":"bien sûr"}]},
    ],"max_tokens":17,"max_completion_tokens":17,"temperature":0.25,"reasoning_effort":"minimal"});
    let into = |value| -> Result<InferenceRequest, ApiError> {
        serde_json::from_value::<ChatInput>(value)
            .unwrap()
            .into_inference(
                Uuid::new_v4(),
                17,
                TierEffort::Concrete(None),
                RawReasoningPolicy::Strict,
                60.0,
                &HeaderMap::new(),
            )
    };
    let request = into(text.clone()).unwrap();
    assert_eq!(request.system_prompt, "first\n\nsecond");
    assert_eq!(request.prompt, " Ensuite bien sûr");
    assert_eq!(request.history[0].role, PromptRole::User);
    assert_eq!(request.history[1].role, PromptRole::Assistant);
    assert_eq!(request.history[1].content, "Réponse");
    assert_eq!(request.parameters.max_output_tokens, Some(17));
    assert_eq!(request.parameters.additional["reasoning_effort"], "low");

    let mut continuation = text.clone();
    continuation["messages"].as_array_mut().unwrap().pop();
    let continuation = into(continuation).unwrap();
    assert!(continuation.prompt.is_empty());
    assert_eq!(continuation.history[1].role, PromptRole::AssistantPrefill);
    assert_eq!(continuation.history[1].content, "Réponse");

    let mut stricter = text.clone();
    stricter["max_completion_tokens"] = json!(18);
    stricter["max_output_tokens"] = json!(12);
    assert_eq!(
        into(stricter).unwrap().parameters.max_output_tokens,
        Some(12)
    );
    let mut extended = text;
    extended["metadata_extension"] = json!("ignored");
    extended["stream_options"] = json!({"include_usage":true,"other":true});
    extended["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"system","content":"late"}));
    let extended = into(extended).unwrap();
    assert_eq!(extended.system_prompt, "first\n\nsecond\n\nlate");
    assert_eq!(extended.prompt, " Ensuite bien sûr");
}

#[test]
fn malformed_effort_is_ignored_only_by_an_admitted_groq_model_without_effort() {
    use super::super::rig::{RigDriver, RigProtocol, RigProviderSettings};

    let driver = |code, name: &str| {
        RigDriver::new(RigProviderSettings {
            protocol: RigProtocol::for_provider("openai_compatible", code).unwrap(),
            base_url: "http://127.0.0.1:9/v1".into(),
            api_key: "synthetic-key".into(),
            model: name.into(),
        })
        .unwrap()
    };
    let unsupported = driver(Some("groq"), "llama-3.3-70b-versatile");
    let supported = driver(Some("groq"), "openai/gpt-oss-20b");
    let alias = driver(Some("groq"), "qwen/qwen3-32b");
    let custom = driver(None, "llama-3.3-70b-versatile");
    let malformed = json!({"invalid":true});
    let make = |policy| -> Result<InferenceRequest, ApiError> {
        serde_json::from_value::<ChatInput>(
            json!({"model":"selected-model", "reasoning_effort":malformed,
            "messages":[{"role":"user","content":"Fixture"}]}),
        )
        .unwrap()
        .into_inference(
            Uuid::new_v4(),
            17,
            TierEffort::Concrete(None),
            policy,
            60.0,
            &HeaderMap::new(),
        )
    };
    let mut request = make(unsupported.raw_reasoning_policy()).unwrap();
    assert!(
        !request
            .parameters
            .additional
            .contains_key("reasoning_effort")
    );
    request
        .parameters
        .additional
        .insert("reasoning_effort".into(), malformed.clone());
    assert!(unsupported.validate_request(&request).is_ok());
    assert!(supported.validate_request(&request).is_err());
    assert!(custom.validate_request(&request).is_err());
    assert!(make(supported.raw_reasoning_policy()).is_err());
    assert!(make(custom.raw_reasoning_policy()).is_err());
    assert_eq!(
        raw_effort(Some(&json!("default")), alias.raw_reasoning_policy()).unwrap(),
        Some("high")
    );
    assert!(raw_effort(Some(&json!("default")), supported.raw_reasoning_policy()).is_err());
}

#[derive(Clone)]
struct Provider {
    sent: Arc<Mutex<Vec<Value>>>,
    finish_live: Arc<Semaphore>,
}

async fn upstream(
    State(provider): State<Provider>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(
        headers.get(header::AUTHORIZATION).unwrap(),
        "Bearer synthetic-chat-provider-key"
    );
    let request = body["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    provider.sent.lock().unwrap().push(body);
    if request.contains("upstream-rate-limit") {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::SET_COOKIE, "never-forward-cookie=synthetic-secret")],
            Json(json!({"error":{"message":"never-forward-upstream-body"}})),
        )
            .into_response();
    }
    let stream = async_stream::stream! {
        let chunk = |delta: Value, finish: Value| {
            Event::default().data(json!({"id":"synthetic-upstream", "object":"chat.completion.chunk", "created":1,
                "model":"synthetic-provider-model", "choices":[{"index":0,"delta":delta,"finish_reason":finish}]}).to_string())
        };
        if request.contains("journal-unicode") || request.contains("journal-burst") {
            let large = request.contains("journal-unicode");
            // Cross the replay byte limit while keeping the event count small.
            let content = if large { format!("x{}", "é".repeat(160_000)) } else { "é".to_owned() };
            for _ in 0..if large {1} else {32} {
                yield Ok::<_,std::convert::Infallible>(chunk(json!({"content":content}),Value::Null));
            }
            yield Ok(chunk(json!({}),json!("stop")));
            yield Ok(Event::default().data("[DONE]"));
            return;
        }
        if request.contains("strict-output") {
            let text=if request.contains("not-object") {r#"["not-an-object"]"#}
                else if request.contains("invalid") {r#"{"ok":"not-a-boolean"}"#} else {r#"{"ok":true}"#};
            yield Ok::<_,std::convert::Infallible>(chunk(json!({"role":"assistant","content":text}),Value::Null));
            yield Ok(chunk(json!({}),json!("stop")));
            yield Ok(Event::default().data("[DONE]"));
            return;
        }
        if request.contains("client-function") {
            let name=if request.contains("unoffered") {"contact_create"} else {"team_list"};
            yield Ok::<_, std::convert::Infallible>(chunk(json!({"role":"assistant","tool_calls":[
                {"index":0,"type":"function","id":"client-call","function":{"name":name,"arguments":"{}"}}
            ]}),Value::Null));
            yield Ok(chunk(json!({}),json!("tool_calls")));
            yield Ok(Event::default().data("[DONE]"));
            return;
        }
        yield Ok::<_, std::convert::Infallible>(chunk(json!({"role":"assistant","content":"Bonjour "}), Value::Null));
        if request.contains("live-gated") || request.contains("cancel-gated") {
            provider.finish_live.acquire().await.unwrap().forget();
        }
        if request.contains("stream-error") {
            yield Ok(Event::default().data(json!({"error":{"type":"overloaded_error","message":"never-forward-upstream-body"}}).to_string()));
            return;
        }
        yield Ok(chunk(json!({"content":"à tous"}), Value::Null));
        yield Ok(chunk(json!({}), json!("length")));
        yield Ok(Event::default().data(json!({"id":"synthetic-upstream","object":"chat.completion.chunk","created":1,
            "model":"synthetic-provider-model","choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,"total_tokens":17,
                "prompt_tokens_details":{"cached_tokens":3,"cache_write_tokens":2}}}).to_string()));
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(stream).into_response()
}

#[tokio::test]
#[ignore = "requires a synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_generic_openai_chat_completions_keeps_native_authority_and_streaming() {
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
    let (owner_id, owner) = token(&pool, "openai-proxy-owner", false).await;
    let (denied_id, denied) = token(&pool, "openai-proxy-denied", false).await;
    let (outsider_id, outsider) = token(&pool, "openai-proxy-outsider", false).await;
    sqlx::query("DELETE FROM public.role_privileges rp USING public.assignments a WHERE a.role_id=rp.role_id AND a.user_id=$1")
        .bind(denied_id).execute(&pool).await.unwrap();

    let provider = Provider {
        sent: Arc::new(Mutex::new(Vec::new())),
        finish_live: Arc::new(Semaphore::new(0)),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider_app = Router::new()
        .route("/v1/chat/completions", post(upstream))
        .with_state(provider.clone());
    let upstream_server =
        tokio::spawn(async move { axum::serve(listener, provider_app).await.unwrap() });
    let suffix = Uuid::new_v4().simple().to_string();
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,api_key) VALUES($1,$2,'synthetic-chat-provider-key') RETURNING id",
    ).bind(format!("Proxy fixture {suffix}")).bind(&base_url).fetch_one(&pool).await.unwrap();
    let model_code = format!("test-terra-{suffix}");
    let model_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
         VALUES($1,$2,'synthetic-provider-model','Proxy fixture','[\"chat\"]') RETURNING id",
    )
    .bind(provider_id)
    .bind(&model_code)
    .fetch_one(&pool)
    .await
    .unwrap();
    let profile_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,text_standard_llm_id,created_at,updated_at)
         VALUES($1,'Proxy fixture',$2,now(),now()) RETURNING id",
    )
    .bind(format!("proxy-fixture-{suffix}"))
    .bind(model_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let previous_profile: Option<Option<String>> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='llm_profile_id'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO public.params(name,value) VALUES('llm_profile_id',$1) ON CONFLICT(name) DO UPDATE SET value=$1")
        .bind(profile_id.to_string()).execute(&pool).await.unwrap();

    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api/llm/openai", listener.local_addr().unwrap());
    let app = super::super::inference_router::routes()
        .merge(crate::app::llm::profile_admin::routes())
        .merge(super::super::embedded_anthropic::routes())
        .with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let send = |body: Value| client.post(format!("{api}/chat/completions")).json(&body);
    let body = |model: &str, content: &str, stream| {
        json!({
            "model":model, "stream":stream, "max_tokens":64, "messages":[
                {"role":"system","content":"Instruction originale"},
                {"role":"user","content":"Contexte"},
                {"role":"assistant","content":"Réponse précédente"},
                {"role":"user","content":content},
            ],
        })
    };
    let unauthorized = send(body(&model_code, "anonymous", false))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(unauthorized.headers()[header::WWW_AUTHENTICATE], "Bearer");
    assert_eq!(
        send(body(&model_code, "no privilege", false))
            .bearer_auth(&denied)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(body("not-configured-for-this-test", "unknown", false))
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let mut claimed = body(&model_code, "forged context", false);
    claimed["galaris_task_id"] = json!(Uuid::new_v4());
    assert_eq!(
        send(claimed)
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let mut invalid = body(&model_code, "forbidden tools", false);
    invalid["tools"] = json!([{"type":"function","function":{"name":"must-not-run"}}]);
    assert_eq!(
        send(invalid)
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(provider.sent.lock().unwrap().is_empty());

    sqlx::query("INSERT INTO public.llm_user_budgets(user_id,weekly_limit) VALUES($1,0)")
        .bind(outsider_id)
        .execute(&pool)
        .await
        .unwrap();
    let capped = send(body(&model_code, "over budget", false))
        .bearer_auth(&outsider)
        .send()
        .await
        .unwrap();
    assert_eq!(capped.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(capped.headers()["x-should-retry"], "false");
    assert!(provider.sent.lock().unwrap().is_empty());

    let mut supplied_label = body(&model_code, "response", false);
    supplied_label["frequency_penalty"] = json!(-0.2);
    supplied_label["presence_penalty"] = json!(0.6);
    supplied_label["stop"] = json!(["Done", "Fin"]);
    let expected_body = supplied_label.clone();
    supplied_label["api_token_label"] = json!("Spoofed label");
    let response = send(supplied_label)
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let call: Uuid = response.headers()["x-galaris-llm-call-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let inference = response.headers()["x-galaris-inference-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let completed: Value = response.json().await.unwrap();
    assert_eq!(completed["object"], "chat.completion");
    assert_eq!(completed["model"], "synthetic-provider-model");
    assert_eq!(
        completed["choices"][0]["message"]["content"],
        "Bonjour à tous"
    );
    assert_eq!(completed["choices"][0]["finish_reason"], "length");
    assert_eq!(completed["usage"]["total_tokens"], 17);
    {
        let sent = provider.sent.lock().unwrap();
        assert_eq!(sent[0]["stop"], json!(["Done", "Fin"]));
        assert_eq!(sent[0]["frequency_penalty"], json!(-0.2));
        assert_eq!(sent[0]["presence_penalty"], json!(0.6));
    }
    assert_eq!(
        completed["usage"]["prompt_tokens_details"],
        json!({"cached_tokens":3,"cache_write_tokens":2})
    );
    let recorded: (i32, String, i32, i32, String, i32, i32) = sqlx::query_as(
        "SELECT requester_user_id, status::text, input_tokens, output_tokens, api_token_label, cache_read_tokens, cache_write_tokens FROM public.llm_calls WHERE id=$1",
    ).bind(call).fetch_one(&pool).await.unwrap();
    assert_eq!(
        recorded,
        (
            owner_id,
            "completed".into(),
            12,
            5,
            "Synthetic inference test".into(),
            3,
            2
        )
    );
    let read = format!("{api}/inferences/{inference}");
    assert_eq!(
        client
            .get(&read)
            .bearer_auth(&outsider)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let saved: Value = client
        .get(&read)
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["request"]["schema_version"], PROTOCOL_REQUEST);
    assert_eq!(saved["request"]["body"], expected_body);
    {
        let requests = provider.sent.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let upstream = &requests[0];
        assert_eq!(upstream["model"], "synthetic-provider-model");
        assert!(
            upstream["messages"]
                .to_string()
                .contains("Réponse précédente")
        );
        assert!(
            upstream["messages"]
                .to_string()
                .contains("Instruction originale")
        );
    }

    let mut streaming = body("gpt-5.6-terra", "live-gated", true);
    streaming["store"] = json!(true);
    assert_eq!(
        send(streaming.clone())
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    streaming["store"] = json!(false);
    streaming["stream_options"] = json!({"include_usage":true,"include_obfuscation":false});
    let response = tokio::time::timeout(
        Duration::from_secs(8),
        send(streaming).bearer_auth(&owner).send(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let mut bytes = response.bytes_stream();
    let mut sse = String::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !sse.contains("Bonjour ") {
            sse.push_str(std::str::from_utf8(&bytes.next().await.unwrap().unwrap()).unwrap());
        }
    })
    .await
    .expect("text must be delivered while the provider still waits");
    assert!(!sse.contains("[DONE]"));
    provider.finish_live.add_permits(1);
    while let Some(chunk) = bytes.next().await {
        sse.push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
    }
    let frames: Vec<_> = sse
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .collect();
    assert_eq!(frames.last(), Some(&"[DONE]"));
    assert_eq!(frames.iter().filter(|frame| **frame == "[DONE]").count(), 1);
    let chunks: Vec<Value> = frames[..frames.len() - 1]
        .iter()
        .map(|frame| serde_json::from_str(frame).unwrap())
        .collect();
    assert!(chunks.iter().all(|chunk| chunk["id"] == chunks[0]["id"]));
    let combined = chunks
        .iter()
        .filter_map(|chunk| chunk["choices"][0]["delta"]["content"].as_str())
        .collect::<String>();
    assert_eq!(combined, "Bonjour à tous");
    assert_eq!(chunks.last().unwrap()["choices"], json!([]));
    assert_eq!(chunks.last().unwrap()["usage"]["total_tokens"], 17);

    let response = send(body(
        &format!("llm-{model_id}"),
        "upstream-rate-limit",
        true,
    ))
    .bearer_auth(&owner)
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(response.headers().contains_key("x-galaris-llm-call-id"));
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    let rejected = response.text().await.unwrap();
    assert!(rejected.contains("provider_error"));
    assert!(!rejected.contains("never-forward"));

    let response = send(body(&model_code, "stream-error", true))
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let failed = response.text().await.unwrap();
    assert!(failed.contains("Bonjour ") && failed.contains("provider_error"));
    assert!(!failed.contains("[DONE]") && !failed.contains("never-forward"));

    let response = send(body(&model_code, "cancel-gated", true))
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    let cancelled: Uuid = response.headers()["x-galaris-llm-call-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    drop(response);
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let status: String =
                sqlx::query_scalar("SELECT status::text FROM public.llm_calls WHERE id=$1")
                    .bind(cancelled)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if status == "cancelled" {
                break;
            }
            assert_eq!(status, "running");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("disconnect cancels the exact physical call");
    assert_eq!(provider.sent.lock().unwrap().len(), 5);

    // A client function may share a name with MCP. Return it to the caller
    // without dispatching anything in the name of the authenticated user.
    for (prompt, stream) in [
        ("client-function", false),
        ("client-function", true),
        ("unoffered-client-function", false),
    ] {
        let mut input = body(&model_code, prompt, stream);
        input["tools"] = json!([{"type":"function","function":{"name":"team_list","description":"Client directory","parameters":{"type":"object","properties":{}}}}]);
        input["tool_choice"] = json!("auto");
        input["parallel_tool_calls"] = json!(false);
        if stream || prompt.starts_with("unoffered") {
            input["response_format"] = json!({"type":"json_object"});
        }
        let response = send(input).bearer_auth(&owner).send().await.unwrap();
        let expected = if prompt.starts_with("unoffered") {
            StatusCode::BAD_GATEWAY
        } else {
            StatusCode::OK
        };
        if response.status() != expected {
            let status = response.status();
            let value = response.text().await.unwrap();
            let journal=sqlx::query_as::<_,(String,String,i64)>(
                "SELECT i.status::text,a.status::text,(SELECT count(*) FROM llm_calls c WHERE c.inference_attempt_id=a.id)
                 FROM llm_inferences i JOIN llm_inference_attempts a ON a.inference_id=i.id
                 WHERE i.requester_user_id=$1 ORDER BY i.created_at DESC LIMIT 2")
                .bind(owner_id).fetch_all(&pool).await.ok();
            panic!(
                "Unexpected Chat proposal result for {prompt}, stream={stream}, {status}: {value}. Latest operation, attempt and call counts: {journal:?}"
            );
        }
        assert_eq!(
            provider.sent.lock().unwrap().last().unwrap()["tools"][0]["function"]["name"],
            "team_list"
        );
        if prompt.starts_with("unoffered") {
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
            assert!(!response.text().await.unwrap().contains("contact_create"));
            continue;
        }
        assert_eq!(
            provider.sent.lock().unwrap().last().unwrap()["parallel_tool_calls"],
            false
        );
        assert_eq!(response.status(), StatusCode::OK);
        let call = if stream {
            let text = response.text().await.unwrap();
            assert!(text.contains("[DONE]"));
            let frames: Vec<Value> = text
                .lines()
                .filter_map(|line| serde_json::from_str(line.strip_prefix("data: ")?).ok())
                .collect();
            assert!(
                frames
                    .iter()
                    .any(|frame| frame["choices"][0]["finish_reason"] == "tool_calls")
            );
            let mut call = frames
                .iter()
                .find_map(|frame| frame.pointer("/choices/0/delta/tool_calls/0"))
                .unwrap()
                .clone();
            assert_eq!(
                call.as_object_mut().unwrap().remove("index"),
                Some(json!(0))
            );
            call
        } else {
            let value: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            assert_eq!(value["choices"][0]["finish_reason"], "tool_calls");
            assert!(value["choices"][0]["message"]["content"].is_null());
            value["choices"][0]["message"]["tool_calls"][0].clone()
        };
        assert_eq!(
            call,
            json!({"id":"client-call","type":"function","function":{"name":"team_list","arguments":"{}"}})
        );
    }
    assert_eq!(provider.sent.lock().unwrap().len(), 8);
    let mut followup = body(&model_code, "client-function", false);
    followup["messages"].as_array_mut().unwrap().extend([
        json!({"role":"assistant","content":null,"tool_calls":[{"id":"client-call","type":"function","function":{"name":"team_list","arguments":"{}"}}]}),
        json!({"role":"tool","tool_call_id":"unknown","content":"Synthetic directory"}),
    ]);
    assert_eq!(
        send(followup.clone())
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    followup["messages"][5]["tool_call_id"] = json!("client-call");
    let response = send(followup).bearer_auth(&owner).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(value["choices"][0]["message"]["content"], "Bonjour à tous");
    {
        let wire = provider.sent.lock().unwrap();
        assert_eq!(wire.len(), 9);
        assert_eq!(wire.last().unwrap()["tool_choice"], "none");
        let messages = wire.last().unwrap()["messages"].as_array().unwrap();
        assert_eq!(
            messages[messages.len() - 2]["tool_calls"][0]["id"],
            "client-call"
        );
        assert_eq!(messages.last().unwrap()["role"], "tool");
        assert_eq!(messages.last().unwrap()["tool_call_id"], "client-call");
        assert_eq!(messages.last().unwrap()["content"], "Synthetic directory");
    }

    for (prompt, stream) in [("strict-output", false), ("invalid-strict-output", true)] {
        let mut input = body(&model_code, prompt, stream);
        if stream {
            input["tools"] = json!([{"type":"function","function":{"name":"team_list","parameters":{"type":"object","properties":{}}}}]);
        }
        input["response_format"] = json!({"type":"json_schema","json_schema":{"name":"flag","strict":true,
            "schema":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}}});
        let response = send(input).bearer_auth(&owner).send().await.unwrap();
        let format = provider.sent.lock().unwrap().last().unwrap()["response_format"].clone();
        assert_eq!(format["type"], "json_schema");
        assert_eq!(format["json_schema"]["name"], "flag");
        if stream {
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
            assert!(!response.text().await.unwrap().contains("not-a-boolean"));
        } else {
            assert_eq!(response.status(), StatusCode::OK);
            let value: Value = response.json().await.unwrap();
            assert_eq!(value["choices"][0]["message"]["content"], r#"{"ok":true}"#);
        }
    }
    assert_eq!(provider.sent.lock().unwrap().len(), 11);
    messages::exercise(
        &client,
        &api,
        &model_code,
        &format!("proxy-fixture-{suffix}/text/default"),
        &owner,
        &denied,
    )
    .await;
    {
        let sent = provider.sent.lock().unwrap();
        assert_eq!(sent.len(), 15);
        let result = sent.last().unwrap()["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(result["tool_call_id"], "client-call");
        assert_eq!(result["content"], "[tool_error] Directory unavailable");
    }
    for (prompt, stream) in [
        ("strict-output JSON", false),
        ("not-object strict-output JSON", true),
    ] {
        let mut input = body(&model_code, prompt, stream);
        input["response_format"] = json!({"type":"json_object"});
        let response = send(input).bearer_auth(&owner).send().await.unwrap();
        assert_eq!(
            provider.sent.lock().unwrap().last().unwrap()["response_format"],
            json!({"type":"json_object"})
        );
        if stream {
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
            assert!(!response.text().await.unwrap().contains("not-an-object"));
        } else {
            assert_eq!(response.status(), StatusCode::OK);
            let value: Value = response.json().await.unwrap();
            assert_eq!(value["choices"][0]["message"]["content"], r#"{"ok":true}"#);
        }
    }
    if let Some(value) = previous_profile {
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='llm_profile_id'")
            .bind(value)
            .execute(&pool)
            .await
            .unwrap();
    } else {
        sqlx::query("DELETE FROM public.params WHERE name='llm_profile_id'")
            .execute(&pool)
            .await
            .unwrap();
    }
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
    upstream_server.abort();
}
