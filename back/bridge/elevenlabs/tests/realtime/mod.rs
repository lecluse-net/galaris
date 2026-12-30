use super::*;
use tokio::{
    net::TcpListener,
    time::{Duration, timeout},
};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::handshake::server::{Request, Response},
};

async fn accept(listener: TcpListener, expected: &'static str) -> WebSocketStream<TcpStream> {
    let (tcp, _) = listener.accept().await.unwrap();
    accept_hdr_async(tcp, move |request: &Request, response: Response| {
        assert_eq!(request.headers()["xi-api-key"], "synthetic-only");
        assert_eq!(request.uri().path_and_query().unwrap().as_str(), expected);
        Ok(response)
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn elevenlabs_flash_delivers_pcm_before_more_text_and_rejects_bad_audio() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move {
        let mut ws=accept(listener,"/v1/text-to-speech/test/stream-input?model_id=eleven_flash_v2_5&output_format=pcm_24000&auto_mode=true&inactivity_timeout=180&apply_text_normalization=auto&language_code=fr").await;
        assert_eq!(
            read(&mut ws).await.unwrap(),
            json!({"text":" ","voice_settings":{"speed":1.0}})
        );
        assert_eq!(read(&mut ws).await.unwrap(), json!({"text":"Hello "}));
        send(&mut ws, json!({"audio":"AQI="})).await.unwrap();
        assert_eq!(read(&mut ws).await.unwrap(), json!({"text":"world "}));
        assert_eq!(read(&mut ws).await.unwrap(), json!({"text":""}));
        send(&mut ws, json!({"audio":"bad audio!","isFinal":true}))
            .await
            .unwrap();
    });
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<String>(2);
    let segments = async_stream::stream! {while let Some(text)=receiver.recv().await{yield text;}};
    let audio = synthesize(
        &base,
        "synthetic-only",
        "voice:test",
        Options {
            language: "FR-fr",
            ..Default::default()
        },
        segments,
    );
    tokio::pin!(audio);
    sender.send(" Hello  ".into()).await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), audio.next()).await.unwrap(),
        Some(Ok(vec![1, 2]))
    );
    sender.send(" ".into()).await.unwrap();
    sender.send("world".into()).await.unwrap();
    drop(sender);
    assert_eq!(audio.next().await, Some(Err(Error::Protocol)));
    assert_eq!(audio.next().await, None);
    provider.await.unwrap();
}

#[tokio::test]
async fn elevenlabs_scribe_shares_a_turn_across_segments_without_replaying_silence() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move {
        let mut ws=accept(listener,"/v1/speech-to-text/realtime?model_id=scribe_v2_realtime&audio_format=pcm_16000&commit_strategy=manual&language_code=fr").await;
        send(&mut ws, json!({"message_type":"session_started"}))
            .await
            .unwrap();
        for (i, text) in ["confirmed", "second", "ignored", "next"]
            .into_iter()
            .enumerate()
        {
            for j in 0..if i == 0 { 200 } else { 1 } {
                let chunk = read(&mut ws).await.unwrap();
                assert_eq!(chunk["message_type"], "input_audio_chunk");
                assert_eq!(
                    STANDARD
                        .decode(chunk["audio_base_64"].as_str().unwrap())
                        .unwrap()
                        .len(),
                    3200
                );
                if j == 0 {
                    for _ in 0..2 {
                        send(
                            &mut ws,
                            json!({"message_type":"partial_transcript","text":"partial"}),
                        )
                        .await
                        .unwrap();
                    }
                }
            }
            assert_eq!(read(&mut ws).await.unwrap()["commit"], true);
            send(
                &mut ws,
                json!({"message_type":"committed_transcript","text":text}),
            )
            .await
            .unwrap();
        }
        assert_eq!(read(&mut ws).await.unwrap()["commit"], true);
        send(
            &mut ws,
            json!({"message_type":"committed_transcript","text":42}),
        )
        .await
        .unwrap();
    });
    let (sender, mut rx) = tokio::sync::mpsc::channel(16);
    let audio = async_stream::stream! {while let Some(chunk)=rx.recv().await{yield chunk;}};
    let transcript = transcribe(
        &base,
        "synthetic-only",
        "scribe_v2_realtime",
        "FR-fr",
        16000,
        1,
        audio,
    )
    .unwrap();
    tokio::pin!(transcript);
    let pcm = |n, speech_detected| Input::Audio {
        pcm: vec![0; n],
        speech_detected,
    };
    sender.send(pcm(1600, true)).await.unwrap();
    sender.send(pcm(1600, true)).await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), transcript.next())
            .await
            .unwrap(),
        Some(Ok(Transcript::Partial("partial".into())))
    );
    let send_rest = tokio::spawn(async move {
        sender.send(pcm(3200 * 199, true)).await.unwrap();
        for speech in [true, false, true] {
            sender.send(pcm(3200, speech)).await.unwrap();
            sender.send(Input::Commit).await.unwrap();
        }
        sender.send(pcm(100, true)).await.unwrap();
        sender.send(Input::Commit).await.unwrap();
    });
    for expected in [
        Transcript::Partial("confirmed".into()),
        Transcript::Partial("confirmed partial".into()),
        Transcript::Partial("confirmed second".into()),
        Transcript::Committed("confirmed second".into()),
        Transcript::Committed(String::new()),
        Transcript::Partial("partial".into()),
        Transcript::Partial("next".into()),
        Transcript::Committed("next".into()),
    ] {
        assert_eq!(
            timeout(Duration::from_secs(3), transcript.next())
                .await
                .unwrap(),
            Some(Ok(expected))
        );
    }
    assert_eq!(transcript.next().await, Some(Err(Error::Protocol)));
    assert_eq!(transcript.next().await, None);
    send_rest.await.unwrap();
    provider.await.unwrap();
}

#[tokio::test]
async fn provider_commit_keeps_a_large_transcript_until_the_manual_end_of_turn() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move {
        let mut ws = accept(listener, "/v1/speech-to-text/realtime?model_id=scribe_v2_realtime&audio_format=pcm_16000&commit_strategy=manual").await;
        send(&mut ws, json!({"message_type":"session_started"}))
            .await
            .unwrap();
        assert_eq!(
            read(&mut ws).await.unwrap()["message_type"],
            "input_audio_chunk"
        );
        send(
            &mut ws,
            json!({"message_type":"committed_transcript","text":"x".repeat(1_048_577)}),
        )
        .await
        .unwrap();
        let _ = ws.next().await;
    });
    let (sender, mut rx) = tokio::sync::mpsc::channel(1);
    let input = async_stream::stream! {while let Some(chunk) = rx.recv().await {yield chunk;}};
    let transcript = transcribe(
        &base,
        "synthetic-only",
        "scribe_v2_realtime",
        "",
        16000,
        1,
        input,
    )
    .unwrap();
    tokio::pin!(transcript);
    sender
        .send(Input::Audio {
            pcm: vec![0; 3200],
            speech_detected: true,
        })
        .await
        .unwrap();
    assert!(
        matches!(transcript.next().await, Some(Ok(Transcript::Partial(text))) if text.len() == 1_048_577)
    );
    sender.send(Input::Commit).await.unwrap();
    assert!(
        matches!(transcript.next().await, Some(Ok(Transcript::Committed(text))) if text.len() == 1_048_577)
    );
    drop(sender);
    assert!(transcript.next().await.is_none());
    provider.await.unwrap();
}
