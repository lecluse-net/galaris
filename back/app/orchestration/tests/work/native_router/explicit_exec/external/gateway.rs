use super::*;
use sqlx::PgPool;

async fn responses(headers: HeaderMap, Json(body): Json<Value>) -> axum::response::Response {
    use axum::response::IntoResponse;
    assert_eq!(
        headers["authorization"],
        "Bearer synthetic-chat-provider-key"
    );
    assert!(!headers.contains_key("x-galaris-run-context"));
    let part = json!({"type":"output_text","text":"synthetic answer","annotations":[]});
    let item = json!({"id":"msg_demo","role":"assistant","type":"message","status":"completed","content":[part]});
    let response = json!({"id":"resp_demo","model":"synthetic-upstream","object":"response","created_at":100,
        "output":[item],"status":"completed","error":null,
        "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}});
    if body["stream"] != true {
        return Json(response).into_response();
    }
    let mut created = response.clone();
    created["status"] = json!("in_progress");
    created["output"] = json!([]);
    created["usage"] = Value::Null;
    let mut first = item.clone();
    first["status"] = json!("in_progress");
    first["content"] = json!([]);
    let frames = [
        json!({"type":"response.created","response":created}),
        json!({"type":"response.output_item.added","output_index":0,"item":first}),
        json!({"type":"response.content_part.added","output_index":0,"item_id":"msg_demo","content_index":0,
            "part":{"type":"output_text","text":"","annotations":[]}}),
        json!({"type":"response.output_text.delta","output_index":0,"item_id":"msg_demo","content_index":0,"delta":"synthetic answer"}),
        json!({"type":"response.output_text.done","output_index":0,"item_id":"msg_demo","content_index":0,"text":"synthetic answer"}),
        json!({"type":"response.content_part.done","output_index":0,"item_id":"msg_demo","content_index":0,"part":part}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":response}),
    ];
    let wire: String = frames
        .into_iter()
        .enumerate()
        .map(|(i, mut frame)| {
            frame["sequence_number"] = json!(i);
            format!(
                "event: {}\ndata: {frame}\n\n",
                frame["type"].as_str().unwrap()
            )
        })
        .collect();
    ([(CONTENT_TYPE, "text/event-stream")], wire).into_response()
}

pub(super) async fn exercise(
    pool: &PgPool,
    base: &str,
    token: &str,
    credential: &str,
    work: Uuid,
    run: Uuid,
    owner: i32,
    agent: i32,
    principal: i32,
    encryption: Arc<Encryption>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let api=Router::new().route("/v1/chat/completions",post(|headers:HeaderMap,Json(body):Json<Value>|async move{
        assert_eq!(headers["authorization"],"Bearer synthetic-chat-provider-key");
        assert!(!headers.contains_key("x-galaris-run-context"));
        assert_eq!(body["model"],"synthetic-upstream");
        ([(CONTENT_TYPE,"text/event-stream")],concat!(
         "data: {\"id\":\"chat-synthetic\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"synthetic-upstream\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"synthetic answer\"},\"finish_reason\":null}]}\n\n",
         "data: {\"id\":\"chat-synthetic\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"synthetic-upstream\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
         "data: {\"id\":\"chat-synthetic\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"synthetic-upstream\",\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\n",
         "data: [DONE]\n\n"))
    }));
    let remote_pool = pool.clone();
    let api = api.route("/v1/responses", post(move |headers:HeaderMap, input: Json<Value>| {
        let pool = remote_pool.clone();
        async move {
            if input.0.to_string().contains("revoke-during-delivery") {
                // The paid call already reached the remote model. Revoke
                // the principal before any SSE frame can be delivered.
                let updated = sqlx::query("UPDATE agent_mcp_tokens SET enabled=false WHERE id=$1 AND agent_id=$2 AND hidden AND enabled")
                    .bind(principal).bind(agent).execute(&pool).await.unwrap();
                assert_eq!(updated.rows_affected(),1);
            }
            responses(headers,input).await
        }
    }))
        .route("/v1/responses/compact", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(headers["authorization"], "Bearer synthetic-chat-provider-key");
            assert!(!headers.contains_key("x-galaris-run-context"));
            assert_eq!(body["model"], "synthetic-upstream");
            Json(json!({
                "id":"cmp_demo","object":"response.compaction","created_at":101,
                "output":[{"id":"cmp_item","type":"compaction","encrypted_content":"synthetic-next-opaque-item"}],
                "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}
            }))
        }));
    let provider = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let provider_id:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,base_url,api_key,catalog_code) VALUES($1,$2,'synthetic-chat-provider-key','openai-api') RETURNING id")
        .bind(format!("Synthetic gateway {run}")).bind(endpoint).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,'synthetic-external','synthetic-upstream','Synthetic gateway',50000,50000)")
        .bind(provider_id).execute(pool).await.unwrap();
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(crate::app::inference::worker::serve(
        pool.clone(),
        Some(encryption),
        shutdown.clone(),
    ));
    let client = provider_transport().unwrap();
    let client = client.inner().unwrap();
    let endpoint = format!(
        "{}/llm/openai/chat/completions",
        base.strip_suffix("/work").unwrap()
    );
    let send = |secret: &str, model: &str, stream: bool| {
        client.post(&endpoint)
        .bearer_auth(token).header("x-galaris-run-context",secret)
        .header("x-galaris-agent-run-id",run.to_string())
        .json(&json!({"model":model,"stream":stream,"messages":[{"role":"user","content":"synthetic question"}]}))
    };
    for rejected in [
        send("stale", "synthetic-external", false),
        send(credential, "other", false),
        send(credential, "synthetic-external", false).header("x-galaris-agent-id", "-1"),
        send(credential, "synthetic-external", false)
            .header("x-galaris-work-id", Uuid::new_v4().to_string()),
    ] {
        assert_eq!(
            rejected.send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let previous: Option<String> =
        sqlx::query_scalar("SELECT value FROM params WHERE name='WORK_AGENT_MAX_REQUESTS'")
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query("UPDATE params SET value='8' WHERE name='WORK_AGENT_MAX_REQUESTS'")
        .execute(pool)
        .await
        .unwrap();
    for stream in [false, true] {
        let response = send(credential, "synthetic-external", stream)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(text.contains("synthetic answer") && !text.contains(credential));
        assert_eq!(text.contains("[DONE]"), stream);
        let response = client
            .post(endpoint.replace("/chat/completions", "/responses"))
            .bearer_auth(token)
            .header("x-galaris-run-context", credential)
            .json(
                &json!({"model":"synthetic-external","input":"synthetic question","stream":stream}),
            )
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(text.contains("synthetic answer") && !text.contains(credential));
        assert_eq!(text.contains("response.completed"), stream);
    }
    let compact = client
        .post(endpoint.replace("/chat/completions", "/responses/compact"))
        .bearer_auth(token)
        .header("x-galaris-run-context", credential)
        .json(&json!({"model":"synthetic-external","input":"synthetic question"}))
        .send()
        .await
        .unwrap();
    let status = compact.status();
    let text = compact.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("synthetic-next-opaque-item") && !text.contains(credential));
    let messages = endpoint.replace("/openai/chat/completions", "/anthropic/v1/messages");
    let input = json!({"model":"synthetic-external","max_tokens":64,"messages":[{"role":"user","content":"synthetic question"}]});
    let count = |secret: &str| {
        client
            .post(format!("{messages}/count_tokens"))
            .header("x-api-key", token)
            .header("x-galaris-run-context", secret)
            .json(&input)
    };
    for rejected in [count("stale"), count(credential).bearer_auth(token)] {
        assert_eq!(
            rejected.send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let estimate = count(credential).send().await.unwrap();
    assert_eq!(estimate.status(), StatusCode::OK);
    assert!(
        estimate.json::<Value>().await.unwrap()["input_tokens"]
            .as_u64()
            .unwrap()
            > 0
    );
    for stream in [false, true] {
        let mut request = client
            .post(&messages)
            .header("x-galaris-run-context", credential);
        request = if stream {
            request.bearer_auth(token)
        } else {
            request.header("x-api-key", token)
        };
        let mut body = input.clone();
        body["stream"] = json!(stream);
        let response = request.json(&body).send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(text.contains("synthetic answer") && !text.contains(credential));
        assert_eq!(text.contains("message_stop"), stream);
    }
    let withheld = client
        .post(endpoint.replace("/chat/completions", "/responses"))
        .bearer_auth(token)
        .header("x-galaris-run-context", credential)
        .json(&json!({"model":"synthetic-external","input":"revoke-during-delivery","stream":true}))
        .send()
        .await
        .unwrap();
    let restored = sqlx::query("UPDATE agent_mcp_tokens SET enabled=true WHERE id=$1 AND agent_id=$2 AND hidden AND NOT enabled")
        .bind(principal).bind(agent).execute(pool).await.unwrap();
    assert_eq!(restored.rows_affected(), 1);
    let status = withheld.status();
    let inference = Uuid::parse_str(
        withheld.headers()["x-galaris-inference-id"]
            .to_str()
            .unwrap(),
    )
    .unwrap();
    let text = withheld.text().await.unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
    assert!(!text.contains("response.created") && !text.contains("synthetic answer"));
    let persisted = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM llm_call_events WHERE inference_id=$1 AND payload->>'kind'='responses_frame')"
    ).bind(inference).fetch_one(pool).await.unwrap();
    assert!(!persisted, "a revoked answer must not become replayable");
    // Each request has its own inference identity but shares one Work allowance.
    let refused = send(credential, "synthetic-external", false)
        .send()
        .await
        .unwrap();
    sqlx::query("UPDATE params SET value=$1 WHERE name='WORK_AGENT_MAX_REQUESTS'")
        .bind(previous)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM llm_calls WHERE agent_run_id=$1 AND work_id=$2 AND requester_user_id=$3 AND agent_id=$4 AND work_attempt_id IS NOT NULL AND cost=0.25")
        .bind(run).bind(work).bind(owner).bind(agent).fetch_one(pool).await.unwrap();
    assert_eq!(count, 8);
    shutdown.cancel();
    worker.await.unwrap();
    provider.abort();
}
