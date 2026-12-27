use super::*;
use serde_json::json;

fn started() -> Fence {
    let mut fence = Fence::default();
    for (number, state) in ["created", "queued", "in_progress"].into_iter().enumerate() {
        let frame = json!({
            "type": format!("response.{state}"), "sequence_number": number,
            "response": {"id":"resp_a","output":[]}
        });
        assert!(matches!(fence.classify(&frame, None), Ok(FrameKind::Progress)));
    }
    fence
}

#[test]
fn lifecycle_rejects_replayed_sequences_and_foreign_responses() {
    let mut fence = started();
    assert!(matches!(
        fence.classify(&json!({"type":"keepalive"}), None),
        Ok(FrameKind::KeepAlive)
    ));
    for frame in [
        json!({"type":"response.queued","sequence_number":2,"response":{"id":"resp_a"}}),
        json!({"type":"response.in_progress","sequence_number":1,"response":{"id":"resp_a"}}),
        json!({"type":"response.created","response":{"id":"resp_a"}}),
        json!({"type":"response.in_progress","response":{"id":"resp_b"}}),
        json!({"type":"response.queued","response":{"id":"resp_a","status":"completed"}}),
        json!({"type":"response.completed","response_id":"resp_b","response":{"id":"resp_a"}}),
        json!({"type":"response.completed","response":{"status":"completed"}}),
    ] {
        assert!(started().classify(&frame, None).is_err(), "{frame}");
    }
    let end = json!({"type":"response.completed","sequence_number":3,
        "response":{"id":"resp_a","status":"completed","output":[]}});
    assert!(Fence::default().classify(&end, None).is_err());
    assert!(matches!(fence.classify(&end, None), Ok(FrameKind::Terminal)));
}

#[test]
fn provider_extensions_preserve_stream_identity() {
    let mut fence = started();
    for frame in [
        json!({"type":"response.web_search_call.searching","response_id":"resp_a"}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"id":"ws","type":"web_search_call"}}),
        json!({"type":"response.output_item.done","output_index":0,"item":{"id":"ws","type":"web_search_call"}}),
        json!({"type":"response.output_item.added","output_index":1,"item":{"id":"msg","type":"message"}}),
        json!({"type":"response.content_part.added","output_index":1,"item_id":"msg","part":{"type":"refusal"}}),
    ] {
        assert!(matches!(
            fence.classify(&frame, None),
            Ok(FrameKind::Progress)
        ));
    }
    assert!(
        fence
            .classify(
                &json!({"type":"response.extension","response_id":"resp_b"}),
                None
            )
            .is_err()
    );
}

#[test]
fn text_fragments_stay_bound_to_the_announced_item_and_prefix() {
    let added = json!({"type":"response.output_item.added","output_index":0,
        "item":{"type":"message","id":"msg_a"}});
    let delta = json!({"type":"response.output_text.delta","item_id":"msg_a",
        "output_index":0,"content_index":0,"delta":"Hello"});
    let mut fence = started();
    fence.classify(&added, None).unwrap();
    fence.classify(&delta, None).unwrap();
    let mut snapshot = json!({"type":"response.output_text.done","item_id":"msg_a",
        "output_index":0,"content_index":0,"text":"Goodbye"});
    assert!(fence.classify(&snapshot, None).is_err());
    snapshot["text"] = json!("Hello world");
    fence.classify(&snapshot, None).unwrap();
    let mut foreign = delta.clone();
    foreign["item_id"] = json!("msg_b");
    assert!(fence.classify(&foreign, None).is_err());
    let done = json!({"type":"response.output_item.done","output_index":0,
        "item":{"type":"message","id":"msg_a","content":[{"type":"output_text","text":"Hello world"}]}});
    fence.classify(&done, None).unwrap();
    assert!(fence.classify(&delta, None).is_err());
    assert!(fence.classify(&done, None).is_err());
}

#[test]
fn journal_limits_apply_independently_to_frames_bytes_and_event_count() {
    assert!(Fence::default().charge(MAX_FRAME + 1).is_err());
    let mut bytes = Fence::default();
    for _ in 0..MAX_NATIVE_BYTES / MAX_FRAME {
        bytes.charge(MAX_FRAME).unwrap();
    }
    assert!(bytes.charge(1).is_err());
    let mut events = Fence::default();
    for _ in 0..MAX_NATIVE_EVENTS {
        events.charge(1).unwrap();
    }
    assert!(events.charge(1).is_err());
    assert_eq!(adjusted(7, 2).unwrap(), json!(9));
    assert!(adjusted(u64::MAX, 1).is_err());
}
