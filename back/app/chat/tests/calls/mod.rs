use super::*;
use crate::{
    app::chat::{
        message_router::tests::session_token,
        push_delivery::tests::{Fixture, test_pool},
    },
    core::{crypto::Encryption, params},
};
use futures_util::{SinkExt, StreamExt};
use tokio::time::{Duration, sleep, timeout};
use tokio_tungstenite::{accept_async, tungstenite::Message};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and loopback UDP"]
async fn postgres_chat_browser_calls_bind_the_live_room_and_close_idempotently() {
    crate::core::tls::install_default();
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let cipher = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &cipher).await.unwrap();
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(member.viewer)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = session_token(&pool, member.viewer, &email, member.role, &key).await;

    let rt = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", rt.local_addr().unwrap());
    let (hello, greeted) = tokio::sync::oneshot::channel();
    let provider = tokio::spawn(async move {
        let (socket, _) = rt.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        for (send, expect) in [
            ("session.created", "session.update"),
            ("session.updated", "response.create"),
        ] {
            ws.send(Message::Text(json!({"type":send}).to_string().into()))
                .await
                .unwrap();
            let message: Value =
                serde_json::from_slice(&ws.next().await.unwrap().unwrap().into_data()).unwrap();
            assert_eq!(message["type"], expect);
            if expect == "session.update" { assert_eq!(message["session"]["audio"]["input"]["turn_detection"]["create_response"],false); }
        }
        for event in [
            json!({"type":"response.created","response":{"id":"answer"}}),
            json!({"type":"response.output_audio_transcript.delta","response_id":"answer","item_id":"reply","delta":"Hi"}),
            json!({"type":"response.output_audio_transcript.delta","response_id":"answer","item_id":"reply","delta":"!"}),
            json!({"type":"response.done","response":{"id":"answer","status":"completed"}}),
        ] {
            ws.send(Message::Text(event.to_string().into())).await.unwrap();
        }
        hello.send(()).unwrap();
        while ws.next().await.is_some_and(|item| item.is_ok()) {}
    });
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{}/calls",
        server.local_addr().unwrap(),
        member.room
    );
    let app = configured(|setting, default| {
        match setting {
            "APP_ENV" => "dev",
            "WEBRTC_TURN_MODE" => "external",
            // No external traffic. The backend gathers local UDP candidates only.
            "WEBRTC_ICE_URLS" => "stuns:127.0.0.1:1",
            _ => default,
        }
        .into()
    })
    .with_state(AppState {
        pool: pool.clone(),
        encryption: Some(cipher.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    });
    let handle = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let request = async |method: reqwest::Method, path: &str, args: Value| {
        let response = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(&token)
            .json(&args)
            .send()
            .await
            .unwrap();
        let status = response.status();
        (status, response.json::<Value>().await.unwrap())
    };
    use reqwest::Method;
    let initial = json!({"sdp":"v=0"});
    assert_eq!(
        request(Method::POST, "", initial.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    member.grant("CHAT_CALL", true).await;
    member.grant("CHAT_ACCESS", false).await;
    member.grant("AGENT_MANAGE_ALL", false).await;
    assert_eq!(
        request(Method::POST, "", initial).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let code = format!("voice-{}", Uuid::new_v4().simple());
    sqlx::query("WITH provider AS (
        INSERT INTO llm_providers(name,base_url,provider_type,api_key) VALUES($1,$2,'openai_compatible',$3) RETURNING id
        ), model AS (
        INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
          SELECT id,$1,'demo','Demo','speech','[\"realtime_conversation\",\"speech\"]' FROM provider RETURNING id
        ) UPDATE agents SET voice='realtime:'||model.id::text||':echo' FROM model
          WHERE agents.id=(SELECT agent_id FROM messenger_users WHERE id=$4)")
        .bind(code).bind(endpoint).bind(cipher.encrypt("synthetic-browser-key")).bind(member.sender).execute(&pool).await.unwrap();
    assert_eq!(
        request(Method::GET, "/status", Value::Null).await.1["available"],
        true
    );
    let (peer, sdp, _audio) = transport::offer_for_test().await;
    let initial = sdp
        .lines()
        .filter(|line| !line.starts_with("a=candidate:") && *line != "a=end-of-candidates")
        .map(|line| format!("{line}\r\n"))
        .collect::<String>();
    let offer = json!({"sdp":initial,"type":"offer","language":"fr"});
    let (status, answer) = request(Method::POST, "", offer.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let id = answer["call_id"].as_str().unwrap();
    let current = format!("/{id}");
    let ice = format!("{current}/candidates");
    assert_eq!(
        request(Method::POST, "", offer).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(Method::DELETE, "/stale", Value::Null).await.0,
        StatusCode::OK
    );
    let active = request(Method::GET, "/active", Value::Null).await.1;
    assert_eq!(active["call_id"], id);
    assert!(active["started_at"].as_f64().unwrap() > 0.);
    assert_eq!(
        request(Method::POST, "/stale/candidates", json!({}))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(Method::POST, &ice, json!({"candidates":[]}))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            Method::POST,
            &ice,
            json!({"candidate":"candidate:bad\nline"})
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let line = sdp
        .lines()
        .find_map(|s| s.strip_prefix("a=candidate:"))
        .unwrap();
    let candidate =
        json!({"candidate":format!("candidate:{line}"),"sdp_mid":"0","sdp_m_line_index":0});
    assert_eq!(
        request(Method::POST, &ice, candidate.clone()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        request(Method::POST, &ice, json!({"candidates":[candidate,{}]}))
            .await
            .0,
        StatusCode::OK
    );
    peer.answer_for_test(answer["sdp"].as_str().unwrap()).await;
    timeout(Duration::from_secs(10), greeted)
        .await
        .unwrap()
        .unwrap();
    timeout(Duration::from_secs(8), async {
        loop {
            let lines = sqlx::query_scalar::<_, String>(
                "SELECT text FROM messenger_messages WHERE messenger_room_id=$1
                 AND remote_message_id LIKE 'voice:%' ORDER BY created_at"
            ).bind(member.room).fetch_all(&pool).await.unwrap();
            if !lines.is_empty() {
                assert_eq!(lines, ["Hi!"]);
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    }).await.unwrap();
    for _ in 0..2 {
        assert_eq!(
            request(Method::DELETE, &current, Value::Null).await,
            (StatusCode::OK, json!({"ok":true}))
        );
    }
    assert!(
        request(Method::GET, "/active", Value::Null)
            .await
            .1
            .is_null()
    );
    assert_eq!(
        request(Method::POST, &ice, json!({})).await.0,
        StatusCode::NOT_FOUND
    );
    timeout(Duration::from_secs(8),async{
        loop{
            if sqlx::query_scalar::<_,bool>("SELECT status='COMPLETED' FROM voice_sessions WHERE 'voice-'||id::text=$1 AND messenger_room_id=$2")
                .bind(id).bind(member.room).fetch_one(&pool).await.unwrap(){break;}
            sleep(Duration::from_millis(30)).await;
        }
    }).await.unwrap();
    peer.close().await;
    handle.abort();
    provider.abort();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and ffmpeg"]
async fn postgres_chat_browser_calls_transcribe_reply_and_play_without_realtime() {
    Box::pin(pipeline_call(false)).await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and ffmpeg"]
async fn postgres_chat_browser_calls_use_the_callers_personal_connection_for_an_inactive_template()
{
    let _guard = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    Box::pin(pipeline_call(true)).await;
}

async fn pipeline_call(personal: bool) {
    crate::core::tls::install_default();
    let pool = test_pool().await;
    let (state, actor, room) = browser::tests::fixture(&pool).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let mp3 = tokio::process::Command::new("/usr/bin/ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=600:duration=0.25",
            "-f",
            "mp3",
            "pipe:1",
        ])
        .output()
        .await
        .unwrap();
    assert!(mp3.status.success());
    let bytes = mp3.stdout;
    let model = format!("synthetic-codex-sse-{}", room.simple());
    let _fixture = personal.then(|| crate::app::inference::rig::codex_test_endpoint::Fixture::loopback(
        &model, format!("{}/backend-api/codex", endpoint.trim_end_matches("/v1")),
    ));
    let app = Router::new()
        .route("/v1/audio/transcriptions", post(|body: axum::body::Bytes| async move {
            assert!(body.windows(4).any(|w| w == b"RIFF"));
            if body.windows(20).any(|w| w == 777_i16.to_le_bytes().repeat(10)) {
                return Json(json!({"text":""}));
            }
            Json(json!({"text":"Which flower?"}))
        }))
        .route("/backend-api/codex/responses", post(|headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(headers["authorization"], "Bearer synthetic-voice-access");
            assert!(body["input"].to_string().contains("Which flower?"));
            let item = json!({"type":"message","id":"msg_fixture","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":"Iris.","annotations":[]}]});
            let events = [
                json!({"type":"response.created","response":{"id":"resp_fixture","object":"response",
                    "model":body["model"],"status":"in_progress","output":[]}}),
                json!({"type":"response.output_item.added","output_index":0,"item":{
                    "type":"message","id":"msg_fixture","role":"assistant","content":[]}}),
                json!({"type":"response.output_text.delta","output_index":0,"item_id":"msg_fixture","content_index":0,"delta":"Iris."}),
                json!({"type":"response.output_item.done","output_index":0,"item":item}),
                json!({"type":"response.completed","response":{"id":"resp_fixture","object":"response",
                    "model":body["model"],"status":"completed","output":[item],
                    "usage":{"input_tokens":9,"output_tokens":4,"total_tokens":13}}}),
            ];
            let frames = events.into_iter().enumerate().map(|(i, mut event)| {
                event["sequence_number"] = json!(i);
                format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap())
            }).collect::<String>();
            ([("content-type","text/event-stream")], frames)
        }))
        .route("/v1/chat/completions", post(|Json(body): Json<Value>| async move {
            assert!(body["messages"].to_string().contains("Which flower?"));
            let last = body["messages"].as_array().unwrap().last().unwrap();
            let chunk = |delta: Value, finish: Value| json!({
                "id":"chatcmpl_synthetic", "object":"chat.completion.chunk", "created":1,
                "model":"garden", "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
            });
            let (delta, reason) = if last["role"] == "tool" {
                assert_eq!(last["tool_call_id"], "call_voice");
                assert!(last["content"].as_str().unwrap().contains("voice-"));
                (json!({"role":"assistant","content":"Iris."}), "stop")
            } else {
                assert!(body["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "voice_call_list"));
                (json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_voice","type":"function",
                    "function":{"name":"voice_call_list","arguments":"{}"}}]}), "tool_calls")
            };
            let text = chunk(delta, Value::Null);
            let stop = chunk(json!({}), json!(reason));
            ([("content-type","text/event-stream")], format!("data: {text}\n\ndata: {stop}\n\ndata: [DONE]\n\n"))
        }))
        .route("/v1/audio/speech", post(move |Json(body): Json<Value>| async move {
            assert!(matches!(body["input"].as_str(), Some("Allô ?" | "Hello?" | "Iris.")));
            ([("content-type","audio/mpeg")], bytes)
        }));
    let provider = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let agent: i32 = sqlx::query_scalar("SELECT c.agent_id FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id WHERE r.id=$1")
        .bind(room).fetch_one(&pool).await.unwrap();
    let profile: i32 = sqlx::query_scalar(r#"WITH provider AS (
        INSERT INTO llm_providers(name,base_url,provider_type,api_key) VALUES($1,$2,'openai_compatible',$3) RETURNING id
    ), model AS (
        INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities,input_text,output_text)
        SELECT id,$1,'garden','Garden','chat','["chat","speech","transcription"]',true,true FROM provider RETURNING id
    ), profile AS (
        INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id)
        SELECT $1,'Garden',now(),now(),id FROM model RETURNING id,text_low_llm_id
    ) UPDATE agents SET voice='tts:'||profile.text_low_llm_id::text,profile_id=profile.id FROM profile
      WHERE agents.id=$4 RETURNING profile.id"#)
        .bind(format!("voice-{}",Uuid::new_v4().simple())).bind(endpoint)
        .bind(state.encryption.as_ref().unwrap().encrypt("synthetic-browser-key"))
        .bind(agent).fetch_one(&pool).await.unwrap();
    let ready = async || {
        browser::profile::browser_available(
            &mut *pool.acquire().await.unwrap(),
            agent,
            actor.user.id,
            state.encryption.as_deref(),
        )
        .await
        .unwrap()
    };
    assert!(!ready().await);
    sqlx::query("UPDATE llm_profiles SET transcription_llm_id=text_low_llm_id WHERE id=$1")
        .bind(profile)
        .execute(&pool)
        .await
        .unwrap();
    assert!(ready().await);
    if personal {
        let base = crate::bridge::openai::CHATGPT_PROFILE.base_url;
        sqlx::query("WITH template AS (
            INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,is_active)
            VALUES($1,'openai-chatgpt','openai_chatgpt',$2,false) RETURNING id
        ), model AS (
            INSERT INTO llms(llm_provider_id,code,llm_name,label,is_subscription,input_text,output_text)
            SELECT id,$1,$1,'Synthetic conversation',true,true,true FROM template RETURNING id
        ) UPDATE llm_profiles SET text_low_llm_id=model.id FROM model WHERE llm_profiles.id=$3")
            .bind(&model).bind(base).bind(profile).execute(&pool).await.unwrap();
        assert!(!ready().await);
        let token = state.encryption.as_ref().unwrap().encrypt(&json!({
            "access_token":"synthetic-voice-access","expires_at":chrono::Utc::now().timestamp()+3600
        }).to_string());
        sqlx::query("INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,user_id,subscription_acknowledged,oauth_credentials)
            VALUES($1,'openai-chatgpt','openai_chatgpt',$2,$3,true,$4)")
            .bind(format!("personal-{model}")).bind(base).bind(actor.user.id).bind(token)
            .execute(&pool).await.unwrap();
        assert!(ready().await);
    }
    // Match a native direct room. Tool access requires the agent's owner,
    // while personal model access independently verifies the room locator.
    sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(room).bind(format!("chat:direct:{agent}:{}:{room}", actor.user.id))
        .execute(&pool).await.unwrap();
    sqlx::query("UPDATE agents SET user_id=$2 WHERE id=$1")
        .bind(agent).bind(actor.user.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS')")
        .bind(actor.role_id).execute(&pool).await.unwrap();
    let mut session = browser::start(&state, actor, &axum::http::HeaderMap::new(), room)
        .await
        .unwrap();
    let context = session.pipeline(if personal { "en" } else { "fr" });
    let (audio, mic, mut speaker) = transport::pair(32);
    let task = tokio::spawn(audio::pipeline::run(audio, context));
    // The speaker must be audible before the caller sends a single frame.
    timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(frame) = speaker.try_recv()
                && frame.iter().any(|s| s.unsigned_abs() > 500) { break; }
            assert!(!task.is_finished());
            sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    if !personal {
        // A false start must pause the greeting and resume it without a new turn.
        for _ in 0..8 {
            mic.send(vec![777; 480]).await.unwrap();
        }
        sleep(Duration::from_millis(150)).await;
        assert!(speaker.try_recv().is_err());
        timeout(Duration::from_secs(8), async {
            while speaker.try_recv().is_err() {
                assert!(!task.is_finished());
                sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
    }
    // Talk over the greeting with the remaining audio still queued.
    for _ in 0..15 {
        mic.send(vec![1500; 480]).await.unwrap();
    }
    sleep(Duration::from_millis(150)).await;
    assert!(speaker.try_recv().is_err(), "interrupted greeting kept playing");
    let (round, attempt) = timeout(Duration::from_secs(10), async {
        loop {
            if let Some(row) = sqlx::query_as::<_, (Uuid, Uuid)>(
                "SELECT r.id,a.id FROM conversation_rounds r JOIN conversation_round_attempts a ON a.round_id=r.id
                 WHERE r.room_id=$1 AND r.status='CLAIMED'"
            ).bind(room).fetch_optional(&pool).await.unwrap() { break row; }
            assert!(!task.is_finished(), "spoken turn was not admitted");
            sleep(Duration::from_millis(25)).await;
        }
    }).await.unwrap();
    Box::pin(crate::app::inference::worker::execute(
        attempt,
        &crate::app::inference::store::InferenceStore::new(pool.clone()),
        &pool,
        state.encryption.as_deref(),
        &CancellationToken::new(),
    ))
    .await
    .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM conversation_rounds WHERE id=$1")
        .bind(round)
        .fetch_one(&pool)
        .await
        .unwrap();
    if status != "SUCCEEDED" {
        let error = sqlx::query_scalar::<_, Option<String>>(
            "SELECT last_error FROM conversation_rounds WHERE id=$1",
        )
        .bind(round)
        .fetch_one(&pool)
        .await
        .unwrap();
        panic!("Unexpected spoken round status {status}: {error:?}");
    }
    timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(frame) = speaker.try_recv() {
                if frame.iter().any(|s| s.unsigned_abs() > 500) {
                    break;
                }
            }
            if task.is_finished() {
                let rows = sqlx::query_as::<_, (String, String)>(
                    "SELECT purpose,status FROM llm_calls WHERE agent_id=$1",
                )
                .bind(agent)
                .fetch_all(&pool)
                .await
                .unwrap();
                panic!("Audio stopped before playback: {rows:?}");
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let messages = sqlx::query_as::<_, (String, bool)>(
        "SELECT m.text, u.is_ai FROM messenger_messages m
         JOIN messenger_users u ON u.id=m.sender_messenger_user_id
         WHERE m.messenger_room_id=$1 ORDER BY m.created_at"
    ).bind(room).fetch_all(&pool).await.unwrap();
    let hello = if personal { "Hello?" } else { "Allô ?" };
    assert_eq!(messages, vec![(hello.into(), true), ("Which flower?".into(), false), ("Iris.".into(), true)]);
    drop(mic);
    task.await.unwrap().unwrap();
    session.finish(&pool, false).await.unwrap();
    provider.abort();
}
