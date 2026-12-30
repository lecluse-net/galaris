use super::*;
use tokio::net::TcpListener;
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::handshake::server::{Request, Response},
};

#[tokio::test]
async fn silent_realtime_handshake_releases_the_session() {
    use std::time::Duration;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        let result = crate::core::settings::TEST_CONTROL_TIMEOUT.scope(
            Some(Duration::from_millis(250)),
            Session::open(&base, "synthetic-only", Settings {
                model: "synthetic/voice",
                voice: Some("voice:alloy"),
                instructions: "Synthetic session",
                tools: &[],
                output_audio: true,
                input_transcription: None,
            }),
        ).await;
        assert!(matches!(result, Err(Error::Unavailable)));
        peer.await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn realtime_session_exchanges_audio_tools_and_fenced_interruptions() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_hdr_async(stream, |request: &Request, response: Response| {
            assert_eq!(request.uri().path(), "/v1/realtime");
            assert_eq!(request.uri().query(), Some("model=synthetic%2Fvoice"));
            assert_eq!(
                request.headers()[header::AUTHORIZATION],
                "Bearer synthetic-only"
            );
            Ok(response)
        })
        .await
        .unwrap();
        async fn emit(socket: &mut WebSocketStream<TcpStream>, event: Value) {
            socket
                .send(Message::Text(event.to_string().into()))
                .await
                .unwrap();
        }
        async fn read(socket: &mut WebSocketStream<TcpStream>) -> Value {
            serde_json::from_slice(&socket.next().await.unwrap().unwrap().into_data()).unwrap()
        }
        emit(&mut socket, json!({"type":"session.created"})).await;
        let update = read(&mut socket).await;
        assert_eq!(update["session"]["audio"]["output"]["voice"], "alloy");
        assert_eq!(
            update["session"]["audio"]["input"]["format"]["rate"],
            24_000
        );
        // Unrelated notifications are legal while waiting for the update.
        emit(&mut socket, json!({"type":"rate_limits.updated","rate_limits":[]})).await;
        emit(&mut socket, json!({"type":"session.updated"})).await;
        assert_eq!(
            read(&mut socket).await,
            json!({"type":"input_audio_buffer.append","audio":"AQI="})
        );
        emit(
            &mut socket,
            json!({"type":"response.created","response":{"id":"r1"}}),
        )
        .await;
        emit(&mut socket,json!({"type":"response.output_audio.delta","response_id":"r1","item_id":"i1","delta":"AwQ="})).await;
        emit(&mut socket,json!({"type":"response.done","response":{"id":"r1","status":"completed","output":[
            {"type":"function_call","id":"i2","call_id":"c1","name":"synthetic_tool","arguments":"{}"}
        ]}})).await;
        assert_eq!(read(&mut socket).await["item"]["call_id"], "c1");
        assert_eq!(
            read(&mut socket).await["response"]["instructions"],
            "Continue"
        );
        emit(
            &mut socket,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        assert_eq!(
            read(&mut socket).await,
            json!({"type":"response.cancel","response_id":"r2"})
        );
        assert_eq!(read(&mut socket).await["audio_end_ms"], 123);
        emit(&mut socket,json!({"type":"response.done","response":{"id":"r2","status":"cancelled","output":[
            {"type":"function_call","id":"ignored","call_id":"ignored","name":"ignored","arguments":"{}"}
        ]}})).await;
        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
    });
    let mut session = Session::open(
        &base,
        "synthetic-only",
        Settings {
            model: "synthetic/voice",
            voice: Some("voice:alloy"),
            instructions: "Synthetic session",
            tools: &[],
            output_audio: true,
            input_transcription: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(session.send_audio(&[1]).await, Err(Error::Configuration));
    session.send_audio(&[1, 2]).await.unwrap();
    assert_eq!(
        session.receive().await.unwrap(),
        Event::ResponseStarted {
            response: "r1".into()
        }
    );
    assert_eq!(
        session.receive().await.unwrap(),
        Event::Audio {
            response: "r1".into(),
            item: "i1".into(),
            pcm: vec![3, 4]
        }
    );
    assert!(matches!(session.receive().await.unwrap(),Event::ToolCall{call,..} if call=="c1"));
    assert_eq!(
        session.receive().await.unwrap(),
        Event::Finished {
            response: "r1".into(),
            outcome: Outcome::Completed
        }
    );
    session.send_function_output("c1", "{}").await.unwrap();
    session.request_response(Some(" Continue ")).await.unwrap();
    assert_eq!(
        session.receive().await.unwrap(),
        Event::ResponseStarted {
            response: "r2".into()
        }
    );
    session.cancel_response("r2").await.unwrap();
    session.truncate("i3", 123).await.unwrap();
    assert_eq!(
        session.receive().await.unwrap(),
        Event::Finished {
            response: "r2".into(),
            outcome: Outcome::Interrupted
        }
    );
    session.close().await.unwrap();
    provider.await.unwrap();
}

#[test]
fn realtime_retains_large_configuration_audio_and_unique_completed_calls() {
    let instructions = "x".repeat(1_048_577);
    let tools = (0..129)
        .map(|i| crate::app::voice::realtime::Tool {
            name: format!("tool_{i}"),
            description: String::new(),
            parameters: json!({"type":"object"}),
        })
        .collect::<Vec<_>>();
    let config = update(Settings {
        model: "test",
        voice: None,
        instructions: &instructions,
        tools: &tools,
        output_audio: false,
        input_transcription: None,
    })
    .unwrap();
    assert_eq!(config["session"]["instructions"], instructions);
    assert_eq!(config["session"]["tools"].as_array().unwrap().len(), 129);
    let pcm = vec![0; SAMPLE_RATE as usize * 2 * 5];
    let event = json!({"type":"response.output_audio.delta","response_id":"r","item_id":"i",
        "delta":STANDARD.encode(&pcm)});
    assert!(
        matches!(decode(&event).unwrap().front(), Some(Event::Audio { pcm: audio, .. }) if audio == &pcm)
    );
    let id = "u".repeat(256);
    let mut output = (0..33)
        .map(|n| {
            json!({"type":"function_call","name":"read",
        "call_id":format!("{id}{n}"),"id":format!("item{n}"),"arguments":"{}"})
        })
        .collect::<Vec<_>>();
    output[0]["arguments"] = json!(json!({"text":"x".repeat(65_537)}).to_string());
    output.push(output[0].clone());
    let events = decode(&json!({"type":"response.done","response":{
        "id":id,"status":"completed","output":output
    }}))
    .unwrap();
    assert_eq!(events.len(), 34);
    assert!(
        matches!(events.front(), Some(Event::ToolCall { arguments, .. }) if arguments.len() > 65_536)
    );
    assert!(matches!(
        events.back(),
        Some(Event::Finished {
            outcome: Outcome::Completed,
            ..
        })
    ));
}

#[test]
fn realtime_rejects_malformed_pcm_and_never_uses_cleartext_remote_endpoints() {
    assert_eq!(
        endpoint("http://provider.example.invalid/v1", "test"),
        Err(Error::Configuration)
    );
    assert_eq!(
        endpoint("https://provider.example.invalid/v1/", "test/v1")
            .unwrap()
            .as_str(),
        "wss://provider.example.invalid/v1/realtime?model=test%2Fv1"
    );
    assert_eq!(
        decode(
            &json!({"type":"response.output_audio.delta","response_id":"r","item_id":"i","delta":"???"})
        ),
        Err(Error::Protocol)
    );
    assert_eq!(
        decode(&json!({"type":"error","error":{"message":"sensitive test value"}})).unwrap(),
        VecDeque::from([Event::Error])
    );
}
