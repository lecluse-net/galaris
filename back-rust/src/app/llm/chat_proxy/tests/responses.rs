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
            if input.contains("propose-function") && !input.contains("function_call_output"){
                let name=if input.contains("unoffered"){"contact_create"}else{"team_list"};
                return Json(json!({
                    "id":"resp_function","object":"response","created_at":101,"model":"gpt-4.1-mini",
                    "status":"completed","error":null,
                    "output":[{"type":"function_call","status":"completed","id":"fc_test",
                        "name":name,"arguments":"{}","call_id":"call_synthetic"}],
                    "usage":{"input_tokens":13,"output_tokens":5,"total_tokens":18}
                })).into_response();
            }
            if input.contains("overload") {
                return (StatusCode::TOO_MANY_REQUESTS,
                    [(header::SET_COOKIE, "never-forward-cookie=synthetic-secret")],
                    Json(json!({"error":{"message":"never-forward-provider-response"}})),
                ).into_response();
            }
            let incomplete = input.contains("limited");
            let (id, status, text) = if incomplete {
                ("resp_synthetic_limit", "incomplete", "Texte partiel")
            } else if input.contains("typed-json"){
                ("resp_synthetic_typed","completed",r#"{"value":12}"#)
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
    let key = Arc::new(
        crate::core::params::crypto::Encryption::from_master_key(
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
    let png = crate::app::messenger::native_resources::image_fixture::PNG;
    sqlx::query("UPDATE public.llms SET input_image=true WHERE id=$1")
        .bind(model_id)
        .execute(&pool)
        .await
        .unwrap();
    let response = request(
        "llm",
        body(
            &model_code,
            json!([{"role":"user","content":[
                {"type":"input_text","text":"Describe the pixel"},
                {"type":"input_image","image_url":format!("data:image/png;base64,{png}")},
                {"type":"input_text","text":"et celui-ci 🖼"},
                {"type":"input_image","image_url":format!("data:image/png;base64,{png}")}
            ]}]),
        ),
    )
    .bearer_auth(&owner)
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap()["id"],
        "resp_synthetic_complete"
    );
    let input = sent.lock().unwrap()[3]["input"].to_string();
    let (left, right) = input.split_once("et celui-ci 🖼").unwrap();
    assert!(left.contains(png) && right.contains(png));
    let mut offer = body(&model_code, json!("propose-function"));
    offer["tools"] = json!([{"type":"function","name":"team_list","strict":true,"description":"Synthetic directory",
        "parameters":{"type":"object","properties":{},"additionalProperties":false}}]);
    offer["tool_choice"] = json!({"type":"function","name":"team_list"});
    offer["parallel_tool_calls"] = json!(false);
    offer["text"] = json!({"format":{"type":"json_schema","name":"number","strict":true,
        "schema":{"type":"object","properties":{"value":{"type":"integer"}},"required":["value"],"additionalProperties":false}}});
    let answer = request("llm", offer.clone())
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let result = answer.json::<Value>().await.unwrap();
    assert_eq!(result["output"][0]["call_id"], "call_synthetic");
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent[4]["tools"][0]["name"], "team_list");
        assert_eq!(sent[4]["tool_choice"]["name"], "team_list");
        assert_eq!(sent[4]["parallel_tool_calls"], false);
    }
    let mut follow = body(
        &model_code,
        json!([
            {"role":"user","content":"propose-function"},result["output"][0],
            {"type":"function_call_output","call_id":"call_synthetic","output":"Synthetic directory"}
        ]),
    );
    let answer = request("llm", follow.clone())
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    {
        let sent = sent.lock().unwrap();
        let items = sent[5]["input"].as_array().unwrap();
        assert_eq!(items[items.len() - 2]["type"], "function_call");
        assert_eq!(
            items[items.len() - 2]["call_id"],
            items.last().unwrap()["call_id"]
        );
        assert_eq!(items.last().unwrap()["type"], "function_call_output");
        assert_eq!(items.last().unwrap()["output"], "Synthetic directory");
    }
    let previous = answer.json::<Value>().await.unwrap();
    follow["input"].as_array_mut().unwrap().extend([
        previous["output"][0].clone(),
        json!({"role":"user","content":"Next question"}),
    ]);
    let next = request("llm", follow.clone())
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(next.status(), StatusCode::OK);
    {
        let sent = sent.lock().unwrap();
        let input = sent.last().unwrap()["input"].to_string();
        assert!(
            input.find("Synthetic directory").unwrap() < input.find("Réponse complète").unwrap()
        );
        assert!(input.find("Réponse complète").unwrap() < input.find("Next question").unwrap());
        assert!(!input.contains(previous["output"][0]["id"].as_str().unwrap()));
    }
    // Continue after a compacted transcript, including a provider reasoning
    // item before the client function. No server-side lookup is permitted.
    let opaque = json!({"type":"compaction","id":"cmp_local","encrypted_content":"opaque-compact"});
    let reasoning = json!({"type":"reasoning","id":"rs_local","summary":[],
        "status":"completed","encrypted_content":"opaque-reasoning"});
    follow["input"].as_array_mut().unwrap().insert(0, opaque);
    follow["input"].as_array_mut().unwrap().insert(2, reasoning);
    let before = sent.lock().unwrap().len();
    for rejected in [
        json!({"type":"reasoning","id":"rs_remote","summary":[]}),
        json!({"type":"compaction","encrypted_content":"x","url":"https://invalid.example"}),
        json!({"type":"item_reference","id":"rs_remote"}),
    ] {
        let mut malformed = follow.clone();
        malformed["input"][2] = rejected;
        let denied = request("llm", malformed)
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(sent.lock().unwrap().len(), before);
    let continued = request("llm", follow)
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(continued.status(), StatusCode::OK);
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), before + 1);
        let items = sent.last().unwrap()["input"].as_array().unwrap();
        assert_eq!(items[0]["encrypted_content"], "opaque-compact");
        assert_eq!(items[2]["encrypted_content"], "opaque-reasoning");
        assert_eq!(items[3]["call_id"], "call_synthetic");
        assert_eq!(items[4]["output"], "Synthetic directory");
        assert!(!items.iter().any(|item| item.get("id").is_some()));
    }
    offer["input"] = json!("propose-function unoffered");
    let refused = request("llm", offer)
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
    assert!(!refused.text().await.unwrap().contains("contact_create"));
    let mut invalid = body(&model_code, json!("propose-function"));
    invalid["tools"] = json!([{"type":"function","name":"team_list","strict":true,
        "parameters":{"type":"object","properties":{"label":{"type":"string"}},"required":["label"],"additionalProperties":false}}]);
    let refused = request("llm", invalid)
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
    assert!(!refused.text().await.unwrap().contains("call_synthetic"));
    let mut typed = body(&model_code, json!("typed-json"));
    typed["include"] = json!(["reasoning.encrypted_content"]);
    typed["tools"] = json!([{"type":"function","name":"team_list","strict":true,
        "parameters":{"type":"object","properties":{},"additionalProperties":false}}]);
    typed["text"] = json!({"verbosity":"low","format":{"type":"json_schema","name":"number","strict":true,
        "schema":{"type":"object","properties":{"value":{"type":"integer"}},"required":["value"],"additionalProperties":false}}});
    let result = request("llm", typed)
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    assert_eq!(
        result.json::<Value>().await.unwrap()["output"][0]["content"][0]["text"],
        r#"{"value":12}"#
    );
    assert_eq!(
        sent.lock().unwrap().last().unwrap()["text"]["format"]["name"],
        "number"
    );
    {
        let sent = sent.lock().unwrap();
        let last = sent.last().unwrap();
        assert_eq!(last["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(last["text"]["verbosity"], "low");
    }

    sqlx::query("UPDATE public.llms SET context_length=3500 WHERE id=$1")
        .bind(model_id)
        .execute(&pool)
        .await
        .unwrap();
    {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let data = STANDARD.encode(format!(
            "PRIVATE-HEAD {}\nRésolution écarlate 9821",
            "Source. ".repeat(2000)
        ));
        let mut document = body(
            &selector,
            json!([{"role":"user","content":[
                {"type":"input_text","text":"Quelle resolution ecarlate ?"},
                {"type":"input_file","filename":"source.txt","file_data":format!("data:text/plain;base64,{data}")}
            ]}]),
        );
        document["tools"] = json!([{"type":"function","name":"team_list","strict":true,
            "parameters":{"type":"object","properties":{},"additionalProperties":false}}]);
        let result = request("profile", document)
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::OK);
        assert_eq!(result.headers()["x-galaris-document-mode"], "rag");
        let sent = sent.lock().unwrap();
        let last = sent.last().unwrap();
        let shown = last["input"].to_string();
        assert!(shown.contains("écarlate 9821") && !shown.contains("PRIVATE-HEAD"));
        assert_eq!(last["tools"][0]["name"], "team_list");
    }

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
