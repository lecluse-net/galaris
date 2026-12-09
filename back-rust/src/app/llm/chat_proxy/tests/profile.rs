use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_openai_profile_catalog_selector_drives_only_the_authorized_text_tier() {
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
    let (owner_id, owner) = token(&pool, "openai-profile-owner", false).await;
    let (capped_id, capped) = token(&pool, "openai-profile-capped", false).await;
    let (denied_id, denied) = token(&pool, "openai-profile-denied", false).await;
    sqlx::query("INSERT INTO public.llm_user_budgets(user_id,weekly_limit) VALUES($1,0)")
        .bind(capped_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.role_privileges rp USING public.assignments a WHERE a.role_id=rp.role_id AND a.user_id=$1")
        .bind(denied_id).execute(&pool).await.unwrap();

    let provider = Provider {
        sent: Arc::new(Mutex::new(Vec::new())),
        finish_live: Arc::new(Semaphore::new(0)),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream_app = Router::new()
        .route("/v1/chat/completions", post(upstream))
        .with_state(provider.clone());
    let upstream_server =
        tokio::spawn(async move { axum::serve(listener, upstream_app).await.unwrap() });
    let marker = Uuid::new_v4().simple().to_string();
    let profile = format!("test-profile-{marker}");
    let selector = format!("{profile}/text/default");
    let model_code = format!("profile-selected-{marker}");
    let absent_profile = format!("absent-{marker}/text/default");
    let mut fixtures = Vec::<(i32, i32)>::new();
    for (id, catalog, model, key) in [
        (
            &model_code,
            Some("mistral"),
            "mistral-small-latest",
            "synthetic-chat-provider-key",
        ),
        (
            &absent_profile,
            None,
            "synthetic-distractor-model",
            "synthetic-distractor-key",
        ),
    ] {
        let provider_id: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key)
             VALUES($1,$2,$3,$4) RETURNING id",
        )
        .bind(format!("Synthetic profile provider {id}"))
        .bind(catalog)
        .bind(&endpoint)
        .bind(key)
        .fetch_one(&pool)
        .await
        .unwrap();
        let model_id: i32 = sqlx::query_scalar(
            "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
             VALUES($1,$2,$3,$3,'[\"chat\"]') RETURNING id",
        )
        .bind(provider_id)
        .bind(id)
        .bind(model)
        .fetch_one(&pool)
        .await
        .unwrap();
        fixtures.push((provider_id, model_id));
    }
    let (selected_provider, selected_model) = fixtures[0];
    let profile_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(label,code,text_standard_llm_id,text_standard_reasoning_effort,created_at,updated_at)
         VALUES($1,$1,$2,'high',now(),now()) RETURNING id",
    ).bind(&profile).bind(selected_model).fetch_one(&pool).await.unwrap();

    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let worker = tokio::spawn(worker::serve(pool.clone(), None, shutdown.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!(
        "http://{}/api/profile/openai",
        listener.local_addr().unwrap()
    );
    let app = routes()
        .merge(crate::app::llm::profile_admin::routes())
        .with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let body = |model: &str| {
        json!({
            "model":model, "max_tokens":32,"messages":[{"role":"user","content":"Use the selected text tier"}],
        })
    };
    let post_call = |body: Value| client.post(format!("{root}/chat/completions")).json(&body);
    let catalog = async || {
        client
            .get(format!("{root}/models"))
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let published = catalog().await;
    assert!(
        published["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == selector)
    );

    let unauthenticated = post_call(body(&selector)).send().await.unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        unauthenticated.headers()[header::WWW_AUTHENTICATE],
        "Bearer"
    );
    for (key, payload, expected) in [
        (&denied, body(&selector), StatusCode::FORBIDDEN),
        (&owner, body(&model_code), StatusCode::UNPROCESSABLE_ENTITY),
        (
            &owner,
            body(&format!("{profile}/Text/default")),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            &owner,
            body(&format!("{profile}/text/high")),
            StatusCode::NOT_FOUND,
        ),
        (&owner, body(&absent_profile), StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            post_call(payload)
                .bearer_auth(key)
                .send()
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    let mut override_model = body(&selector);
    override_model["galaris_llm_id"] = json!(fixtures[1].1);
    assert_eq!(
        post_call(override_model)
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post_call(body(&selector))
            .bearer_auth(&owner)
            .header("x-galaris-work-id", Uuid::new_v4().to_string())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let budget = post_call(body(&selector))
        .bearer_auth(&capped)
        .send()
        .await
        .unwrap();
    assert_eq!(budget.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(budget.headers()["x-should-retry"], "false");
    assert!(provider.sent.lock().unwrap().is_empty());

    let response = post_call(body(&selector))
        .bearer_auth(&owner)
        .header("x-galaris-reasoning-effort", "none")
        .send()
        .await
        .unwrap();
    let status = response.status();
    let call = response
        .headers()
        .get("x-galaris-llm-call-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok());
    let payload: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(
        payload["choices"][0]["message"]["content"],
        "Bonjour à tous"
    );
    assert_eq!(payload["usage"]["total_tokens"], 17);
    {
        let requests = provider.sent.lock().unwrap();
        assert_eq!(requests[0]["model"], "mistral-small-latest");
        assert_eq!(requests[0]["reasoning_effort"], "high");
    }
    let journal: (i32, i32, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT llm_id,requester_user_id,correlation_ref,reasoning_effort,api_token_label FROM public.llm_calls WHERE id=$1",
    ).bind(call.unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(
        journal,
        (
            selected_model,
            owner_id,
            Some(selector.clone()),
            Some("high".into()),
            Some("Synthetic inference test".into())
        )
    );

    sqlx::query("UPDATE public.llm_providers SET is_active=false WHERE id=$1")
        .bind(selected_provider)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        post_call(body(&selector))
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        !catalog().await["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == selector)
    );
    assert_eq!(provider.sent.lock().unwrap().len(), 1);

    sqlx::query("DELETE FROM public.llm_profiles WHERE id=$1")
        .bind(profile_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=ANY($1)")
        .bind(fixtures.iter().map(|f| f.0).collect::<Vec<_>>())
        .execute(&pool)
        .await
        .unwrap();
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
    upstream_server.abort();
}
