use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_together_chat_uses_the_admitted_provider_policy_in_json_and_sse() {
    admitted_chat("together", "openai/gpt-oss-120b", "max").await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_nvidia_chat_uses_the_admitted_provider_policy_in_json_and_sse() {
    admitted_chat("nvidia", "nvidia/fixture", "xhigh").await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_deepseek_chat_uses_the_admitted_provider_policy_in_json_and_sse() {
    admitted_chat("deepseek", "deepseek-v4-pro", "max").await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_xai_chat_uses_the_admitted_provider_policy_in_json_and_sse() {
    admitted_chat("xai", "grok-4.3", "high").await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_ollama_chat_uses_the_admitted_provider_policy_in_json_and_sse() {
    admitted_chat("ollama", "qwen3", "high").await;
}

async fn admitted_chat(profile: &str, model: &str, xhigh: &str) {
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
    let (owner, caller) = token(&pool, &format!("{profile}-proxy-owner"), false).await;
    let (_, outsider) = token(&pool, &format!("{profile}-proxy-outsider"), false).await;
    let provider = Provider {
        sent: Arc::new(Mutex::new(Vec::new())),
        finish_live: Arc::new(Semaphore::new(0)),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ollama = profile == "ollama";
    let prefix = if ollama { "/saved" } else { "/saved/V1" };
    let path = if ollama {
        "/saved/v1/chat/completions"
    } else {
        "/saved/V1/chat/completions"
    };
    let base_url = format!("http://{}{prefix}", listener.local_addr().unwrap());
    let mock = Router::new()
        .route(path, post(upstream))
        .with_state(provider.clone());
    let upstream_server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let code = format!("{profile}-fixture-{}", Uuid::new_v4().simple());
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key,user_id,provider_type)
         VALUES($1,$4,$2,'synthetic-chat-provider-key',$3,$5) RETURNING id",
    )
    .bind(&code)
    .bind(base_url)
    .bind(owner)
    .bind((!ollama).then_some(profile))
    .bind(if ollama {
        "ollama"
    } else {
        "openai_compatible"
    })
    .fetch_one(&pool)
    .await
    .unwrap();
    let model_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
         VALUES($1,$2,$3,$2,'[\"chat\"]') RETURNING id",
    )
    .bind(provider_id)
    .bind(&code)
    .bind(model)
    .fetch_one(&pool)
    .await
    .unwrap();
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/llm/openai/chat/completions",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let request = |stream: bool, effort: Value| {
        let mut body = json!({
            "model":code, "messages":[{"role":"user","content":"Chat fixture"}],
            "stream":stream, "max_tokens":40, "max_completion_tokens":20, "stop":["End"],
            "temperature":0.3,"top_p":0.7,"presence_penalty":0.25,"frequency_penalty":-0.2,
            "seed":17,"user":"external-caller", "logprobs":true,"top_logprobs":3,"logit_bias":{"1":2},
            "parallel_tool_calls":true,"reasoning_effort":effort,
        });
        if stream {
            body["stream_options"] = json!({"include_usage":true});
        }
        body
    };
    let call = |token, body| client.post(&endpoint).bearer_auth(token).json(&body).send();
    let result = std::panic::AssertUnwindSafe(async {
        for (bearer, effort, status) in [
            (&outsider, json!("high"), StatusCode::NOT_FOUND),
            (
                &caller,
                json!({"invalid":true}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            assert_eq!(
                call(bearer, request(false, effort)).await.unwrap().status(),
                status
            );
        }
        assert!(provider.sent.lock().unwrap().is_empty());
        for (stream, effort, expected) in [(false, "xhigh", xhigh), (true, "none", "none")] {
            let response = call(&caller, request(stream, json!(effort))).await.unwrap();
            let status = response.status();
            let id = response
                .headers()
                .get("x-galaris-llm-call-id")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| Uuid::parse_str(value).ok());
            let body = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{body}");
            if stream {
                assert!(body.contains("Bonjour ") && body.contains("à tous"));
                assert!(body.contains("\"total_tokens\":17"));
                assert_eq!(body.matches("data: [DONE]").count(), 1);
            } else {
                let completion: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(
                    completion["choices"][0]["message"]["content"],
                    "Bonjour à tous"
                );
                assert_eq!(completion["usage"]["total_tokens"], 17);
            }
            let sent = provider.sent.lock().unwrap().last().unwrap().clone();
            assert_eq!(sent["model"], model);
            if ollama || profile == "xai" {
                assert_eq!(sent["user"], "external-caller");
            } else {
                assert!(sent.get("user").is_none());
            }
            let deepseek = profile == "deepseek";
            let thinking = deepseek && expected != "none";
            if deepseek {
                assert_eq!(
                    sent["thinking"]["type"],
                    if thinking { "enabled" } else { "disabled" }
                );
            }
            for (field, value) in [
                ("max_tokens", json!(20)),
                ("temperature", json!(0.3)),
                ("top_p", json!(0.7)),
                ("logprobs", json!(true)),
                ("top_logprobs", json!(3)),
                ("logit_bias", json!({"1":2})),
                ("seed", json!(17)),
                ("stop", json!(["End"])),
                ("presence_penalty", json!(0.25)),
                ("frequency_penalty", json!(-0.2)),
                ("reasoning_effort", json!(expected)),
            ] {
                let omitted = match field {
                    "stop" | "presence_penalty" | "frequency_penalty" if profile == "xai" => {
                        expected != "none"
                    }
                    "reasoning_effort" => deepseek && !thinking,
                    "logit_bias" | "seed" => deepseek,
                    "stop" | "max_tokens" => false,
                    _ => thinking,
                };
                if omitted {
                    assert!(sent.get(field).is_none(), "{profile} {field}");
                } else {
                    assert_eq!(sent[field], value, "{profile} {field}");
                }
            }
            for field in ["parallel_tool_calls", "reasoning", "max_completion_tokens"] {
                assert!(sent.get(field).is_none(), "unexpected {field}");
            }
            let stored: (i32, i32, String, i32, i32, bool) = sqlx::query_as(
                "SELECT llm_id,requester_user_id,status,input_tokens,output_tokens,
                    NOT EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=c.id)
                 FROM public.llm_calls c WHERE id=$1",
            )
            .bind(id.unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(stored, (model_id, owner, "completed".into(), 12, 5, true));
        }
        assert_eq!(provider.sent.lock().unwrap().len(), 2);
    });
    let result = futures_util::FutureExt::catch_unwind(result).await;
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
    upstream_server.abort();
    sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(provider_id)
        .execute(&pool)
        .await
        .unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
