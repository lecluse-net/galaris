use super::*;
use axum::extract::Multipart;
use reqwest::multipart::{Form, Part};
use std::sync::atomic::{AtomicUsize, Ordering};

const AUDIO: &[u8] = b"synthetic-webm-private-segment";
const TRANSCRIPT: &str = "Les lilas ouvrent au printemps.";

async fn transcribe(State(calls): State<Arc<AtomicUsize>>, mut form: Multipart) -> Response {
    calls.fetch_add(1, Ordering::SeqCst);
    let mut audio = None;
    let mut language = None;
    let mut model = None;
    while let Some(field) = form.next_field().await.unwrap() {
        match field.name() {
            Some("file") => {
                assert!(matches!(
                    (field.file_name(), field.content_type()),
                    (Some("dictation.webm"), Some("audio/webm"))
                        | (Some("dictation.wav"), Some("audio/wav"))
                ));
                audio = Some(field.bytes().await.unwrap());
            }
            Some("language") => language = Some(field.text().await.unwrap()),
            Some("model") => model = Some(field.text().await.unwrap()),
            _ => {}
        }
    }
    assert_eq!(language.as_deref(), Some("fr"));
    assert_eq!(model.as_deref(), Some("synthetic-agent-asr"));
    let audio = audio.unwrap();
    let text = match audio.as_ref() {
        b"synthetic-failure" => return StatusCode::BAD_REQUEST.into_response(),
        b"synthetic-silence" => "",
        data if data.len() == 2_100_001 && data.iter().all(|v| *v == 0) => TRANSCRIPT,
        other => {
            assert_eq!(other, AUDIO);
            TRANSCRIPT
        }
    };
    Json(json!({"text":text,"usage":{"input_tokens":2,"output_tokens":3}})).into_response()
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_dictation_uses_room_agent_and_preserves_transient_audio_privacy() {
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
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider = Router::new()
        .route("/v1/audio/transcriptions", post(transcribe))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(calls.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });

    let room = Uuid::new_v4();
    let (owner, email) = new_user(&pool, &format!("dictate-{room}")).await;
    let (other, other_email) = new_user(&pool, &format!("other-{room}")).await;
    let (agent, _, _, _) = create_room(&pool, room, owner, &base).await;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES ($1) RETURNING id")
        .bind(format!("dictate-{room}"))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO assignments(user_id,role_id,is_default) VALUES ($1,$2,true),($3,$2,true)",
    )
    .bind(owner)
    .bind(role)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='CHAT_ACCESS'",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    let provider_id: i32 = sqlx::query_scalar(
        "UPDATE llm_providers SET api_key='synthetic-asr-key' WHERE id=(
           SELECT m.llm_provider_id FROM agents a JOIN llm_profiles p ON a.profile_id=p.id
           JOIN llms m ON p.text_low_llm_id=m.id WHERE a.id=$1) RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,
         service_capabilities,input_text,input_audio,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'synthetic-agent-asr','Dictation','transcription','[\"transcription\"]',false,true,1,1) RETURNING id")
        .bind(provider_id).bind(format!("dictate-{room}")).fetch_one(&pool).await.unwrap();
    // The user's own profile has no transcription model. The room must select the agent's.
    sqlx::query(
        "WITH personal AS (
           INSERT INTO llm_profiles(code,label,created_at,updated_at)
           VALUES ($1,'Personal profile',now(),now()) RETURNING id
         ) INSERT INTO user_llm_preferences(user_id,profile_id) SELECT $2,id FROM personal",
    )
    .bind(format!("personal-{room}"))
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let sender = token(owner, &email, role, &key);
    let outsider = token(other, &other_email, role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/chat/rooms/{room}/dictation",
        listener.local_addr().unwrap()
    );
    let api = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let send = |bearer: &str, mime: &str, bytes: &[u8]| {
        let audio = Part::bytes(bytes.to_vec())
            .file_name("private-name.webm")
            .mime_str(mime)
            .unwrap();
        client
            .post(&endpoint)
            .bearer_auth(bearer)
            .multipart(Form::new().part("audio", audio).text("language", "fr-FR"))
            .send()
    };
    let webm = "audio/webm;codecs=opus";
    assert_eq!(
        send(&sender, webm, AUDIO).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='CHAT_SEND'",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        send(&sender, webm, AUDIO).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    sqlx::query("UPDATE llm_profiles SET transcription_llm_id=$2 WHERE id=(SELECT profile_id FROM agents WHERE id=$1)")
        .bind(agent).bind(model).execute(&pool).await.unwrap();

    assert_eq!(
        send(&outsider, webm, AUDIO).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&sender, "text/plain", AUDIO).await.unwrap().status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        send(&sender, webm, &[]).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        send(&sender, "audio/wav", AUDIO).await.unwrap().status(),
        StatusCode::OK
    );
    let response = send(&sender, webm, &vec![0; 2_100_001]).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(body, json!({"text":TRANSCRIPT}));
    for (audio, expected) in [(AUDIO, TRANSCRIPT), (b"synthetic-silence", "")] {
        let response = send(&sender, webm, audio).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(body, json!({"text":expected}));
    }
    assert_eq!(
        send(&sender, webm, b"synthetic-failure")
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_GATEWAY
    );
    sqlx::query(
        "INSERT INTO llm_user_budgets(user_id,monthly_limit) VALUES ($1,0)
         ON CONFLICT(user_id) DO UPDATE SET monthly_limit=0",
    )
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        send(&sender, webm, AUDIO).await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(calls.load(Ordering::SeqCst), 5);

    let counts:(i64,i64,i64)=sqlx::query_as(
        "SELECT count(*), count(*) FILTER(WHERE status='completed' AND input_tokens=2 AND output_tokens=3
         AND abs(cost-0.000005)<1e-10),count(*) FILTER(WHERE status='failed')
         FROM llm_calls WHERE requester_user_id=$1 AND agent_id=$2 AND llm_id=$3 AND purpose='audio.transcription'")
        .bind(owner).bind(agent).bind(model).fetch_one(&pool).await.unwrap();
    assert_eq!(counts, (5, 4, 1));
    let receipts: Vec<String> = sqlx::query_scalar(
        "SELECT row_to_json(c)::text || coalesce(e.payload::text,'')
         FROM llm_calls c LEFT JOIN llm_call_events e ON c.id=e.call_id WHERE c.agent_id=$1",
    )
    .bind(agent)
    .fetch_all(&pool)
    .await
    .unwrap();
    for row in receipts {
        for private in [
            "private-name.webm",
            "synthetic-webm-private-segment",
            TRANSCRIPT,
        ] {
            assert!(!row.contains(private));
        }
    }
    let effects:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM messenger_messages WHERE messenger_room_id=$1)
           OR EXISTS(SELECT FROM llm_provider_permits p JOIN llm_calls c ON c.id=p.call_id WHERE c.agent_id=$2)")
        .bind(room).bind(agent).fetch_one(&pool).await.unwrap();
    assert!(!effects);
    server.abort();
    upstream.abort();
}
