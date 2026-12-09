use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_external_responses_returns_native_json_and_settles_visible_text_and_token_limits()
{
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
    let (owner_id, owner) = token(&pool, "openai-responses-owner", false).await;
    let (capped_id, capped) = token(&pool, "openai-responses-capped", false).await;
    sqlx::query("INSERT INTO public.llm_user_budgets(user_id,weekly_limit) VALUES($1,0)")
        .bind(capped_id)
        .execute(&pool)
        .await
        .unwrap();

    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
    let sent = Arc::new(Mutex::new(Vec::new()));
    let witness = sent.clone();
    let upstream = Router::new().route("/v1/responses", post(move |headers: HeaderMap, Json(body): Json<Value>| {
        let witness = witness.clone();
        async move {
            assert_eq!(headers[header::AUTHORIZATION], "Bearer synthetic-responses-key");
            assert_eq!(body["model"], "gpt-4.1-mini");
            assert_ne!(body["stream"], true, "nonstreaming callers use the provider JSON wire");
            assert_eq!(body["max_output_tokens"], 64);
            assert_eq!(body["store"], false);
            assert!(!body.to_string().contains("galaris_model_code"));
            let input = body["input"].to_string();
            witness.lock().unwrap().push(body);
            if input.contains("overload") {
                return (StatusCode::TOO_MANY_REQUESTS,
                    [(header::SET_COOKIE, "never-forward-cookie=synthetic-secret")],
                    Json(json!({"error":{"message":"never-forward-provider-response"}})),
                ).into_response();
            }
            let incomplete = input.contains("limited");
            let (id, status, text) = if incomplete {
                ("resp_synthetic_limit", "incomplete", "Texte partiel")
            } else {
                ("resp_synthetic_complete", "completed", "Réponse complète")
            };
            Json(json!({
                "id":id,"object":"response","created_at":101,"model":"gpt-4.1-mini","status":status,
                "error":null,"incomplete_details":incomplete.then_some(json!({"reason":"max_output_tokens"})),
                "output":[{"id":"msg_synthetic_response","type":"message","status":status,"role":"assistant",
                    "content":[{"type":"output_text","text":text,"annotations":[]}]}],
                "usage":{"input_tokens":12,"output_tokens":5,"total_tokens":17,
                    "input_tokens_details":{"cached_tokens":3},"output_tokens_details":{"reasoning_tokens":0}}
            })).into_response()
        }
    }));
    let upstream_server =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });
    let marker = Uuid::new_v4().simple().to_string();
    let model_code = format!("responses-model-{marker}");
    let profile = format!("responses-profile-{marker}");
    let selector = format!("{profile}/text/default");
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key)
         VALUES($1,'openai-api',$2,'synthetic-responses-key') RETURNING id",
    )
    .bind(format!("Synthetic Responses {marker}"))
    .bind(&endpoint)
    .fetch_one(&pool)
    .await
    .unwrap();
    let model_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
         VALUES($1,$2,'gpt-4.1-mini',$2,'[\"chat\"]') RETURNING id",
    )
    .bind(provider_id)
    .bind(&model_code)
    .fetch_one(&pool)
    .await
    .unwrap();
    let profile_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(label,code,text_standard_llm_id,created_at,updated_at)
         VALUES($1,$1,$2,now(),now()) RETURNING id",
    )
    .bind(&profile)
    .bind(model_id)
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
    let root = format!("http://{}/api", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let request = |surface: &str, body: Value| {
        client
            .post(format!("{root}/{surface}/openai/responses"))
            .json(&body)
    };
    let body = |model: &str, input: Value| {
        json!({
            "model":model, "input":input, "max_output_tokens":64, "stream":false,
        })
    };
    let denied = request("llm", body(&model_code, json!("capped")))
        .bearer_auth(&capped)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(denied.headers()["x-should-retry"], "false");
    let mut forged = body(&selector, json!("forged"));
    forged["galaris_work_id"] = json!(Uuid::new_v4());
    assert_eq!(
        request("profile", forged)
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert!(sent.lock().unwrap().is_empty());
    for (surface, target, input, status, id, finish, visible) in [
        (
            "llm",
            &model_code,
            json!("answer"),
            "completed",
            "resp_synthetic_complete",
            "stop",
            "Réponse complète",
        ),
        (
            "profile",
            &selector,
            json!([
                {"type":"message","role":"user","content":[{"type":"input_text","text":"Earlier question"}]},
                {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Earlier answer"}]},
                {"role":"user","content":"limited answer"},
            ]),
            "incomplete",
            "resp_synthetic_limit",
            "length",
            "Texte partiel",
        ),
    ] {
        let mut input = body(target, input);
        input["instructions"] = json!("Instruction native");
        let response = request(surface, input)
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap();
        let http = response.status();
        let call = response
            .headers()
            .get("x-galaris-llm-call-id")
            .and_then(|value| value.to_str().ok())
            .and_then(|id| Uuid::parse_str(id).ok());
        let wire: Value = response.json().await.unwrap();
        assert_eq!(http, StatusCode::OK, "{wire}");
        assert_eq!(wire["id"], id);
        assert_eq!(wire["object"], "response");
        assert_eq!(wire["status"], status);
        assert_eq!(wire["output"][0]["id"], "msg_synthetic_response");
        assert_eq!(wire["output"][0]["content"][0]["text"], visible);
        assert_eq!(wire["usage"]["total_tokens"], 17);
        let journal: (i32,i32,String,String,String,String,i32,i32,bool) = sqlx::query_as(
            "SELECT llm_id,requester_user_id,purpose,status,finish_reason,upstream_request_id,input_tokens,output_tokens,stream
             FROM public.llm_calls WHERE id=$1",
        ).bind(call.unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(
            journal,
            (
                model_id,
                owner_id,
                "api.openai.responses".into(),
                "completed".into(),
                finish.into(),
                id.into(),
                12,
                5,
                false
            )
        );
    }
    let error = request("llm", body(&model_code, json!("overload")))
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(error.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(!error.headers().contains_key(header::SET_COOKIE));
    assert!(
        !error
            .text()
            .await
            .unwrap()
            .contains("never-forward-provider-response")
    );
    assert_eq!(sent.lock().unwrap().len(), 3);

    sqlx::query("DELETE FROM public.llm_profiles WHERE id=$1")
        .bind(profile_id)
        .execute(&pool)
        .await
        .unwrap();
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
