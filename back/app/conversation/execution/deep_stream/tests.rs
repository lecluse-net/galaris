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
