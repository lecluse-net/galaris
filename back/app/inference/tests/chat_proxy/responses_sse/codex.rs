use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;

use super::*;
use crate::{app::inference::rig::codex_test_endpoint::Fixture, core::crypto::Encryption};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_responses_sse_codex_uses_only_the_pinned_owned_oauth_account() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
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
    let (owner_id, owner) = token(&pool, "codex-native-sse-owner", false).await;
    let (_, outsider) = token(&pool, "codex-native-sse-outsider", false).await;
    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic OAuth SSE fixture passphrase"), false).unwrap(),
    );
    let account = "synthetic-native-sse-account";
    let claims = URL_SAFE_NO_PAD
        .encode(json!({"https://api.openai.com/auth":{"chatgpt_account_id":account}}).to_string());
    let access = format!("e30.{claims}.synthetic");
    let credentials = encryption.encrypt(
        &json!({"access_token":access,"expires_at":Utc::now().timestamp()+3600}).to_string(),
    );
    let suffix = Uuid::new_v4().simple().to_string();
    let model = format!("synthetic-codex-sse-{suffix}");
    let fast = format!("{model}:fast");
    let code = format!("codex-sse-{suffix}");
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,provider_type,base_url,api_key,user_id,subscription_acknowledged,oauth_credentials)
         VALUES($1,'openai-chatgpt','openai_chatgpt',$2,'synthetic-unused-key',$3,true,$4) RETURNING id",
    ).bind(format!("Synthetic OAuth SSE {suffix}")).bind(crate::bridge::openai::CHATGPT_PROFILE.base_url)
        .bind(owner_id).bind(credentials).fetch_one(&pool).await.unwrap();
    let result = AssertUnwindSafe(check_codex(
        &pool, provider, owner_id, &owner, &outsider, &code, &fast, &model, &access, encryption,
    ))
    .catch_unwind()
    .await;
    let cleanup = sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp(),oauth_credentials=NULL WHERE id=$1")
        .bind(provider).execute(&pool).await;
    if let Err(panic) = result {
        if let Err(error) = cleanup {
            tracing::error!(%error,"Unable to release Responses OAuth mock connection");
        }
        resume_unwind(panic);
    }
    cleanup.unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn check_codex(
    pool: &PgPool,
    provider: i32,
    owner_id: i32,
    owner: &str,
    outsider: &str,
    code: &str,
    fast: &str,
    model: &str,
    access: &str,
    encryption: Arc<Encryption>,
) {
    sqlx::query(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities,is_subscription)
         VALUES($1,$2,$3,$2,'[\"chat\"]',true)",
    ).bind(provider).bind(code).bind(fast).execute(pool).await.unwrap();
    let state = Arc::new(ProviderState {
        count: AtomicUsize::new(0),
        release: Semaphore::new(0),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _fixture = Fixture::loopback(
        fast,
        format!(
            "http://{}/backend-api/codex",
            listener.local_addr().unwrap()
        ),
    );
    let expected_key = format!("Bearer {access}");
    let native_model = model.to_owned();
    let witnessed = state.clone();
    let app = Router::new().route(
        "/backend-api/codex/responses",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let (expected_key, native_model, witnessed) = (
                expected_key.clone(),
                native_model.clone(),
                witnessed.clone(),
            );
            async move {
                assert_eq!(
                    headers[header::AUTHORIZATION].to_str().unwrap(),
                    expected_key
                );
                assert_eq!(
                    headers["chatgpt-account-id"],
                    "synthetic-native-sse-account"
                );
                assert_eq!(headers["originator"], "codex_cli_rs");
                assert_eq!(body["model"], native_model);
                assert_eq!(body["service_tier"], "priority");
                assert_eq!(body["stream"], true);
                assert_eq!(body["store"], false);
                if body["input"].to_string().contains("proposal") {
                    assert_eq!(body["tools"][0]["name"], "team_list");
                    assert_eq!(body["tools"][0]["type"], "function");
                }
                if body["input"].to_string().contains("complete") {
                    assert_eq!(body["reasoning"]["summary"], "auto");
                    assert!(
                        body["include"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|entry| entry == "reasoning.encrypted_content")
                    );
                }
                for unsupported in ["max_output_tokens", "temperature", "top_p"] {
                    assert!(
                        body.get(unsupported).is_none(),
                        "unexpected Codex control {unsupported}"
                    );
                }
                respond_fixture(witnessed, body, native_model)
            }
        }),
    );
    let upstream = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let shutdown = CancellationToken::new();
    let api = AppState {
        pool: pool.clone(),
        encryption: Some(encryption.clone()),
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption),
        shutdown.clone(),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!(
        "http://{}/api/llm/openai/responses",
        listener.local_addr().unwrap()
    );
    let app = crate::app::inference::inference_router::routes().with_state(api);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let request = |token: &str| {
        client.post(&root).bearer_auth(token).json(&json!({
        "model":code,"input":"complete","max_output_tokens":64,"temperature":0.7,"top_p":0.9,"stream":true,
        "reasoning":{"summary":"auto"},"include":["reasoning.encrypted_content"],
    })).send()
    };

    assert_eq!(
        request(outsider).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(state.count.load(Ordering::SeqCst), 0);
    let mut response = request(owner).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let call = Uuid::parse_str(
        response.headers()["x-galaris-llm-call-id"]
            .to_str()
            .unwrap(),
    )
    .unwrap();
    let mut buffer = vec![];
    let (kind, created) = event(&mut response, &mut buffer).await.unwrap();
    assert_eq!(kind, "response.created");
    assert_eq!(created["response"]["id"], "resp_native_complete");
    assert_eq!(created["response"]["model"], model);
    state.release.add_permits(1);
    let mut terminal = None;
    while let Some((kind, value)) = event(&mut response, &mut buffer).await {
        if kind == "response.completed" {
            assert!(terminal.replace(value).is_none());
        } else {
            assert_ne!(kind, "error");
        }
    }
    let terminal = terminal.unwrap();
    assert_eq!(terminal["response"]["id"], created["response"]["id"]);
    assert_eq!(
        terminal["response"]["output"][0]["id"],
        "msg_native_complete"
    );
    let row:(i32,bool,bool,f64,String,String,i32,i32) = sqlx::query_as(
        "SELECT requester_user_id,is_subscription,stream,cost::double precision,status,upstream_request_id,input_tokens,output_tokens
         FROM public.llm_calls WHERE id=$1",
    ).bind(call).fetch_one(pool).await.unwrap();
    assert_eq!(
        row,
        (
            owner_id,
            true,
            true,
            0.0,
            "completed".into(),
            "resp_native_complete".into(),
            13,
            6
        )
    );
    // The subscription supplies the transport, while execution of client
    // functions remains entirely outside the service.
    for (actor, case) in [
        (outsider, "proposal"),
        (owner, "proposal"),
        (owner, "unoffered"),
    ] {
        let mut response = client
            .post(&root)
            .bearer_auth(actor)
            .json(&json!({
                "model":code,"input":case,"stream":true,
                "tools":[{"type":"function","name":"team_list","strict":true,
                    "parameters":{"type":"object","properties":{},"additionalProperties":false}}]
            }))
            .send()
            .await
            .unwrap();
        if actor == outsider {
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(state.count.load(Ordering::SeqCst), 1);
            continue;
        }
        assert_eq!(response.status(), StatusCode::OK);
        let mut buffer = vec![];
        let mut terminal = None;
        while let Some((kind, value)) = event(&mut response, &mut buffer).await {
            assert!(!value.to_string().contains("contact_create"));
            if kind == "response.completed" || kind == "error" {
                assert!(terminal.replace((kind, value)).is_none());
            }
        }
        let (kind, frame) = terminal.unwrap();
        if case == "proposal" {
            assert_eq!(kind, "response.completed");
            let proposal = &frame["response"]["output"][0];
            assert_eq!(proposal["type"], "function_call");
            assert_eq!(proposal["name"], "team_list");
            assert_eq!(proposal["call_id"], "call_synthetic");
        } else {
            assert_eq!(kind, "error");
        }
    }
    let response = client
        .post(root.replace("/responses", "/chat/completions"))
        .bearer_auth(owner)
        .json(&json!({
            "model":code,"messages":[{"role":"user","content":"proposal"}],
            "tools":[{"type":"function","function":{"name":"team_list","strict":true,
                "parameters":{"type":"object","properties":{},"additionalProperties":false}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
    let proposal = &body["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(proposal["function"]["name"], "team_list");
    assert_eq!(proposal["id"], "call_synthetic");
    // The catalogue model outlives its original provider card. Reassigning it
    // to a retired template must still select the requester's own connection.
    let template: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,provider_type,base_url,is_active)
         VALUES($1,'openai-chatgpt','openai_chatgpt',$2,false) RETURNING id",
    )
    .bind(format!("Synthetic retired template {code}"))
    .bind(crate::bridge::openai::CHATGPT_PROFILE.base_url)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE llms SET llm_provider_id=$1 WHERE code=$2")
        .bind(template)
        .bind(code)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        request(outsider).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    state.release.add_permits(1);
    let reassigned = request(owner).await.unwrap();
    assert_eq!(reassigned.status(), StatusCode::OK);
    let call = Uuid::parse_str(
        reassigned.headers()["x-galaris-llm-call-id"]
            .to_str()
            .unwrap(),
    )
    .unwrap();
    assert!(
        reassigned
            .text()
            .await
            .unwrap()
            .contains("response.completed")
    );
    let own: bool = sqlx::query_scalar(
        "SELECT c.provider_name=p.name FROM llm_calls c, llm_providers p WHERE c.id=$1 AND p.id=$2",
    )
    .bind(call)
    .bind(provider)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(own);
    sqlx::query("UPDATE public.llm_providers SET subscription_acknowledged=false WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        request(owner).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(state.count.load(Ordering::SeqCst), 5);
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
    upstream.abort();
}
