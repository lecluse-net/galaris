use super::*;
use crate::app::{
    inference::media::{Analysis, MediaOutcome},
    inference::{
        model_admission::specialist::{self, Specialty},
        store::specialist::settle_analysis,
    },
};
use tokio::io::AsyncReadExt;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    profile: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let segments = Arc::new(AtomicUsize::new(0));
    let seen = segments.clone();
    let router = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                let payload = body["messages"].to_string();
                let answer = match seen.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        assert!(
                            payload.contains("Segment 1") && payload.contains("Recorded speech.")
                        );
                        "Private one"
                    }
                    1 => {
                        assert!(
                            payload.contains("Segment 2") && payload.contains("Recorded speech.")
                        );
                        "Private two"
                    }
                    2 => {
                        assert!(
                            payload.contains("Private one")
                                && payload.contains("Private two")
                                && !payload.contains("Recorded speech.")
                        );
                        "Private meeting synthesis"
                    }
                    _ => panic!("repeated synthesis"),
                };
                crate::app::inference::worker::tests::stream_answer("meeting", answer)
            }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    // The WAV muxer must seek back to finalize the RIFF and data lengths.
    // A streaming header makes strict decoding reject the final packet.
    let path = std::env::temp_dir().join(format!("meeting-{}.wav", Uuid::new_v4()));
    let mut wav = std::fs::OpenOptions::new()
        .create_new(true).read(true).write(true).open(&path)?;
    std::fs::remove_file(path)?;
    let status = Command::new("/usr/bin/ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=8000:duration=601",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "fd:",
        ])
        .stdout(wav.try_clone()?)
        .status()
        .await?;
    assert!(status.success());
    std::io::Seek::rewind(&mut wav)?;
    let mut data = Vec::new();
    tokio::fs::File::from_std(wav).read_to_end(&mut data).await?;
    let root = crate::core::storage::configured_file_root().unwrap();
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT u.role_id,p.id FROM agents a
        JOIN assignments u ON a.user_id=u.user_id AND u.is_default JOIN privileges p ON p.code='FILE_EDIT' WHERE a.id=$1 ON CONFLICT DO NOTHING")
        .bind(agent).execute(&mut *tx).await?;
    let provider:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
        VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id")
        .bind(format!("meeting-{}",Uuid::new_v4())).bind(endpoint).fetch_one(&mut *tx).await?;
    sqlx::query("WITH text_model AS(INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,input_text,output_text,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'meeting','Meeting','chat',true,true,1,1) RETURNING id)
        UPDATE llm_profiles SET text_standard_llm_id=(SELECT id FROM text_model) WHERE id=$3")
        .bind(provider).bind(format!("meeting-{}",Uuid::new_v4())).bind(profile).execute(&mut *tx).await?;
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: Uuid::new_v4(),
            agent_id: agent,
            name: "meeting.wav",
            media_type: "audio/wav",
            content: data,
        },
    )
    .await
    .unwrap();
    tx.commit().await?;
    let request = || {
        legacy(client,url,token,"tools/call",json!({"name":"audio_transcribe","arguments":{"file":uri,"destination":"file://","language":"en"}}))
        .timeout(std::time::Duration::from_secs(90))
    };
    // Occupy the only summary slot before the first request. The speech
    // model has its own provider and both segments must still be delivered.
    let mut tx = pool.begin().await?;
    let owner: i32 = sqlx::query_scalar("SELECT user_id FROM agents WHERE id=$1")
        .bind(agent)
        .fetch_one(&mut *tx)
        .await?;
    let stage = Specialty::AudioSegment;
    let model = specialist::select_in(&mut tx, None, agent, Some(owner), stage, None)
        .await
        .unwrap();
    let busy = Analysis::admit(&mut tx, owner, agent, stage, &model, &"a".repeat(64), None).await?;
    tx.commit().await?;
    let result = response(request(), StatusCode::OK).await;
    assert_eq!(result["result"]["isError"], false, "{result}");
    let message = result["result"]["structuredContent"]["result"]
        .as_str()
        .unwrap();
    let partial = message
        .split_whitespace()
        .filter_map(managed::file_id)
        .collect::<Vec<_>>();
    assert_eq!(partial.len(), 1);
    assert!(!message.contains("Recorded speech."));
    assert_eq!(segments.load(Ordering::SeqCst), 0);
    let mut tx = pool.begin().await?;
    let mut file = managed::open_owned(&mut tx, &root, agent, partial[0])
        .await
        .unwrap();
    let mut text = String::new();
    file.file.read_to_string(&mut text).await?;
    assert!(text.contains("Segment 2"));
    assert_eq!(text.matches("Recorded speech.").count(), 2);
    settle_analysis(
        &mut tx,
        busy.id(),
        agent,
        stage,
        MediaOutcome::Cancelled(None),
        None,
    )
    .await?;
    tx.commit().await?;

    // Once capacity is available only synthesis is missing. The caller also
    // checks that the two speech calls were paid for exactly once.
    let mut first = None;
    for _ in 0..2 {
        let result = response(request(), StatusCode::OK).await;
        assert_eq!(result["result"]["isError"], false, "{result}");
        let message = result["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap();
        assert!(!message.contains("Private") && !message.contains("Recorded speech."));
        let ids = message
            .split_whitespace()
            .filter_map(managed::file_id)
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], partial[0]);
        assert_eq!(first.get_or_insert(ids.clone()), &ids);
        let mut tx = pool.begin().await?;
        for (index, id) in ids.into_iter().enumerate() {
            let mut file = managed::open_owned(&mut tx, &root, agent, id)
                .await
                .unwrap();
            let mut text = String::new();
            file.file.read_to_string(&mut text).await?;
            if index == 0 {
                assert!(text.contains("Segment 2") && text.matches("Recorded speech.").count() == 2)
            } else {
                assert_eq!(text.trim(), "Private meeting synthesis")
            }
        }
        tx.commit().await?;
        assert_eq!(segments.load(Ordering::SeqCst), 3);
    }
    let paid:(i64,i64,bool)=sqlx::query_as("SELECT count(*),sum(input_tokens+output_tokens)::bigint,bool_and(cost>0)
        FROM llm_calls WHERE agent_id=$1 AND purpose IN ('audio.segment_summary','audio.final_synthesis') AND status='completed'")
        .bind(agent).fetch_one(pool).await?;
    assert_eq!(paid, (3, 30, true));
    server.abort();
    Ok(())
}
