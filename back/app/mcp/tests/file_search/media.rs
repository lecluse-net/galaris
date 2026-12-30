use super::*;
use axum::{Json, Router, routing::post};
use tokio::process::Command;
#[path = "media/long.rs"]
mod long;

async fn generate(kind: &str) -> Vec<u8> {
    let mut ffmpeg = Command::new("/usr/bin/ffmpeg");
    ffmpeg.args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"]);
    if kind == "audio" {
        ffmpeg.args([
            "sine=frequency=440:duration=1",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
        ]);
    } else {
        ffmpeg.args([
            "color=c=red:s=64x64:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-c:a",
            "aac",
            "-c:v",
            "mpeg4",
            "-movflags",
            "frag_keyframe+empty_moov",
            "-f",
            "mp4",
        ]);
    }
    let answer = ffmpeg.arg("pipe:1").output().await.unwrap();
    assert!(
        answer.status.success(),
        "{:?}",
        String::from_utf8_lossy(&answer.stderr)
    );
    answer.stdout
}

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    profile: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let root = crate::core::storage::configured_file_root().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let requests = count.clone();
    let speech = Arc::new(AtomicUsize::new(0));
    let calls = speech.clone();
    let provider=Router::new().route("/v1/chat/completions",post(move |Json(body):Json<Value>|async move{
        assert!(!body.to_string().contains("file://"));
        let parts=&body["messages"][0]["content"];
        match requests.fetch_add(1,Ordering::SeqCst){
            0=>assert_eq!(parts[1]["input_audio"]["format"],"mp3"),
            1=>{
                assert!(parts[1]["video_url"]["url"].as_str().unwrap().starts_with("data:video/mp4;base64,"));
                assert!(parts[0]["text"].as_str().unwrap().contains("Synthetic captions"));
            }
            2=>assert!(parts[0]["text"].as_str().unwrap().contains("Recorded speech")),
            _=>panic!("duplicate media analysis")
        }
        Json(json!({"choices":[{"message":{"content":"Synthetic finding"}}],"usage":{"cost":0.001}}))
    })).route("/v1/audio/transcriptions",post(move|Json(body):Json<Value>|{
        let calls=calls.clone();
        async move{
            assert_eq!(body["model"],"synthetic-asr");
            assert_eq!(body["input_audio"]["format"],"mp3");
            calls.fetch_add(1,Ordering::SeqCst);
            Json(json!({"text":"Recorded speech.","usage":{"input_tokens":8,"output_tokens":4}}))
        }
    })).layer(axum::extract::DefaultBodyLimit::max(16_000_000));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, provider).await.unwrap() });
    let audio = generate("audio").await;
    let video = generate("video").await;
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('multimedia','Multimedia','','{}')
        ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code='multimedia' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    let tag = Uuid::new_v4();
    let provider:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key,max_concurrent_calls,is_active)
        VALUES($1,'openrouter','openai_compatible',$2,'synthetic-key',1,true) RETURNING id").bind(format!("media-{tag}")).bind(endpoint).fetch_one(&mut *tx).await?;
    sqlx::query("WITH specialist AS(INSERT INTO llms(llm_provider_id,code,llm_name,label,input_audio,input_video,service_capabilities)
          VALUES($1,$2,'synthetic-media','Synthetic media',true,true,'[\"audio_understanding\",\"video_understanding\"]') RETURNING id)
        UPDATE llm_profiles SET audio_llm_id=(SELECT id FROM specialist),video_llm_id=(SELECT id FROM specialist) WHERE id=$3")
        .bind(provider).bind(format!("media-{tag}")).bind(profile).execute(&mut *tx).await?;
    sqlx::query("WITH asr AS(INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,input_audio,output_text,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'synthetic-asr','Synthetic ASR','transcription',true,true,1,1) RETURNING id)
        UPDATE llm_profiles SET transcription_llm_id=(SELECT id FROM asr) WHERE id=$3")
        .bind(provider).bind(format!("speech-{tag}")).bind(profile).execute(&mut *tx).await?;
    let mut uris = Vec::new();
    for (name, media_type, content) in [
        ("tone.wav", "audio/wav", audio),
        ("color.mp4", "video/mp4", video),
        (
            "captions.srt",
            "text/plain",
            b"1\n00:00:00,000 --> 00:00:00,900\nSynthetic captions\n".to_vec(),
        ),
        ("broken.wav", "audio/wav", b"invalid".to_vec()),
    ] {
        uris.push(
            managed::create(
                &mut tx,
                &root,
                managed::Create {
                    id: Uuid::new_v4(),
                    agent_id: agent,
                    name,
                    media_type,
                    content,
                },
            )
            .await
            .unwrap(),
        );
    }
    tx.commit().await?;
    let call = |name: &str, args: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args}),
        )
    };
    let listen = || call("audio_listen", json!({"uri":uris[0]}));
    let bad = response(call("audio_listen", json!({"uri":uris[3]})), StatusCode::OK).await;
    assert_eq!(bad["result"]["isError"], true);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    for cost in [0.001, 0.] {
        let result = response(listen(), StatusCode::OK).await;
        let answer = &result["result"]["structuredContent"];
        assert_eq!(answer["analysis"], "Synthetic finding", "{result}");
        assert_eq!(answer["cost"], cost);
    }
    let watch = || call("video_read", json!({"uri":uris[1],"subtitles_uri":uris[2]}));
    let result = response(watch(), StatusCode::OK).await;
    let answer = &result["result"]["structuredContent"];
    assert_eq!(
        answer["transcript"]["source"], "external_subtitles",
        "{result}"
    );
    assert_eq!(answer["transcript"]["status"], "available");
    let repeated = response(watch(), StatusCode::OK).await;
    assert_eq!(repeated["result"]["structuredContent"]["cost"], 0.0);
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
        .bind(managed::file_id(&uris[2]).unwrap())
        .execute(pool)
        .await?;
    let denied = response(watch(), StatusCode::OK).await;
    assert_eq!(denied["result"]["isError"], true);
    assert!(!denied.to_string().contains("Synthetic captions"));
    assert_eq!(speech.load(Ordering::SeqCst), 0);
    for cost in [0.001, 0.] {
        let result = response(call("video_read", json!({"uri":uris[1]})), StatusCode::OK).await;
        let answer = &result["result"]["structuredContent"];
        assert_eq!(answer["transcript"]["source"], "speech_to_text", "{result}");
        assert_eq!(answer["cost"], cost);
    }
    assert_eq!(speech.load(Ordering::SeqCst), 1);
    Box::pin(long::exercise(pool, client, url, token, agent, profile)).await?;
    assert_eq!(speech.load(Ordering::SeqCst), 3);
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    let denied = response(listen(), StatusCode::OK).await;
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(count.load(Ordering::SeqCst), 3);
    let paid:(i64,f64)=sqlx::query_as("SELECT count(*),sum(cost)::float8 FROM llm_calls
        WHERE agent_id=$1 AND purpose IN ('multimedia.audio_read','multimedia.video_read') AND status='completed'")
        .bind(agent).fetch_one(pool).await?;
    assert_eq!(paid, (3, 0.003));
    let stt: (i64, bool) = sqlx::query_as(
        "SELECT count(*),coalesce(bool_and(cost>0),false) FROM llm_calls
        WHERE agent_id=$1 AND purpose='audio.transcription' AND status='completed'",
    )
    .bind(agent)
    .fetch_one(pool)
    .await?;
    assert_eq!(stt, (3, true));
    server.abort();
    Ok(())
}
