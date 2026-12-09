use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_cohere_chat_admits_buffers_and_streams_the_same_provider_policy() {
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
    let (owner, caller) = token(&pool, "cohere-proxy-owner", false).await;
    let (_, outsider) = token(&pool, "cohere-proxy-outsider", false).await;
    let provider = Provider {
        sent: Arc::new(Mutex::new(Vec::new())),
        finish_live: Arc::new(Semaphore::new(0)),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!(
        "http://{}/compatibility/v1/",
        listener.local_addr().unwrap()
    );
    let mock = Router::new()
        .route("/compatibility/v1/chat/completions", post(upstream))
        .with_state(provider.clone());
    let upstream_server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let marker = Uuid::new_v4().simple().to_string();
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key,user_id)
         VALUES($1,'cohere',$2,'synthetic-chat-provider-key',$3) RETURNING id",
    )
    .bind(format!("cohere-fixture-{marker}"))
    .bind(&base_url)
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    let reasoning_model = format!("cohere-reasoning-{marker}");
    let plain_model = format!("cohere-plain-{marker}");
    for (code, effective) in [
        (&reasoning_model, "command-a-reasoning-08-2025"),
        (&plain_model, "command-a-03-2025"),
    ] {
        sqlx::query(
            "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
             VALUES($1,$2,$3,$2,'[\"chat\"]')",
        )
        .bind(provider_id)
        .bind(code)
        .bind(effective)
        .execute(&pool)
        .await
        .unwrap();
    }
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!(
        "http://{}/api/llm/openai/chat/completions",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let send = |bearer: &str, body: Value| client.post(&api).bearer_auth(bearer).json(&body);
    let controls = |model: &str, stream: bool, effort: Value| {
        let mut body = json!({
            "model":model, "stream":stream, "messages":[{"role":"user","content":"Cohere fixture"}],
            "max_tokens":40, "max_completion_tokens":20, "stop":["synthetic stop"],
            "temperature":0.3,"top_p":0.7,"presence_penalty":0.25,"frequency_penalty":-0.2,
            "seed":17,"user":"external-caller", "logprobs":true,"top_logprobs":3,"logit_bias":{"1":2},
            "parallel_tool_calls":true,"reasoning_effort":effort,
        });
        if stream {
            body["stream_options"] = json!({"include_usage":true});
        }
        body
    };

    for (bearer, effort, status) in [
        (&outsider, json!("high"), StatusCode::NOT_FOUND),
        (
            &caller,
            json!({"wrong":true}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let response = send(bearer, controls(&reasoning_model, false, effort))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
    assert!(provider.sent.lock().unwrap().is_empty());

    for (stream, model, effort, expected_effort) in [
        (false, &reasoning_model, json!("medium"), Some("high")),
        (true, &reasoning_model, json!("none"), Some("none")),
        (false, &plain_model, json!({"ignored":true}), None),
    ] {
        let response = send(&caller, controls(model, stream, effort))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let call: Uuid = response.headers()["x-galaris-llm-call-id"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        if stream {
            let response = response.text().await.unwrap();
            assert!(response.contains("Bonjour "));
            assert!(response.contains("à tous"));
            assert!(response.contains("\"total_tokens\":17"));
            assert_eq!(response.matches("data: [DONE]").count(), 1);
        } else {
            let completion: Value = response.json().await.unwrap();
            assert_eq!(
                completion["choices"][0]["message"]["content"],
                "Bonjour à tous"
            );
            assert_eq!(completion["usage"]["total_tokens"], 17);
        }
        let sent = provider.sent.lock().unwrap().last().unwrap().clone();
        assert_eq!(sent["messages"][0]["content"], "Cohere fixture");
        assert_eq!(sent["max_tokens"], 20);
        assert_eq!(sent["temperature"], 0.3);
        assert_eq!(sent["top_p"], 0.7);
        assert_eq!(sent["stop"], json!(["synthetic stop"]));
        assert_eq!(sent["presence_penalty"], 0.25);
        assert_eq!(sent["frequency_penalty"], -0.2);
        assert_eq!(sent["seed"], 17);
        assert_eq!(
            sent.get("reasoning_effort").and_then(Value::as_str),
            expected_effort
        );
        for field in [
            "user",
            "logprobs",
            "top_logprobs",
            "logit_bias",
            "parallel_tool_calls",
            "stream_options",
        ] {
            assert!(sent.get(field).is_none(), "unexpected {field}");
        }
        let stored: (i32, String, i32, i32, bool) = sqlx::query_as(
            "SELECT requester_user_id,status,input_tokens,output_tokens,
                    NOT EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=c.id)
             FROM public.llm_calls c WHERE id=$1",
        )
        .bind(call)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(stored, (owner, "completed".into(), 12, 5, true));
    }
    assert_eq!(provider.sent.lock().unwrap().len(), 3);

    sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(provider_id)
        .execute(&pool)
        .await
        .unwrap();
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
    upstream_server.abort();
}
