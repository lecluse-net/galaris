use super::*;

#[tokio::test]
async fn deep_preview_exposes_only_text_deltas_and_fixed_tool_activity() {
    let (mut preview, mut publisher) = channel();
    let text = format!("{}é", "🙂".repeat(TEXT_LIMIT));
    preview.observe(&AIMessage::text(text, "provider-text")).await;
    preview.observe(&AIMessage::thinking(
        "private reasoning".into(),
        "provider-thinking",
    )).await;
    preview.observe(&AIMessage {
        stream_mode: StreamMode::Snapshot,
        ..AIMessage::text("private snapshot".into(), "provider-snapshot")
    }).await;
    preview.observe(&AIMessage {
        tool_name: Some("private tool".into()),
        ..AIMessage::text("private body".into(), "provider-text")
    }).await;
    let receipt = AIMessage {
        message_type: MessageType::Tool,
        stream_mode: StreamMode::Snapshot,
        stream_complete: Some(true),
        tool_call_external_id: Some("private_external_id".into()),
        tool_name: Some("team_members".into()),
        tool_arguments: json!({"search":"private filter"}).as_object().cloned(),
        tool_result: json!({"members":["private name"]}).as_object().cloned(),
        ..AIMessage::text("private tool body".into(), "provider-tool")
    };
    preview.observe(&AIMessage {
        stream_complete: Some(false),
        ..receipt.clone()
    }).await;
    preview.observe(&receipt).await;
    drop(preview);
    let observed: Vec<_> = std::iter::from_fn(|| publisher.0.try_recv().ok())
        .map(|queued| queued.event.payload())
        .collect();
    let reference = &observed[2].1["activity_ref"];
    assert!(reference.is_string());
    assert!(!format!("{observed:?}").contains("private"));
    assert_eq!(
        observed,
        [
            ("text", json!({"content":"🙂".repeat(TEXT_LIMIT)})),
            ("text", json!({"content":"é"})),
            (
                "activity",
                json!({"type":"tool","tool_name":"team_members","success":null,
                            "activity_ref":reference,"activity_state":"running"})
            ),
            (
                "activity",
                json!({"type":"tool","tool_name":"team_members","success":true,"activity_ref":reference,
                            "activity_state":"completed"})
            ),
        ]
    );
}

#[tokio::test]
async fn deep_preview_backpressure_preserves_every_delta_and_large_utf8_block() {
    let (mut preview, mut publisher) = channel();
    let large = "🙂".repeat(1_100_000);
    let send = async {
        for sequence in 0..=65_536 {
            preview
                .observe(&AIMessage::text(sequence.to_string(), "synthetic-stream"))
                .await;
        }
        preview
            .observe(&AIMessage::text(large.clone(), "large"))
            .await;
        let mut thought = AIMessage::thinking(large.clone(), "private-stream");
        thought.stream_mode = StreamMode::Delta;
        thought.stream_complete = Some(true);
        preview.observe(&thought).await;
        drop(preview);
    };
    let receive = async {
        for i in 0..=65_536 {
            let item = publisher.0.recv().await.unwrap();
            assert!(matches!(item.event, PublicEvent::Text(delta) if delta == i.to_string()));
        }
        let mut body = String::new();
        let mut thinking = String::new();
        let mut done = false;
        while let Some(item) = publisher.0.recv().await {
            match item.event {
                PublicEvent::Text(text) => body.push_str(&text),
                PublicEvent::Thinking {
                    delta, complete, ..
                } => {
                    assert!(!done);
                    thinking.push_str(&delta);
                    done = complete;
                }
                _ => panic!("unexpected activity"),
            }
        }
        assert_eq!(body, large);
        assert!(done);
        assert_eq!(thinking, large);
    };
    tokio::join!(send, receive);
}

#[tokio::test]
async fn deep_preview_reports_service_and_skill_outcomes_without_payloads() {
    let (mut preview, mut publisher) = channel();
    for (name, success) in [("image_generate", false), ("skill_synthetic_guidance_read_file", true)] {
        let event = AIMessage {
            message_type: MessageType::Tool,
            stream_mode: StreamMode::Snapshot,
            tool_name: Some(name.into()),
            tool_call_external_id: Some(format!("secret-{name}")),
            tool_arguments: json!({"prompt":"secret input"}).as_object().cloned(),
            tool_result: json!({"content":"secret output"}).as_object().cloned(),
            success,
            ..AIMessage::text("secret message".into(), "secret stream")
        };
        let mut reference = None;
        for complete in [false, true] {
            preview
                .observe(&AIMessage {
                    stream_complete: Some(complete),
                    ..event.clone()
                })
                .await;
            let (kind, body) = publisher.0.try_recv().unwrap().event.payload();
            assert_eq!(kind, "activity");
            assert_eq!(body["tool_name"], name);
            assert!(!body.to_string().contains("secret"));
            if complete {
                assert_eq!(body["activity_ref"], reference.take().unwrap());
                assert_eq!(body["success"], success);
            } else {
                assert!(body["success"].is_null());
                reference = Some(body["activity_ref"].clone());
            }
        }
    }
}
