use std::{
    panic::{AssertUnwindSafe, resume_unwind},
    sync::atomic::{AtomicUsize, Ordering},
};

use futures_util::FutureExt;

use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_responses_compact_keeps_opaque_output_and_never_uses_generation() {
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
    let (owner_id, owner) = token(&pool, "compact-owner", false).await;
    let (capped_id, capped) = token(&pool, "compact-capped", false).await;
    sqlx::query("INSERT INTO public.llm_user_budgets(user_id,weekly_limit) VALUES($1,0)")
        .bind(capped_id)
        .execute(&pool)
        .await
        .unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let count = seen.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = Router::new().route("/v1/responses/compact",post(move |headers:HeaderMap,Json(body):Json<Value>| {
        let count = count.clone();
        async move {
            count.fetch_add(1,Ordering::SeqCst);
            assert_eq!(headers[header::AUTHORIZATION],"Bearer synthetic-compact-key");
            assert_eq!(body["model"],"gpt-4.1-mini");
            assert_eq!(body["instructions"],"Preserve the decisions");
            for control in ["reasoning","max_output_tokens","temperature","top_p","stream","store"] {
                assert!(body.get(control).is_none(),"unexpected generation control {control}");
            }
            assert_eq!(body["input"][0]["role"],"user");
            assert_eq!(body["input"][1]["encrypted_content"],"synthetic-previous-opaque-item");
            assert_eq!(body["input"][2]["role"],"assistant");
            assert_eq!(body["input"][3]["encrypted_content"],"synthetic-reasoning");
            assert_eq!(body["input"][4]["name"],"team_list");
            assert_eq!(body["input"][5]["output"],"Synthetic directory");
            assert_eq!(body["input"][4]["call_id"],body["input"][5]["call_id"]);
            if body["input"][0]["content"] == "provider-overload" {
                return (StatusCode::TOO_MANY_REQUESTS,Json(json!({"error":{"message":"never-forward-compact-error"}}))).into_response();
            }
            Json(json!({
                "id":"cmp_native_fixture","object":"response.compaction","created_at":101,
                "output":[{"id":"cmp_item_fixture","type":"compaction","encrypted_content":"synthetic-next-opaque-item"}],
                "usage":{"input_tokens":42,"output_tokens":9,"total_tokens":51,
                    "input_tokens_details":{"cached_tokens":4},"output_tokens_details":{"reasoning_tokens":0}}
            })).into_response()
        }
    }));
    let mock = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let fixture = Uuid::new_v4().simple().to_string();
    let model = format!("compact-{fixture}");
    let profile = format!("compact-profile-{fixture}");
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key)
         VALUES($1,'openai-api',$2,'synthetic-compact-key') RETURNING id",
    )
    .bind(format!("Synthetic compact {fixture}"))
    .bind(endpoint)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (scope, owner, capped) = (pool.clone(), owner.as_str(), capped.as_str());
    let result = AssertUnwindSafe(async {
        let model_id: i32 = sqlx::query_scalar(
            "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
             VALUES($1,$2,'gpt-4.1-mini',$2,'[\"chat\"]') RETURNING id",
        ).bind(provider).bind(&model).fetch_one(&scope).await.unwrap();
        sqlx::query("INSERT INTO public.llm_profiles(label,code,text_standard_llm_id,created_at,updated_at) VALUES($1,$1,$2,now(),now())")
            .bind(&profile).bind(model_id).execute(&scope).await.unwrap();
        let shutdown = CancellationToken::new();
        let state = AppState {pool:scope.clone(),encryption:None,secure_cookies:false,shutdown:shutdown.clone()};
        let worker = tokio::spawn(worker::serve(scope.clone(),None,shutdown.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/api",listener.local_addr().unwrap());
        let app = crate::app::inference::inference_router::routes().with_state(state);
        let server = tokio::spawn(async move { axum::serve(listener,app).await.unwrap() });
        let client = crate::app::llm::provider_resources::client().unwrap();
        let body = |model:&str, text:&str| json!({
            "model":model,"instructions":"Preserve the decisions","stream":false,
            "temperature":0.8,"top_p":0.9,"max_output_tokens":64,"reasoning":{"effort":"high"},"store":true,
            "input":[{"role":"user","content":text},
                {"type":"compaction","encrypted_content":"synthetic-previous-opaque-item"},
                {"role":"assistant","content":[{"type":"output_text","text":"Prior answer"}]},
                {"type":"reasoning","id":"rs_synthetic","summary":[],"encrypted_content":"synthetic-reasoning"},
                {"type":"function_call","status":"completed","call_id":"call_synthetic","name":"team_list","arguments":"{}"},
                {"type":"function_call_output","call_id":"call_synthetic","output":"Synthetic directory"}],
        });
        let request = |route:&str, key:&str, body:Value| client.post(format!("{root}/{route}/openai/responses/compact"))
            .bearer_auth(key).json(&body).send();
        let selector = format!("{profile}/text/default");
        let capped = request("profile",capped,body(&selector,"fixture")).await.unwrap();
        assert_eq!(capped.status(),StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(capped.headers()["x-should-retry"],"false");
        let mut streaming = body(&selector,"fixture");
        streaming["stream"] = json!(true);
        assert_eq!(request("profile",owner,streaming).await.unwrap().status(),StatusCode::UNPROCESSABLE_ENTITY);
        let mut forged = body(&selector,"fixture");
        forged["galaris_work_id"] = json!(Uuid::new_v4());
        assert_eq!(request("profile",owner,forged).await.unwrap().status(),StatusCode::FORBIDDEN);
        let mut orphan=body(&selector,"fixture");
        orphan["input"][5]["call_id"]=json!("other");
        assert_eq!(request("profile",owner,orphan).await.unwrap().status(),StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(seen.load(Ordering::SeqCst),0);

        let response = request("profile",owner,body(&selector,"fixture")).await.unwrap();
        let status = response.status();
        let call = response.headers().get("x-galaris-llm-call-id").and_then(|value|value.to_str().ok()).and_then(|value| Uuid::parse_str(value).ok());
        let inference = response.headers().get("x-galaris-inference-id").and_then(|value|value.to_str().ok()).and_then(|value| Uuid::parse_str(value).ok());
        let payload:Value = response.json().await.unwrap();
        assert_eq!(status,StatusCode::OK,"{payload}");
        assert_eq!(payload["id"],"cmp_native_fixture");
        assert_eq!(payload["object"],"response.compaction");
        assert_eq!(payload["output"][0]["encrypted_content"],"synthetic-next-opaque-item");
        let journal:(i32,i32,String,String,String,i32,i32,bool,String) = sqlx::query_as(
            "SELECT c.llm_id,c.requester_user_id,c.purpose,c.status::text,c.upstream_request_id,c.input_tokens,c.output_tokens,c.stream,c.response_text
             FROM public.llm_calls c JOIN public.llm_inference_attempts a ON a.id=c.inference_attempt_id
             WHERE c.id=$1 AND a.inference_id=$2",
        ).bind(call.unwrap()).bind(inference.unwrap()).fetch_one(&scope).await.unwrap();
        assert_eq!(journal,(model_id,owner_id,"api.openai.compact".into(),"completed".into(),"cmp_native_fixture".into(),42,9,false,String::new()));
        let error = request("llm",owner,body(&model,"provider-overload")).await.unwrap();
        assert_eq!(error.status(),StatusCode::TOO_MANY_REQUESTS);
        assert!(!error.text().await.unwrap().contains("never-forward-compact-error"));
        assert_eq!(seen.load(Ordering::SeqCst),2);
        shutdown.cancel();
        worker.await.unwrap();
        server.abort();
    }).catch_unwind().await;
    let cleanup = async {
        sqlx::query("DELETE FROM public.llm_profiles WHERE code=$1")
            .bind(&profile)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
            .bind(provider)
            .execute(&pool)
            .await
    }
    .await;
    mock.abort();
    if let Err(panic) = result {
        if let Err(error) = cleanup {
            tracing::error!(%error,"Unable to release Compact mock connection");
        }
        resume_unwind(panic);
    }
    cleanup.unwrap();
}
