use super::*;
use axum::response::IntoResponse;

async fn provider(
    State(calls): State<Arc<AtomicUsize>>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    assert_eq!(body["model"], "gpt-4.1-mini");
    assert!(body.to_string().contains("Synthetic request"));
    calls.fetch_add(1, Ordering::SeqCst);
    if body.get("messages").is_some() {
        if body["stream"] == true {
            return worker::tests::stream_answer("gpt-4.1-mini", "Synthetic answer")
                .into_response();
        }
        return Json(json!({"id":"chatcmpl_synthetic","object":"chat.completion","created":1,"model":"gpt-4.1-mini",
            "choices":[{"index":0,"message":{"role":"assistant","content":"Synthetic answer"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":12,"completion_tokens":5,"total_tokens":17}})).into_response();
    }
    assert!(body.get("input").is_some());
    Json(json!({"id":"resp_synthetic","object":"response","created_at":1,"status":"completed","model":"gpt-4.1-mini",
         "output":[{"type":"message","id":"msg_synthetic","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":"Synthetic answer","annotations":[]}]}],
         "usage":{"input_tokens":12,"output_tokens":5,"total_tokens":17,
            "input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":0}}})).into_response()
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_inference_historical_owned_protocol() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route("/v1/chat/completions", post(provider))
        .route("/v1/responses", post(provider))
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,base_url,api_key)
        VALUES($1,'openai-api',$2,'synthetic-key') RETURNING id",
    )
    .bind(format!("Frozen proxy {}", Uuid::new_v4()))
    .bind(base)
    .fetch_one(&pool)
    .await
    .unwrap();
    let llm:i32=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'gpt-4.1-mini','Frozen proxy',1000,2000) RETURNING id")
        .bind(provider).bind(format!("frozen-{}",Uuid::new_v4())).fetch_one(&pool).await.unwrap();
    let owner:i32=sqlx::query_scalar("INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',TRUE) RETURNING id")
        .bind(format!("protocol-{}@example.invalid",Uuid::new_v4())).fetch_one(&pool).await.unwrap();
    let authority = json!({"requester_user_id":owner,"source_kind":null,"source_id":null,"messenger_origin":false,"api_token_label":null});
    // A selector absent from today's catalogue must never replace the frozen model.
    let selector = "former-profile/text/default";
    let mut source = json!({"schema_version":"galaris.protocol-inference-request/v1","llm_id":llm,
        "protocol":"chat","body":{"model":selector,"messages":[{"role":"user","content":"Synthetic request"}]},
        "prompt":"Synthetic request","purpose":"","work_id":null,"agent_id":null,"parameters":{},"model_field":null,
        "sdk_request":false,"agent_run_id":null,"request_limit":3,"system_prompt":"","process_run_id":null,
        "correlation_ref":selector,"deep_session_id":null,"embedded_origin":null,"request_timeout":null,
        "work_attempt_id":null,"deadline_seconds":null,"profile_fallback":null,"reasoning_effort":null,
        "retain_image_preview":true,"conversation_round_id":null,"unwrap_deferred_tools":false,
        "allow_profile_fallback":true,"force_reasoning_effort":false,"managed_runtime_request":false,
        "profile_fallback_llm_id":null,"preserve_message_history":false,"profile_fallback_resolved":false,
        "count_tokens_before_request":true,"profile_fallback_reasoning_effort":null});
    for protocol in ["chat", "responses"] {
        if protocol == "responses" {
            source["protocol"] = json!(protocol);
            source["body"] = json!({"model":selector,"input":"Synthetic request"});
        }
        let mut variants = vec![source.clone()];
        for (path, value) in [
            ("/sdk_request", json!(true)),
            ("/managed_runtime_request", json!(true)),
            ("/embedded_origin", json!("private")),
            ("/body/stream", json!(true)),
            ("/body/store", json!(true)),
            ("/body/tools", json!([{"type":"function"}])),
        ] {
            let mut denied = source.clone();
            if let Some(field) = path.strip_prefix("/body/") {
                denied["body"][field] = value;
            } else {
                *denied.pointer_mut(path).unwrap() = value;
            }
            variants.push(denied);
        }
        for request in variants {
            let id = Uuid::new_v4();
            let mut tx = pool.begin().await.unwrap();
            insert_operation(
                &mut tx,
                id,
                &request,
                &authority,
                Some(owner),
                None,
                None,
                None,
                InferenceState::Completed,
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
            let cmd = Uuid::new_v4();
            let replay =
                || store.command_owned(id, InferenceAction::Replay, cmd, None, Some((owner, None)));
            let result = replay().await;
            assert_eq!(store.read(id).await.unwrap().request, request);
            if request != source {
                assert!(result.is_err(), "{request}");
                continue;
            }
            let target = result.unwrap().replay_id.unwrap();
            assert_eq!(replay().await.unwrap().replay_id, Some(target));
            let queued = store.read(target).await.unwrap();
            assert_eq!(queued.request["api_request"], request);
            assert_eq!(queued.request["llm_id"], llm);
            assert_eq!(queued.request["purpose"], format!("api.openai.{protocol}"));
            worker::execute(target, &store, &pool, None, &CancellationToken::new())
                .await
                .unwrap();
            let done = store.read(target).await.unwrap();
            assert_eq!(
                done.status,
                InferenceState::Completed,
                "{protocol} {:?}",
                done.attempts[0].result
            );
            assert_eq!(done.attempts[0].call_ids.len(), 1);
            assert!(done.cost > 0.0);
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    server.abort();
}

#[test]
fn historical_profile_uses_the_effective_override_instead_of_the_wire_hint() {
    use crate::app::inference::chat_proxy::frozen_text;
    for protocol in ["chat", "responses"] {
        let mut body = json!({"model":"former-profile/text/default","galaris_force_reasoning_effort":true,
            "galaris_reasoning_effort":"low","reasoning_effort":"medium"});
        if protocol == "chat" {
            body["messages"] = json!([{"role":"user","content":"Synthetic request"}]);
        } else {
            body["input"] = json!("Synthetic request");
        }
        let api = json!({"schema_version":"galaris.protocol-inference-request/v1","protocol":protocol,
            "force_reasoning_effort":true,"reasoning_effort":"high","body":body});
        let restored = frozen_text(Uuid::new_v4(), 12, &api, None)
            .unwrap_or_else(|_| panic!("Valid {protocol} override rejected"));
        assert_eq!(restored.parameters.additional["reasoning_effort"], "high");
        assert_eq!(restored.deadline_seconds, None);
    }
}
