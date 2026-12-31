use futures_util::FutureExt;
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
    let (caller_id, caller) = token(&pool, "openai-wire-caller", false).await;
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
        .route("/v1/embeddings",post(|Json(input):Json<Value>|async move{
            let vectors:Vec<_>=input["input"].as_array().unwrap().iter().enumerate().map(|(index,text)|{
                let matched=index==0 || text.as_str().unwrap().contains("Aurora 8731");
                json!({"index":index,"embedding":if matched{[1.0,0.0]}else{[-1.0,0.0]}})
            }).collect();
            Json(json!({"data":vectors,"model":"synthetic-vector","usage":{"prompt_tokens":8,"total_tokens":8}}))
        }))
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
         VALUES($1,'openai-chatgpt','openai_chatgpt',$2,$3,true,'synthetic-not-an-oauth-session') RETURNING id",
    ).bind(format!("wire-codex-{suffix}")).bind(crate::bridge::openai::CHATGPT_PROFILE.base_url).bind(subscription_owner)
        .fetch_one(&pool).await.unwrap();
    let codex_code = format!("wire-codex-{suffix}");
    sqlx::query(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities,is_subscription)
         VALUES($1,$2,'gpt-5.3-codex',$2,'[\"chat\"]',true)",
    ).bind(codex).bind(&codex_code).execute(&pool).await.unwrap();

    let shutdown = CancellationToken::new();
    let key = Arc::new(
        crate::core::crypto::Encryption::from_master_key(
            Some("synthetic legacy master passphrase 01"),
            false,
        )
        .unwrap(),
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let worker = tokio::spawn(worker::serve(pool.clone(), Some(key), shutdown.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!(
        "http://{}/api/llm/openai/chat/completions",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes()
                .merge(crate::app::inference::embedded_anthropic::routes())
                .with_state(state),
        )
        .await
        .unwrap()
    });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let generate = async |code: &str| {
        // JSON framing must not consume the model's context or impose a proxy quota.
        let payload = json!({
            "model":code,"messages":[{"role":"user","content":"Legacy API routes to Chat"}],"max_tokens":64,
        });
        let body = format!("{}{}", " ".repeat(2 * 1024 * 1024), payload);
        client
            .post(&api)
            .bearer_auth(&caller)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap()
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
    let png = crate::app::messenger::native_resources::image_fixture::PNG;
    let url = format!("data:image/png;base64,{png}");
    let vision = async |url: &str| {
        client
            .post(&api)
            .bearer_auth(&caller)
            .json(&json!({
                "model":fixtures[0].1,"messages":[{"role":"user","content":[
                    {"type":"text","text":"Légende 🖼"},
                    {"type":"image_url","image_url":{"url":url}},
                    {"type":"text","text":"Describe the synthetic pixel"}
                ]}],"max_tokens":64
            }))
            .send()
            .await
            .unwrap()
    };
    sqlx::query("UPDATE public.llms SET input_image=false WHERE code=$1")
        .bind(&fixtures[0].1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        vision(&url).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    sqlx::query("UPDATE public.llms SET input_image=true WHERE code=$1")
        .bind(&fixtures[0].1)
        .execute(&pool)
        .await
        .unwrap();
    for invalid in [
        "https://example.invalid/never-fetch",
        "data:image/png;base64,Zm9v",
    ] {
        assert_eq!(
            vision(invalid).await.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let admitted = vision(&url).await;
    assert_eq!(admitted.status(), StatusCode::OK);
    let id: Uuid = admitted.headers()["x-galaris-inference-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    {
        let sent = provider.sent.lock().unwrap();
        assert_eq!(sent.len(), fixtures.len() + 1);
        let body = sent.last().unwrap()["messages"].to_string();
        let position = body.find(png).unwrap();
        assert!(body.find("Légende 🖼").unwrap() < position);
        assert!(position < body.find("Describe the synthetic pixel").unwrap());
    }
    let (request,authority,events):(Value,Value,Value)=sqlx::query_as(
        "SELECT request,authority,(SELECT jsonb_agg(payload) FROM public.llm_call_events WHERE inference_id=$1)
         FROM public.llm_inferences WHERE id=$1")
        .bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(request["api_request"]["inline_image"], true);
    let sealed = authority["sealed_proxy_image"].as_str().unwrap();
    assert!(sealed.starts_with("run-blob-v1:"));
    assert!(!request.to_string().contains("Describe the synthetic pixel"));
    assert!(!sealed.contains(png) && !events.is_null());
    for public in [request, events] {
        let text = public.to_string();
        assert!(!text.contains(png) && !text.contains(sealed));
    }
    let mixed = json!({"model":fixtures[0].1,"messages":[{"role":"user","content":[
        {"type":"text","text":"Read both documents and the image"},
        {"type":"file","file":{"filename":"[source].log","file_data":"data:text/plain;base64,YWxwaGE="}},
        {"type":"image_url","image_url":{"url":url}},
        {"type":"file","file":{"filename":"notes","file_data":"data:text/plain;base64,YmV0YQ=="}}
    ]}]});
    let mixed = client
        .post(&api)
        .bearer_auth(&caller)
        .json(&mixed)
        .send()
        .await
        .unwrap();
    assert_eq!(mixed.status(), StatusCode::OK);
    assert_eq!(mixed.headers()["x-galaris-document-pages"], "2");
    {
        let sent = provider.sent.lock().unwrap();
        let body = sent.last().unwrap()["messages"].to_string();
        let position = body.find(png).unwrap();
        assert!(body.find("alpha").unwrap() < position);
        assert!(position < body.find("beta").unwrap());
    }
    let messages = api.replace("/openai/chat/completions", "/anthropic/v1/messages");
    let payload = json!({"model":fixtures[0].1,"max_tokens":64,"messages":[{"role":"user","content":[
        {"type":"image","source":{"type":"base64","media_type":"image/png","data":png}},
        {"type":"text","text":"Test"}
    ]}]});
    let count = client
        .post(format!("{messages}/count_tokens"))
        .header("x-api-key", &caller)
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(count.status(), StatusCode::OK);
    assert_eq!(count.json::<Value>().await.unwrap()["input_tokens"], 308);
    let response = client
        .post(&messages)
        .bearer_auth(&caller)
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap()["content"][0]["text"],
        "Bonjour à tous"
    );
    {
        let sent = provider.sent.lock().unwrap();
        assert_eq!(sent.len(), fixtures.len() + 3);
        let body = sent.last().unwrap()["messages"].to_string();
        assert!(body.find(png).unwrap() < body.find("Test").unwrap());
    }

    let pdf = "JVBERi0xLjQKJSVFT0YK";
    let payload = json!({"model":fixtures[0].1,"max_tokens":64,"messages":[{"role":"user","content":[
        {"type":"text","text":"Test"},
        {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":pdf}},
        {"type":"text","text":"Next"}
    ]}]});
    let count = client
        .post(format!("{messages}/count_tokens"))
        .bearer_auth(&caller)
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(count.json::<Value>().await.unwrap()["input_tokens"], 4105);
    let send_pdf = || {
        client
            .post(&messages)
            .bearer_auth(&caller)
            .json(&payload)
            .send()
    };
    assert_eq!(send_pdf().await.unwrap().status(), StatusCode::BAD_REQUEST);
    sqlx::query("UPDATE public.llms SET input_image=false,input_file=true WHERE code=$1")
        .bind(&fixtures[0].1)
        .execute(&pool)
        .await
        .unwrap();
    let received = send_pdf().await.unwrap();
    assert_eq!(received.status(), StatusCode::OK);
    let id: Uuid = received.headers()["x-galaris-inference-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let raw: Value = sqlx::query_scalar("SELECT request FROM public.llm_inferences WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(raw["api_request"]["inline_pdf"], true);
    assert!(!raw.to_string().contains(pdf));
    {
        let sent = provider.sent.lock().unwrap();
        assert_eq!(sent.len(), fixtures.len() + 4);
        let body = sent.last().unwrap()["messages"].to_string();
        let offset = body.find(pdf).unwrap();
        assert!(body.find("Test").unwrap() < offset && offset < body.find("Next").unwrap());
    }
    let mut mixed = payload.clone();
    mixed["messages"][0]["content"]
        .as_array_mut()
        .unwrap()
        .insert(
            0,
            json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":png}}),
        );
    let send_mixed = || {
        client
            .post(&messages)
            .bearer_auth(&caller)
            .json(&mixed)
            .send()
    };
    assert_eq!(
        send_mixed().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    sqlx::query("UPDATE public.llms SET input_image=true WHERE code=$1")
        .bind(&fixtures[0].1)
        .execute(&pool)
        .await
        .unwrap();
    let received = send_mixed().await.unwrap();
    assert_eq!(received.status(), StatusCode::OK);
    let id: Uuid = received.headers()["x-galaris-inference-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let raw: Value = sqlx::query_scalar("SELECT request FROM public.llm_inferences WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(raw["api_request"]["inline_pdf"], true);
    assert_eq!(raw["api_request"]["inline_image"], true);
    assert!(!raw.to_string().contains(pdf) && !raw.to_string().contains(png));
    {
        let sent = provider.sent.lock().unwrap();
        assert_eq!(sent.len(), fixtures.len() + 5);
        let body = sent.last().unwrap()["messages"].to_string();
        assert!(body.find(png).unwrap() < body.find("Test").unwrap());
        assert!(body.find("Test").unwrap() < body.find(pdf).unwrap());
        assert!(body.find(pdf).unwrap() < body.find("Next").unwrap());
    }
    let journal = std::panic::AssertUnwindSafe(async {
        check_journal(&pool, &client, &api, &caller, &fixtures[0].1).await;
        check_text_document(
            &pool,
            &client,
            &api,
            &caller,
            &fixtures[0].1,
            &provider,
            caller_id,
        )
        .await;
    })
    .catch_unwind()
    .await;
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
    if let Err(failure) = journal {
        std::panic::resume_unwind(failure);
    }
}

async fn check_text_document(
    pool: &PgPool,
    client: &reqwest::Client,
    api: &str,
    caller: &str,
    model: &str,
    provider: &Provider,
    caller_id: i32,
) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let text = format!(
        "PRIVATE-HEAD {}\nRésolution écarlate. Étape Aurora 8731",
        "Échantillon neutre. ".repeat(1100)
    );
    let data = STANDARD.encode(text.as_bytes());
    let payload = json!({
        "model":model, "max_tokens":400,
        "messages":[{"role":"user","content":[
            {"type":"text","text":"Quelle resolution ecarlate ?"},
            {"type":"file","file":{"filename":"report.txt","file_data":format!("data:text/plain;base64,{data}")}}
        ]}]
    });
    let calls = provider.sent.lock().unwrap().len();
    for (limit, mode) in [(400, "prepared"), (3200, "rag"), (48000, "prepared")] {
        sqlx::query("UPDATE public.llms SET context_length=$2, input_file=false, input_image=false WHERE code=$1")
            .bind(model).bind(limit).execute(pool).await.unwrap();
        let response = client
            .post(api)
            .bearer_auth(caller)
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-galaris-document-mode"], mode);
        let id: Uuid = response.headers()["x-galaris-inference-id"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let stored: String =
            sqlx::query_scalar("SELECT request::text FROM public.llm_inferences WHERE id=$1")
                .bind(id)
                .fetch_one(pool)
                .await
                .unwrap();
        assert!(!stored.contains("Aurora") && !stored.contains(&data));
        let sent = provider.sent.lock().unwrap().last().unwrap()["messages"].to_string();
        assert!(sent.contains("Aurora 8731"));
        assert_eq!(sent.contains("PRIVATE-HEAD"), mode == "prepared");
        assert_eq!(sent.contains("physical page 1; chars"), mode == "rag");
        assert!(!sent.contains("base64,"));
    }
    assert_eq!(provider.sent.lock().unwrap().len(), calls + 3);
    let vector:i32=sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,
         primary_capability,service_capabilities,cost_per_input_token,cost_per_output_token)
         SELECT llm_provider_id,$2,'synthetic-vector','Synthetic vector','embedding','[\"embedding\"]',2000,0
         FROM public.llms WHERE code=$1 RETURNING id"
    ).bind(model).bind(format!("vector-{model}")).fetch_one(pool).await.unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,vector_llm_id)
         VALUES($1,'Vector fixture',now(),now(),$2) RETURNING id",
    )
    .bind(format!("vector-{model}"))
    .bind(vector)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.params(name,value) VALUES('llm_profile_id',$1) ON CONFLICT(name) DO UPDATE SET value=$1")
        .bind(profile.to_string()).execute(pool).await.unwrap();
    sqlx::query("UPDATE public.llms SET context_length=3200 WHERE code=$1")
        .bind(model)
        .execute(pool)
        .await
        .unwrap();
    let mut semantic = payload;
    semantic["messages"][0]["content"][0]["text"] = json!("décision carmin");
    let result = client
        .post(api)
        .bearer_auth(caller)
        .json(&semantic)
        .send()
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    let call: Uuid = result.headers()["x-galaris-document-embedding-call-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let paid:(i32,i32,i32,f64,bool)=sqlx::query_as(
        "SELECT requester_user_id,llm_id,total_tokens,cost,
         NOT EXISTS(SELECT FROM public.llm_provider_permits WHERE call_id=c.id)
         FROM public.llm_calls c WHERE id=$1 AND status='completed' AND purpose='profile.embedding'"
    ).bind(call).fetch_one(pool).await.unwrap();
    assert_eq!(paid, (caller_id, vector, 8, 0.016, true));
    let trace: String = sqlx::query_scalar(
        "SELECT payload::text FROM public.llm_call_events WHERE call_id=$1 AND sequence=1",
    )
    .bind(call)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        trace.contains("document_retrieval")
            && !trace.contains("PRIVATE-HEAD")
            && !trace.contains("Aurora")
    );
    let generation: Uuid = result.headers()["x-galaris-inference-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let restored = crate::app::inference::store::InferenceStore::new(pool.clone())
        .read(generation)
        .await
        .unwrap();
    assert_eq!(restored.request["api_request"]["document_embedding_call"], json!(call));
    let sent = provider.sent.lock().unwrap().last().unwrap()["messages"].to_string();
    assert!(
        sent.contains("hybrid") && sent.contains("Aurora 8731") && !sent.contains("PRIVATE-HEAD")
    );
    sqlx::query("UPDATE public.llm_user_budgets SET monthly_limit=0 WHERE user_id=$1")
        .bind(caller_id)
        .execute(pool)
        .await
        .unwrap();
    let denied = client
        .post(api)
        .bearer_auth(caller)
        .json(&semantic)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::TOO_MANY_REQUESTS);
    let paid_calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE llm_id=$1")
            .bind(vector)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(paid_calls, 1);
    assert_eq!(provider.sent.lock().unwrap().len(), calls + 4);
}

async fn check_journal(
    pool: &PgPool,
    client: &reqwest::Client,
    api: &str,
    caller: &str,
    model: &str,
) {
    for (prompt, expected) in [
        ("journal-burst", "é".repeat(32)),
        ("journal-unicode", format!("x{}", "é".repeat(160_000))),
    ] {
        let response = client
            .post(api)
            .bearer_auth(caller)
            .json(&json!({
                "model":model,"stream":true,"messages":[{"role":"user","content":prompt}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let id: Uuid = response.headers()["x-galaris-inference-id"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let bytes = response.bytes().await.unwrap();
        let frames: Vec<_> = std::str::from_utf8(&bytes)
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .collect();
        assert_eq!(frames.last(), Some(&"[DONE]"));
        let chunks: Vec<Value> = frames[..frames.len() - 1]
            .iter()
            .map(|frame| serde_json::from_str(frame).unwrap())
            .collect();
        let text: String = chunks
            .iter()
            .filter_map(|chunk| chunk["choices"][0]["delta"]["content"].as_str())
            .collect();
        assert_eq!(text.len(), expected.len());
        assert!(text == expected);
        // The SQL journal only carries compact receipts. Read the actual
        // transcript after the HTTP producer has disconnected.
        let (attempt, compact): (Uuid, bool) = sqlx::query_as(
            "SELECT a.id, a.result ? 'run_file' AND NOT EXISTS (
               SELECT FROM public.llm_call_events WHERE inference_id=$1 AND payload->>'kind'='message'
             ) FROM public.llm_inference_attempts a WHERE a.inference_id=$1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(compact);
        let store = crate::app::inference::store::InferenceStore::new(pool.clone());
        let mut saved = String::new();
        let mut cursor = 0;
        let mut ended = false;
        loop {
            let page = store.read_events(id, attempt, cursor, 2).await.unwrap();
            if page.events.is_empty() {
                break;
            }
            for event in page.events {
                assert!(!ended);
                assert_eq!(event.sequence, cursor + 1);
                cursor = event.sequence;
                match event.data {
                    crate::app::inference::store::EventData::Message { message, .. } => {
                        let text = message["content"].as_str().unwrap();
                        assert!(text.len() <= 65_536);
                        saved.push_str(text);
                    }
                    crate::app::inference::store::EventData::Result { result } => {
                        assert_eq!(result["success"], true);
                        ended = true;
                    }
                }
            }
        }
        assert!(ended && saved == expected);
    }
}
