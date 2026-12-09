use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_external_chat_uses_chat_wire_for_api_keys_without_loosening_codex() {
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
    let (_, caller) = token(&pool, "openai-wire-caller", false).await;
    let (subscription_owner, _) = token(&pool, "openai-wire-subscription-owner", false).await;
    let provider = Provider {
        sent: Arc::new(Mutex::new(Vec::new())),
        finish_live: Arc::new(Semaphore::new(0)),
    };
    let unexpected = Arc::new(AtomicUsize::new(0));
    let wrong = unexpected.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mock = Router::new()
        .route("/v1/chat/completions", post(upstream))
        .route("/openai/v1/chat/completions", post(upstream))
        .fallback(move || {
            let wrong = wrong.clone();
            async move {
                wrong.fetch_add(1, Ordering::Relaxed);
                StatusCode::METHOD_NOT_ALLOWED
            }
        })
        .with_state(provider.clone());
    let upstream_server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let suffix = Uuid::new_v4().simple().to_string();
    let mut fixtures = Vec::new();
    for (profile, endpoint, model) in [
        ("openai-api", format!("{origin}/v1"), "gpt-4.1-mini"),
        ("groq", format!("{origin}/openai/v1"), "openai/gpt-oss-20b"),
        ("perplexity", origin.clone(), "sonar-pro"),
        ("anthropic-api", format!("{origin}/v1"), "claude-sonnet-4-6"),
    ] {
        let provider_id: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key)
             VALUES($1,$2,$3,'synthetic-chat-provider-key') RETURNING id",
        )
        .bind(format!("wire-{profile}-{suffix}"))
        .bind(profile)
        .bind(endpoint)
        .fetch_one(&pool)
        .await
        .unwrap();
        let code = format!("wire-{profile}-{suffix}");
        sqlx::query(
            "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
             VALUES($1,$2,$3,$2,'[\"chat\"]')",
        )
        .bind(provider_id)
        .bind(&code)
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
        fixtures.push((provider_id, code, model));
    }
    let codex: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,provider_type,base_url,user_id,subscription_acknowledged,oauth_credentials)
         VALUES($1,'openai-codex','openai_codex',$2,$3,true,'synthetic-not-an-oauth-session') RETURNING id",
    ).bind(format!("wire-codex-{suffix}")).bind(crate::bridge::openai::CODEX_PROFILE.base_url).bind(subscription_owner)
        .fetch_one(&pool).await.unwrap();
    let codex_code = format!("wire-codex-{suffix}");
    sqlx::query(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities,is_subscription)
         VALUES($1,$2,'gpt-5.3-codex',$2,'[\"chat\"]',true)",
    ).bind(codex).bind(&codex_code).execute(&pool).await.unwrap();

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
    let generate = async |code: &str| {
        client.post(&api).bearer_auth(&caller).json(&json!({
        "model":code,"messages":[{"role":"user","content":"Legacy API routes to Chat"}],"max_tokens":64,
    })).send().await.unwrap()
    };
    for (_, code, model) in &fixtures {
        let response = generate(code).await;
        let status = response.status();
        let body: Value = response.json().await.unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "{code} must reach Chat directly: {body}"
        );
        assert_eq!(body["model"], *model);
        assert_eq!(body["choices"][0]["message"]["content"], "Bonjour à tous");
    }
    let response = generate(&codex_code).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!response.headers().contains_key("x-galaris-inference-id"));
    assert_eq!(unexpected.load(Ordering::Relaxed), 0);
    assert_eq!(provider.sent.lock().unwrap().len(), fixtures.len());
    let mut providers: Vec<i32> = fixtures.into_iter().map(|fixture| fixture.0).collect();
    providers.push(codex);
    sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=ANY($1)")
        .bind(providers)
        .execute(&pool)
        .await
        .unwrap();
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
    upstream_server.abort();
}
