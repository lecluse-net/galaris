//! Run only through bin/test-back.sh --live-image. No saved user or production data.
use super::*;
use crate::app::messenger::native_resources::image_fixture::publish_file;

#[tokio::test]
#[ignore = "live provider calls with provider, model and API key on stdin"]
async fn live_three_images() {
    crate::core::tls::install_default();
    let mut lines = std::io::stdin().lines();
    let code = lines.next().unwrap().unwrap();
    assert!(matches!(code.as_str(), "openrouter" | "fireworks"));
    let model = lines.next().unwrap().unwrap();
    let credential = lines.next().unwrap().unwrap();
    assert!(!model.is_empty() && !credential.is_empty());
    let provider = crate::app::llm::provider_catalog::by_code(&code).unwrap();
    Box::pin(scenario(provider.code, provider.base_url, model, credential)).await;
}

async fn scenario(code: &str, endpoint: &str, model: String, credential: String) {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await.unwrap();
    crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool, code, Box::pin(exercise(pool.clone(), code, endpoint, model, credential)),
    ).await;
}

async fn exercise(pool: PgPool, code: &str, endpoint: &str, model: String, credential: String) {
    let master = std::env::var("ENCRYPTION_MASTER_KEY").unwrap();
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let room = Uuid::new_v4();
    let (owner, email) = new_user(&pool, &format!("live-{room}")).await;
    let role = named_role(&pool, owner, &format!("live-{room}"), true).await;
    let signing = params::auth_key(&pool, &encryption).await.unwrap();
    let (agent, connection, _, _) = create_room(&pool, room, owner, endpoint).await;
    let _sources = crate::app::chat::mcp_port::native::install_test_documentation(
        agent,
        crate::app::documentation::Snapshots::fixture(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/backend/fixtures/documentation"),
            false,
        ),
    );
    sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(room).bind(format!("chat:direct:{agent}:{owner}:{room}")).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO connections(agent_id,service_id,active)
                 SELECT $1,id,true FROM services WHERE code IN ('file_sharing','multimedia')")
        .bind(agent).execute(&pool).await.unwrap();
    sqlx::query("WITH profile AS (
        UPDATE llm_profiles SET vision_llm_id=text_low_llm_id
        WHERE id=(SELECT profile_id FROM agents WHERE id=$1) RETURNING text_low_llm_id
    ), selected AS (
        UPDATE llms SET llm_name=$2,input_image=true,input_text=true,output_text=true
        WHERE id=(SELECT text_low_llm_id FROM profile) RETURNING llm_provider_id
    ) UPDATE llm_providers SET catalog_code=$4,provider_type='openai_compatible',api_key=$3
        WHERE id=(SELECT llm_provider_id FROM selected)")
        .bind(agent).bind(&model).bind(encryption.encrypt(&credential)).bind(code).execute(&pool).await.unwrap();
    drop(credential);

    let root = crate::core::storage::configured_file_root().unwrap();
    let mut uris = Vec::new();
    for color in [[255, 0, 0], [0, 0, 255], [0, 255, 0]] {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 640, 640);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_compression(png::Compression::NoCompression);
            encoder.write_header().unwrap().write_image_data(&color.repeat(640 * 640)).unwrap();
        }
        let alias = publish_file(&pool, &root, room, owner, connection,
            ("square.png", "image/png", "image", bytes)).await;
        uris.push(format!("file://{}", alias.rsplit_once('/').unwrap().1));
    }
    let shutdown = CancellationToken::new();
    let app = routes().with_state(AppState {
        pool: pool.clone(), secure_cookies: false, encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/chat/rooms/{room}/messages", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let worker = tokio::spawn(worker::serve(pool.clone(), Some(encryption), shutdown.clone()));
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    for (index, text) in [
        "Keep these three files for my next question. Only acknowledge receipt.",
        "Call image_read on each of the three previous files. Answer with their three colors in attachment order, in English.",
    ].iter().enumerate() {
        let mut body = json!({"client_message_id":Uuid::new_v4(),"text":text});
        if index == 0 {
            body["resource_uris"] = json!(uris);
        }
        let bearer = token(owner, &email, role, &signing);
        let (status, receipt) = send(client, &url, Some(&bearer), &body).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let (round, _) = private_files::delivery_ids(&pool, &receipt).await;
        let (state, attempts) = loop {
            let row: (String, i32) = sqlx::query_as(
                "SELECT status,attempt_count FROM conversation_rounds WHERE id=$1"
            ).bind(round).fetch_one(&pool).await.unwrap();
            if !matches!(row.0.as_str(), "FROZEN" | "CLAIMED" | "RUNNING") { break row; }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let calls: Vec<Value> = sqlx::query_scalar(
            "SELECT tool_calls FROM llm_calls WHERE conversation_round_id=$1 ORDER BY started_at"
        ).bind(round).fetch_all(&pool).await.unwrap();
        let replies: Vec<String> = sqlx::query_scalar(
            "SELECT m.text FROM conversation_round_messages r JOIN messenger_messages m ON m.id=r.message_id
             WHERE r.round_id=$1 AND r.role='output'"
        ).bind(round).fetch_all(&pool).await.unwrap();
        println!("Round {index} {state}, attempts {attempts}, tools {calls:?}, replies {replies:?}");
        let analyses: Vec<(String, String)> = sqlx::query_as(
            "SELECT source.uri, m.metadata->>'result'
             FROM memory_items m CROSS JOIN LATERAL jsonb_object_keys(m.metadata->'sources') source(uri)
             WHERE m.owner_agent_id=$1 AND m.managed_source_kind='media_analysis'
               AND m.metadata->>'operation'='image_read' AND m.deleted_at IS NULL
             ORDER BY m.created_at"
        ).bind(agent).fetch_all(&pool).await.unwrap();
        for (position, uri) in uris.iter().enumerate() {
            for (_, analysis) in analyses.iter().filter(|(source, _)| source == uri) {
                println!("Attachment {}: {analysis}", position + 1);
            }
        }
        if state != "SUCCEEDED" {
            let errors: Vec<Value> = sqlx::query_scalar(
                "SELECT jsonb_build_object('status', status, 'error', error)
                 FROM llm_calls WHERE conversation_round_id=$1 ORDER BY started_at"
            ).bind(round).fetch_all(&pool).await.unwrap();
            eprintln!("Provider calls: {errors:?}");
        }
        assert_eq!(state, "SUCCEEDED");
        assert_eq!(attempts, 1);
        assert_eq!(replies.len(), 1);
        if index == 1 {
            let reads = calls.iter().flat_map(|batch| batch.as_array().unwrap())
                .filter(|call| call["name"] == "image_read" && call["status"] == "completed").count();
            assert_eq!(reads, 3);
            assert!(uris.iter().all(|uri| analyses.iter().any(|(source, _)| source == uri)),
                "Each original attachment must have its own analysis");
            let answer = replies[0].to_ascii_lowercase();
            let colors: Vec<_> = answer.split(|c: char| !c.is_alphabetic())
                .filter(|word| matches!(*word, "red" | "blue" | "green")).collect();
            assert_eq!(colors, ["red", "blue", "green"], "Delivered answer: {answer}");
        }
    }
    shutdown.cancel();
    worker.await.unwrap();
    server.abort();
}

// Exercise the same HTTP journey and Fireworks dialect in the offline suite.
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the synthetic image mount"]
async fn postgres_fireworks_three_images() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    crate::core::tls::install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/responses", post(respond))
        .route("/v1/chat/completions", post(|Json(body): Json<Value>| async move {
            let url = body["messages"][0]["content"][1]["image_url"]["url"].as_str().unwrap();
            let bytes = STANDARD.decode(url.strip_prefix("data:image/png;base64,").unwrap()).unwrap();
            let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
            let mut pixels = vec![0; 640 * 640 * 3];
            reader.next_frame(&mut pixels).unwrap();
            let color = match pixels[..3] {
                [255, 0, 0] => "red",
                [0, 0, 255] => "blue",
                [0, 255, 0] => "green",
                _ => panic!("Unexpected image"),
            };
            Json(json!({"choices":[{"message":{"content":color}}]}))
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Box::pin(scenario("fireworks", &endpoint, "accounts/fireworks/models/synthetic".into(), "fixture".into())).await;
    server.abort();
}

async fn respond(Json(body): Json<Value>) -> Response {
    let input = &body["input"];
    let history = input.to_string();
    let output: Vec<Value> = if history.contains("in attachment order") && !history.contains("function_call_output") {
        assert!(body["tools"].as_array().unwrap().iter().any(|t| t["name"] == "image_read"));
        let mut files = Vec::new();
        for part in history.split("file://").skip(1) {
            if let Some(id) = part.get(..36).and_then(|s| Uuid::parse_str(s).ok())
                && !files.contains(&id)
            {
                files.push(id);
            }
        }
        assert_eq!(files.len(), 3);
        files.iter().enumerate().map(|(index, id)| json!({
            "type":"function_call","id":format!("fc_{index}"),"call_id":format!("call_{index}"),
            "status":"completed","name":"image_read",
            "arguments":json!({"file":format!("file://{id}"),"prompt":null}).to_string()
        })).collect()
    } else {
        let answers: Vec<_> = input.as_array().unwrap().iter()
            .filter(|item| item["type"] == "function_call_output")
            .map(|item| item["output"].as_str().unwrap()).collect();
        let text = if answers.is_empty() { "Received.".to_owned() } else { answers.join(", ") };
        vec![json!({"type":"message","id":"msg_synthetic","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":text,"annotations":[]}]})]
    };
    let mut events: Vec<_> = output.iter().enumerate().map(|(i, item)| json!({
        "type":"response.output_item.done","output_index":i,"item":item
    })).collect();
    events.push(json!({"type":"response.completed","response":{
        "id":"resp_synthetic","object":"response","model":body["model"],"status":"completed",
        "output":output,"usage":{"input_tokens":8,"output_tokens":5,"total_tokens":13}
    }}));
    let wire: String = events.iter().map(|event| format!("event: {}\ndata: {event}\n\n",
        event["type"].as_str().unwrap())).collect();
    ([("content-type","text/event-stream")], wire).into_response()
}
