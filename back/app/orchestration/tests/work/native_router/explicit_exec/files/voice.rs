use super::*;
use axum::{Router, routing::post};
use std::sync::atomic::{AtomicUsize, Ordering};

const MP3: &[u8] = b"ID3synthetic-chat-message";

pub(super) async fn exercise(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    owner: i32,
    token: &str,
    slot: Arc<Mutex<String>>,
    room: Uuid,
) -> Result<(), sqlx::Error> {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let app = Router::new().route(
        "/v1/audio/speech",
        post(move |Json(body): Json<Value>| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(body["input"], "The garden is ready.");
                assert_eq!(body["voice"], "echo");
                assert_eq!(body["speed"], 1.25);
                assert_eq!(body["response_format"], "mp3");
                ([(CONTENT_TYPE, "audio/mpeg")], MP3)
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let model:i32=sqlx::query_scalar("WITH provider AS (
            INSERT INTO llm_providers(name,base_url,api_key) VALUES($1,$2,'synthetic-speech-key') RETURNING id
         ) INSERT INTO llms(llm_provider_id,code,llm_name,label,resource_type,primary_capability,service_capabilities)
         SELECT id,$1,'voice:echo','Synthetic speaker','voice','speech','[\"speech\"]' FROM provider RETURNING id")
        .bind(format!("message-{agent}")).bind(endpoint).fetch_one(pool).await?;
    sqlx::query("UPDATE agents SET voice='tts:'||$2::integer::text WHERE id=$1")
        .bind(agent)
        .bind(model)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT c.id,'messenger_send_audio_message',true,'enabled' FROM connections c
        JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='chat'",
    )
    .bind(agent)
    .execute(pool)
    .await?;
    for (authorized, ask) in [(false, false), (true, false), (true, true)] {
        if ask {
            sqlx::query("DELETE FROM connection_function_state f USING connections c
                WHERE c.id=f.connection_id AND c.agent_id=$1 AND f.function_name='messenger_send_audio_message'")
                .bind(agent).execute(pool).await?;
        }
        let previous = calls.load(Ordering::SeqCst);
        let draft=response(client.post(base).bearer_auth(token).header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
            .body(json!({"label":"Voice message","objective":"<p>Send me a voice message.</p>","agent_id":agent,"forced_route":"EXEC","forced_effort":"standard"}).to_string()), StatusCode::CREATED).await;
        let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        let recipient = if authorized { owner } else { i32::MAX };
        *slot.lock().unwrap()=json!({"name":"messenger_send_audio_message","args":{
            "user":format!("user:{recipient}"),"message":"The garden is ready.","channel":"internal","speed":1.25,"service_code":"chat"}}).to_string();
        response(
            client.post(format!("{base}/{work}/run")).bearer_auth(token),
            StatusCode::OK,
        )
        .await;
        if ask {
            let approvals = base.replace("/work", "/services/action-authorizations");
            let id = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let list = response(
                        client
                            .get(format!("{approvals}?agent_id={agent}&status=pending"))
                            .bearer_auth(token),
                        StatusCode::OK,
                    )
                    .await;
                    if let Some(id) = list["items"][0]["id"].as_str() {
                        break id.to_owned();
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("Missing voice message approval");
            assert_eq!(calls.load(Ordering::SeqCst), previous);
            let accepted = response(
                client
                    .post(format!("{approvals}/{id}/answer"))
                    .bearer_auth(token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(json!({"approved":true,"remember":false}).to_string()),
                StatusCode::OK,
            )
            .await;
            assert_eq!(accepted["accepted"], true);
        }
        tokio::time::timeout(Duration::from_secs(18), async {
            loop {
                let full = response(
                    client.get(format!("{base}/{work}/full")).bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                if matches!(full["status"].as_str(), Some("SUCCESS" | "ERROR" | "CANCELLED")) {
                    assert_eq!(
                        full["status"],
                        if authorized { "SUCCESS" } else { "ERROR" },
                        "{full}"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            previous + usize::from(authorized)
        );
        let charges: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM llm_calls WHERE work_id=$1 AND work_attempt_id IS NOT NULL
             AND agent_run_id IS NOT NULL AND llm_id=$2 AND purpose='audio.speech'
             AND requester_user_id=$3 AND agent_id=$4 AND status='completed'",
        )
        .bind(work)
        .bind(model)
        .bind(owner)
        .bind(agent)
        .fetch_one(pool)
        .await?;
        assert_eq!(charges, i64::from(authorized));
        let sent:Vec<Uuid>=sqlx::query_scalar("SELECT f.file_id FROM messenger_messages m
            JOIN messenger_message_files f ON f.message_id=m.id
            JOIN messenger_files a ON a.id=f.file_id AND a.kind='audio' AND a.mime_type='audio/mpeg'
            WHERE m.messenger_room_id=$1 AND m.direction='outbound' AND m.metadata->>'work_id'=$2 AND m.status='accepted'")
            .bind(room).bind(work.to_string()).fetch_all(pool).await?;
        assert_eq!(sent.len(), usize::from(authorized));
        if let Some(file) = sent.first() {
            let mut tx = pool.begin().await?;
            let root = crate::core::storage::configured_file_root().unwrap();
            let bytes = crate::core::storage::read_immutable_file(&mut tx, &root, *file)
                .await
                .unwrap();
            assert_eq!(bytes, MP3);
        }
    }
    server.abort();
    Ok(())
}
