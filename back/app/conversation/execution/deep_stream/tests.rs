use super::*;

#[test]
fn deep_preview_exposes_only_text_deltas_and_fixed_tool_activity() {
    let (mut preview, mut publisher) = channel();
    let text = format!("{}é", "🙂".repeat(TEXT_LIMIT));
    preview.observe(&AIMessage::text(text, "provider-text"));
    preview.observe(&AIMessage::thinking(
        "private reasoning".into(),
        "provider-thinking",
    ));
    preview.observe(&AIMessage {
        stream_mode: StreamMode::Snapshot,
        ..AIMessage::text("private snapshot".into(), "provider-snapshot")
    });
    preview.observe(&AIMessage {
        tool_name: Some("private tool".into()),
        ..AIMessage::text("private body".into(), "provider-text")
    });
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
    });
    preview.observe(&receipt);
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

#[test]
fn deep_preview_saturation_never_creates_a_gap_in_the_retained_prefix() {
    let (mut preview, mut publisher) = channel();
    for sequence in 0..=QUEUE_LIMIT {
        preview.observe(&AIMessage::text(sequence.to_string(), "synthetic-stream"));
    }
    let first = publisher.0.try_recv().unwrap().event.payload();
    preview.observe(&AIMessage::text(
        "after saturation".into(),
        "synthetic-stream",
    ));
    let observed: Vec<_> = std::iter::once(first)
        .chain(
            std::iter::from_fn(|| publisher.0.try_recv().ok()).map(|queued| queued.event.payload()),
        )
        .collect();
    assert_eq!(
        observed,
        (0..QUEUE_LIMIT)
            .map(|i| ("text", json!({"content":i.to_string()})))
            .collect::<Vec<_>>()
    );
    let (mut preview, mut publisher) = channel();
    let message = AIMessage::text("🙂".repeat(TEXT_LIMIT), "large");
    for _ in 0..100 {
        preview.observe(&message);
    }
    assert_eq!(
        std::iter::from_fn(|| publisher.0.try_recv().ok()).count(),
        QUEUE_BYTES / message.content.len()
    );
}

#[test]
fn deep_preview_reports_service_and_skill_outcomes_without_payloads() {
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
            preview.observe(&AIMessage { stream_complete: Some(complete), ..event.clone() });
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
