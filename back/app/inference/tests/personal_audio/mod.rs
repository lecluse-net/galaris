use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{body::Bytes, extract::State};
use sqlx::PgPool;
use uuid::Uuid;

use super::*;
use crate::app::{inference::inference_router::ownership_tests::token, llm::provider_resources};

#[test]
fn audio_usage_never_invents_tokens_for_duration_only() {
    let unknown = super::super::audio_transport::usage(&json!({"type":"duration","seconds":8}));
    assert_eq!(unknown, Usage::default());
    let partial = super::super::audio_transport::usage(&json!({"input_tokens":11}));
    assert_eq!(partial.input_tokens, 11);
    assert_eq!(
        partial.token_quality,
        crate::app::inference::contracts::UsageQuality::Partial
    );
    assert!(AudioFormat::from_mime(" audio/ogg; codecs=opus").is_some());
    assert!(AudioFormat::from_mime("application/octet-stream").is_none());
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_personal_transcription_uses_personal_model_and_budget() {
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
    let (person, credential) = token(&pool, "dictation", false).await;
    let (manager, monitor) = token(&pool, "audio-monitor", true).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT a.role_id,p.id FROM public.assignments a
         JOIN public.privileges p ON p.code='LLM_CALL_ACCESS' WHERE a.user_id IN ($1,$2)",
    )
    .bind(manager)
    .bind(person)
    .execute(&pool)
    .await
    .unwrap();
    let marker = Uuid::new_v4();
    let seen = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream=tokio::spawn(axum::serve(listener,Router::new().route("/v1/audio/transcriptions",post(
        |State((count,gate)):State<(Arc<AtomicUsize>,Arc<tokio::sync::Semaphore>)>,headers:HeaderMap,bytes:Bytes|async move{
            if count.fetch_add(1,Ordering::SeqCst)==0 {
                gate.acquire().await.unwrap().forget();
            }
            let text=String::from_utf8_lossy(&bytes);
            assert_eq!(headers["authorization"],"Bearer synthetic-asr-provider-key");
            assert!(text.contains("filename=\"dictation.wav\""));
            assert!(text.contains("synthetic-personal-asr"));
            assert!(!text.contains("untrusted-model-override"));
            assert!(text.contains("\r\n\r\nfr\r\n"));
            let mut response_headers=HeaderMap::new();
            response_headers.insert("x-request-id",HeaderValue::from_static("synthetic-asr-receipt"));
            (response_headers,Json(json!({"text":" Transcription synthétique. ","usage":{"input_tokens":11,"output_tokens":5}})))
        }
    )).with_state((seen.clone(),gate.clone()))).into_future());
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,api_key,max_concurrent_calls)
        VALUES($1,$2,'synthetic-asr-provider-key',1) RETURNING id",
    )
    .bind(format!("Synthetic ASR {marker}"))
    .bind(&base)
    .fetch_one(&pool)
    .await
    .unwrap();
    let model:i32=sqlx::query_scalar("INSERT INTO public.llms(llm_provider_id,code,llm_name,label,
        primary_capability,service_capabilities,input_text,input_audio,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'synthetic-personal-asr','Synthetic dictation','transcription','[\"transcription\"]',false,true,1,1) RETURNING id")
        .bind(provider).bind(format!("dictation-{marker}")).fetch_one(&pool).await.unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,transcription_llm_id)
        VALUES($1,$1,now(),now(),$2) RETURNING id",
    )
    .bind(format!("dictation-{marker}"))
    .bind(model)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.user_llm_preferences(user_id,profile_id) VALUES($1,$2)")
        .bind(person)
        .bind(profile)
        .execute(&pool)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/llm/me/transcription",
        listener.local_addr().unwrap()
    );
    let calls = format!("http://{}/api/llm-calls", listener.local_addr().unwrap());
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let app = routes().merge(crate::app::inference::call_router::routes());
    let api = tokio::spawn(axum::serve(listener, app.with_state(state)).into_future());
    let client = provider_resources::client().unwrap();
    let send = |mime: &str| {
        let file = reqwest::multipart::Part::bytes(b"RIFF-synthetic-audio-marker".to_vec())
            .file_name("untrusted-filename.wav")
            .mime_str(mime)
            .unwrap();
        client
            .post(&endpoint)
            .bearer_auth(&credential)
            .multipart(
                reqwest::multipart::Form::new()
                    .text("language", "fr-FR")
                    .text("model", "untrusted-model-override")
                    .part("file", file),
            )
            .send()
    };

    let current = send("audio/wav");
    tokio::pin!(current);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while seen.load(Ordering::SeqCst)==0 {
            tokio::select! {
                early = &mut current => panic!("transcription stopped before provider release: {:?}", early.map(|r| r.status())),
                _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
            }
        }
    }).await.unwrap();
    // A caller whose grant vanishes while queued cannot spend its former authorization.
    let revoked = send("audio/wav");
    tokio::pin!(revoked);
    tokio::select! {
        early = &mut revoked => panic!("a saturated provider must queue a transcription: {:?}", early.map(|r| r.status())),
        _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
    }
    sqlx::query("UPDATE public.user_tokens SET enabled=false WHERE user_id=$1")
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), revoked)
            .await
            .unwrap()
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    sqlx::query("UPDATE public.user_tokens SET enabled=true WHERE user_id=$1")
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    let next = send("audio/wav");
    tokio::pin!(next);
    tokio::select! {
        early = &mut next => panic!("a saturated provider must queue the second transcription: {:?}", early.map(|r| r.status())),
        _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
    }
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    gate.add_permits(1);
    let response = current.await.unwrap();
    let other = tokio::time::timeout(std::time::Duration::from_secs(5), next)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(other.status(), StatusCode::OK);
    assert_ne!(
        other.headers()["x-galaris-llm-call-id"],
        response.headers()["x-galaris-llm-call-id"]
    );
    assert_eq!(response.status(), StatusCode::OK);
    let id: Uuid = response.headers()["x-galaris-llm-call-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let payload: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(payload, json!({"text":"Transcription synthétique."}));
    let row:(i32,i32,String,String,Option<String>,bool,i32,i32,f64)=sqlx::query_as(
        "SELECT requester_user_id,llm_id,purpose,status,upstream_request_id,stream,input_tokens,output_tokens,cost
         FROM public.llm_calls WHERE id=$1").bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(
        row,
        (
            person,
            model,
            "audio.transcription".into(),
            "completed".into(),
            Some("synthetic-asr-receipt".into()),
            false,
            11,
            5,
            0.000016
        )
    );
    let events: Vec<Value> =
        sqlx::query_scalar("SELECT payload FROM public.llm_call_events WHERE call_id=$1")
            .bind(id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        !events
            .iter()
            .any(|row| row.to_string().contains("synthetic-audio-marker")
                || row.to_string().contains("untrusted-filename")
                || row.to_string().contains("Transcription synthétique."))
    );
    let response: String = sqlx::query_scalar("SELECT response_text FROM llm_calls WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(response.is_empty());
    #[cfg(target_os = "linux")]
    {
        use crate::app::inference::store::files;
        use std::{fs::File, time::{Duration, SystemTime}};

        // A detached call has no inference row. The transcript outlives the
        // orphan grace period until archival, then only billing can be read.
        File::open(files::RunDir::existing(id).unwrap().path())
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(2 * 86400))
            .unwrap();
        let now = chrono::Utc::now();
        assert_eq!(files::prune_one(&pool, id, now).await.unwrap(), 0);
        let detail = |token: &str| client.get(format!("{calls}/{id}")).bearer_auth(token).send();
        assert_eq!(detail(&credential).await.unwrap().status(), StatusCode::NOT_FOUND);
        let trace: Value = detail(&monitor).await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(trace["response_text"], payload["text"]);
        for secret in ["synthetic-audio-marker", "synthetic-asr-provider-key", "untrusted-filename"] {
            assert!(!trace.to_string().contains(secret));
        }
        let archived: uuid::Uuid = sqlx::query_scalar(concat!(
            "WITH policy AS (SELECT clock_timestamp() + interval '1 minute' AS cutoff,
                                    $1::uuid AS target, NULL::integer AS actor),
                  supervisable_calls AS (SELECT $1::uuid AS id) ",
            include_str!("../../call_retention.sql"),
            include_str!("../../call_archive.sql")
        ))
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(archived, id);
        let archived: Value = detail(&monitor).await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(archived["response_text"], "");
        assert_eq!(archived["cost"], row.8);
        assert_eq!(files::prune_one(&pool, id, now).await.unwrap(), 1);
        assert!(files::RunDir::existing(id).is_err());
    }
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.llm_provider_permits WHERE call_id=$1)"
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    assert_eq!(
        send("image/png").await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    sqlx::query("UPDATE public.llm_profiles SET transcription_llm_id=NULL WHERE id=$1")
        .bind(profile)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send("audio/wav").await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    sqlx::query("UPDATE public.llm_profiles SET transcription_llm_id=$2 WHERE id=$1")
        .bind(profile)
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.llm_user_budgets SET monthly_limit=0 WHERE user_id=$1")
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send("audio/wav").await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(seen.load(Ordering::SeqCst), 2);
    api.abort();
    upstream.abort();
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_personal_speech_reads_only_editorial_text_and_returns_offsets() {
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
    let (person, credential) = token(&pool, "read-aloud", false).await;
    let (other, _) = token(&pool, "other-speech", false).await;
    let marker = Uuid::new_v4();
    let seen = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = tokio::spawn(
        axum::serve(
            listener,
            Router::new()
                .route(
                    "/v1/audio/speech",
                    post(
                        |State(count): State<Arc<AtomicUsize>>,
                         headers: HeaderMap,
                         Json(data): Json<Value>| async move {
                            count.fetch_add(1, Ordering::SeqCst);
                            assert_eq!(
                                headers["authorization"],
                                "Bearer synthetic-tts-provider-key"
                            );
                            assert_eq!(data["model"], "gpt-4o-mini-tts");
                            assert_eq!(data["voice"], "alloy");
                            assert_eq!(data["input"], "Bonjour & 音声\nligne");
                            assert_eq!(data["response_format"], "mp3");
                            let mut response_headers = HeaderMap::new();
                            response_headers
                                .insert("content-type", HeaderValue::from_static("audio/mpeg"));
                            response_headers.insert(
                                "x-request-id",
                                HeaderValue::from_static("synthetic-tts-receipt"),
                            );
                            (response_headers, b"ID3synthetic".as_slice())
                        },
                    ),
                )
                .route("/francecentral/cognitiveservices/v1",post(|State(count):State<Arc<AtomicUsize>>,headers:HeaderMap,ssml:String|async move{
                    count.fetch_add(1,Ordering::SeqCst);
                    assert_eq!(headers["content-type"],"application/ssml+xml");
                    assert_eq!(headers["ocp-apim-subscription-key"],"synthetic-tts-provider-key");
                    assert_eq!(headers["x-microsoft-outputformat"],"audio-24khz-48kbitrate-mono-mp3");
                    assert_eq!(headers["user-agent"],"Galaris");
                    assert!(headers.get("authorization").is_none());
                    assert_eq!(ssml,"<speak version=\"1.0\" xml:lang=\"fr-FR\"><voice name=\"fr-FR-AliceNeural\"><prosody rate=\"+0%\" pitch=\"+0st\">Bonjour &amp; 音声\nligne</prosody></voice></speak>");
                    b"ID3azure".as_slice()
                }))
                .with_state(seen.clone()),
        )
        .into_future(),
    );

    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,api_key)
        VALUES($1,$2,'synthetic-tts-provider-key') RETURNING id",
    )
    .bind(format!("Synthetic speech {marker}"))
    .bind(&base)
    .fetch_one(&pool)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,
        resource_type,primary_capability,service_capabilities)
        VALUES($1,$2,'voice:alloy','Synthetic voice','voice','speech','[\"speech\"]') RETURNING id",
    )
    .bind(provider)
    .bind(format!("speech-{marker}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.user_llm_preferences(user_id,voice_llm_id) VALUES($1,$2)")
        .bind(person)
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/llm/me/speech",
        listener.local_addr().unwrap()
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let api = tokio::spawn(axum::serve(listener, routes().with_state(state)).into_future());
    let client = provider_resources::client().unwrap();
    let html = "<p>Bonjour &amp; 音声<br>ligne</p><script>doNotRead()</script>";
    let send = |offset: usize| {
        client
            .post(&endpoint)
            .bearer_auth(&credential)
            .json(&json!({"html":html,"offset":offset,"model":"untrusted-override"}))
            .send()
    };

    let response = send(0).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let id: Uuid = response.headers()["x-galaris-llm-call-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(response.headers()["content-type"], "audio/mpeg");
    assert_eq!(response.headers()["x-speech-done"], "true");
    let next: usize = response.headers()["x-next-offset"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(next, "Bonjour & 音声\nligne".chars().count());
    assert_eq!(response.bytes().await.unwrap().as_ref(), b"ID3synthetic");
    let row: (i32, i32, String, String, Option<String>, String) = sqlx::query_as(
        "SELECT requester_user_id,llm_id,purpose,status,upstream_request_id,effective_model
         FROM public.llm_calls WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            person,
            model,
            "audio.speech".into(),
            "completed".into(),
            Some("synthetic-tts-receipt".into()),
            "gpt-4o-mini-tts".into()
        )
    );
    let events: Vec<Value> =
        sqlx::query_scalar("SELECT payload FROM public.llm_call_events WHERE call_id=$1")
            .bind(id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        !events
            .iter()
            .any(|row| row.to_string().contains("Bonjour")
                || row.to_string().contains("ID3synthetic"))
    );
    assert_eq!(send(next).await.unwrap().status(), StatusCode::BAD_REQUEST);
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    let azure_base = base.replace("/v1", "/{region}/cognitiveservices/");
    sqlx::query("UPDATE public.llm_providers SET catalog_code='azure-speech',provider_type='azure_speech',configuration='{\"region\":\" FranceCentral \"}',base_url=$2,user_id=$3 WHERE id=$1")
        .bind(provider).bind(azure_base).bind(other).execute(&pool).await.unwrap();
    sqlx::query("UPDATE public.llms SET llm_name='voice:fr-FR-AliceNeural' WHERE id=$1")
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    assert!(send(0).await.unwrap().status().is_client_error());
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    sqlx::query("UPDATE public.llm_providers SET user_id=$2 WHERE id=$1")
        .bind(provider)
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    let reply = send(0).await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    let azure_id: Uuid = reply.headers()["x-galaris-llm-call-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(id, azure_id);
    assert_eq!(reply.bytes().await.unwrap().as_ref(), b"ID3azure");
    let stored:(i32,i32,String,bool)=sqlx::query_as("SELECT requester_user_id,llm_id,status,NOT EXISTS(SELECT FROM public.llm_provider_permits WHERE call_id=$1) FROM public.llm_calls WHERE id=$1").bind(azure_id).fetch_one(&pool).await.unwrap();
    assert_eq!(stored, (person, model, "completed".to_string(), true));
    assert_eq!(seen.load(Ordering::SeqCst), 2);
    api.abort();
    upstream.abort();
}
