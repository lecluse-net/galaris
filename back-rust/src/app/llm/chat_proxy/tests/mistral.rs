use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_mistral_external_chat_uses_the_admitted_provider_control_policy() {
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
    let (_, caller) = token(&pool, "mistral-proxy-controls", false).await;
    let provider = Provider {
        sent: Arc::new(Mutex::new(Vec::new())),
        finish_live: Arc::new(Semaphore::new(0)),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let mock = Router::new()
        .route("/v1/chat/completions", post(upstream))
        .with_state(provider.clone());
    let upstream_server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let suffix = Uuid::new_v4().simple().to_string();
    let configure = async |catalog_code: Option<&str>, label: &str| {
        let provider_id: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key)
             VALUES($1,$2,$3,'synthetic-chat-provider-key') RETURNING id",
        )
        .bind(format!("{label}-{suffix}"))
        .bind(catalog_code)
        .bind(&base_url)
        .fetch_one(&pool)
        .await
        .unwrap();
        let code = format!("{label}-{suffix}");
        sqlx::query(
            "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
             VALUES($1,$2,'mistral-small-latest',$2,'[\"chat\"]')",
        )
        .bind(provider_id)
        .bind(&code)
        .execute(&pool)
        .await
        .unwrap();
        (provider_id, code)
    };
    let (mistral_provider, mistral) = configure(Some("mistral"), "native-mistral").await;
    let (custom_provider, custom) = configure(None, "same-name-independent-custom").await;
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
    let send = |body: Value| client.post(&api).bearer_auth(&caller).json(&body);

    let controls = json!({
        "model":mistral, "stream":false, "messages":[{"role":"user","content":"Parité des contrôles"}],
        "max_tokens":40, "stop":["fin synthétique"], "presence_penalty":0.25, "frequency_penalty":-0.2,
        "seed":17,"user":"external-caller", "logprobs":true,"top_logprobs":3,"logit_bias":{"1":2},
        "parallel_tool_calls":true,"reasoning_effort":"medium",
    });
    let response = send(controls.clone()).send().await.unwrap();
    let status = response.status();
    let completion: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{completion}");
    assert_eq!(
        completion["choices"][0]["message"]["content"],
        "Bonjour à tous"
    );
    assert_eq!(completion["usage"]["total_tokens"], 17);
    let sent = provider.sent.lock().unwrap()[0].clone();
    assert_eq!(sent["model"], "mistral-small-latest");
    assert_eq!(sent["stop"], json!(["fin synthétique"]));
    assert_eq!(sent["presence_penalty"], 0.25);
    assert_eq!(sent["frequency_penalty"], -0.2);
    assert_eq!(sent["reasoning_effort"], "high");
    for field in [
        "seed",
        "random_seed",
        "user",
        "logprobs",
        "top_logprobs",
        "logit_bias",
        "parallel_tool_calls",
    ] {
        assert!(sent.get(field).is_none(), "unexpected {field}");
    }

    // The model's display name is not an entitlement to borrow Mistral's codec.
    let mut elsewhere = controls.clone();
    elsewhere["model"] = json!(custom);
    assert_eq!(
        send(elsewhere).send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(provider.sent.lock().unwrap().len(), 1);

    let mut invalid = controls;
    invalid["stop"] = json!({"role":"assistant"});
    assert_eq!(
        send(invalid).send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(provider.sent.lock().unwrap().len(), 1);

    sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=ANY($1)")
        .bind([mistral_provider, custom_provider])
        .execute(&pool)
        .await
        .unwrap();
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
    upstream_server.abort();
}
