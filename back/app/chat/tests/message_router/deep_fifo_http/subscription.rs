use super::*;
use crate::app::inference::rig::codex_test_endpoint::Fixture;

async fn reply(headers: axum::http::HeaderMap, Json(body): Json<Value>) -> impl axum::response::IntoResponse {
    assert_eq!(headers["authorization"], "Bearer synthetic-deep-access");
    assert!(body["input"].to_string().contains("synthetic lighthouse"));
    assert_eq!(body["stream"], true);
    let mut frames = String::new();
    let mut sequence = 0;
    let mut emit = |kind: &str, mut data: Value| {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(sequence);
        sequence += 1;
        frames.push_str(&format!("event: {kind}\ndata: {data}\n\n"));
    };
    let mut response = json!({"object":"response","id":"resp_deep","model":body["model"],
        "created_at":101,"status":"in_progress","error":null,"output":[]});
    emit("response.created", json!({"response":response}));
    let mut item = json!({"type":"message","id":"msg_deep","role":"assistant","status":"in_progress","content":[]});
    emit("response.output_item.added", json!({"output_index":0,"item":item}));
    let text = "Lighthouse acknowledged.";
    emit("response.output_text.delta", json!({"output_index":0,"item_id":"msg_deep","content_index":0,"delta":text}));
    item["content"] = json!([{"type":"output_text","text":text,"annotations":[]}]);
    item["status"] = json!("completed");
    emit("response.output_item.done", json!({"output_index":0,"item":item}));
    response["status"] = json!("completed");
    response["output"] = json!([item]);
    response["usage"] = json!({"input_tokens":13,"output_tokens":6,"total_tokens":19});
    emit("response.completed", json!({"response":response}));
    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], frames)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_chat_deep_uses_only_the_requesters_subscription() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    let pool = test_pool().await;
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", upstream.local_addr().unwrap());
    let app = Router::new().route("/backend-api/codex/responses", post(reply));
    let provider = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    let Chat { agent, encryption, shutdown, bearer, messages, server, deep, .. } = setup(pool.clone(), &url).await;
    let owner: i32 = sqlx::query_scalar("UPDATE agents SET agent_driver='claude_embedded' WHERE id=$1 RETURNING user_id")
        .bind(agent).fetch_one(&pool).await.unwrap();
    let model = seed_deep_model(&pool, agent, &url, &encryption).await;
    let name = format!("synthetic-codex-sse-deep-{agent}");
    let _route = Fixture::loopback(&name, format!("{url}/backend-api/codex"));
    let endpoint = crate::bridge::openai::CHATGPT_PROFILE.base_url;
    sqlx::query("WITH template AS (
        INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,is_active)
        VALUES($1,'openai-chatgpt','openai_chatgpt',$2,false) RETURNING id)
        UPDATE llms SET llm_provider_id=template.id,llm_name=$1,is_subscription=true,
            cost_per_input_token=1,cost_per_output_token=2 FROM template WHERE llms.id=$3")
        .bind(&name).bind(endpoint).bind(model).execute(&pool).await.unwrap();
    let (other, _) = new_user(&pool, &format!("other-{agent}")).await;
    let credential = encryption.encrypt(&json!({"access_token":"synthetic-deep-access",
        "expires_at":Utc::now().timestamp()+3600}).to_string());
    let personal: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,user_id,subscription_acknowledged,oauth_credentials)
         VALUES($1,'openai-chatgpt','openai_chatgpt',$2,$3,true,$4) RETURNING id")
        .bind(format!("{name}-personal")).bind(endpoint).bind(other).bind(credential)
        .fetch_one(&pool).await.unwrap();
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let text = "@deep Report on the synthetic lighthouse.";
    let body = json!({"client_message_id":Uuid::new_v4(),"text":text});
    let (status, _) = send(client, &messages, Some(&bearer), &body).await;
    assert_eq!(status, StatusCode::CONFLICT);
    sqlx::query("UPDATE llm_providers SET user_id=$1 WHERE id=$2")
        .bind(owner).bind(personal).execute(&pool).await.unwrap();
    let (_, input) = accepted(client, &messages, &bearer, text).await;
    let queued = submission(&pool, &input).await;
    execution::run_deep_fixture(&pool, &encryption, queued.lease_token.unwrap(), &messages, shutdown.clone()).await;
    let result = submission(&pool, &input).await;
    let answer: Option<String> = sqlx::query_scalar("SELECT text FROM messenger_messages WHERE id=$1")
        .bind(result.response_message_id).fetch_optional(&pool).await.unwrap();
    assert_eq!(answer.as_deref(), Some("Lighthouse acknowledged."), "{}", result.state);
    let page = client.get(&deep).bearer_auth(&bearer).send().await.unwrap().json::<Value>().await.unwrap();
    let usage = &page["submissions"][0]["usage"];
    assert_eq!(usage["calls"], 1);
    assert_eq!(usage["tokens"], 19);
    assert_eq!(usage["subscription"], true);
    assert!((usage["inference_cost"].as_f64().unwrap() - 0.000025).abs() < 1e-10);
    assert_eq!(usage["estimated"], true);
    assert_eq!(usage["cost"].as_f64(), Some(0.0));
    assert!(usage["seconds"].as_f64().unwrap() >= 0.0);
    shutdown.cancel();
    server.abort();
    provider.abort();
}
