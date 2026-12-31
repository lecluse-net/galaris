use super::*;

#[tokio::test]
async fn compact_receipts_share_only_the_run_bound_response() {
    let run = Uuid::new_v4();
    let text = "answer".repeat(12_000);
    let original = json!({
        "success": true, "prompt": "private", "system_prompt": "private",
        "result": text, "structured_output": {"field":"value"},
        "messages": [
            AIMessage::thinking("private".into(), "internal"),
            AIMessage::text(text.clone(), "answer")
        ],
        "metadata": {"sdk_messages": "private", "error":"private", "finish_reason":"stop"},
        "cost": 1.0, "execution_time": 0.1, "tools_used": ["private"],
        "usage": {"output_tokens": 123}
    });
    let mut physical = compact_result(run, original.clone()).await.unwrap();
    let mut logical = original.clone();
    freeze_content(run, &mut logical).await.unwrap();
    assert_eq!(logical["content_ref"], physical["content_ref"]);
    assert!(logical.to_string().len() < 2048);
    assert!(physical.to_string().len() < 1024);
    assert!(!physical.to_string().contains("private"));
    assert_eq!(physical["metadata"], json!({"finish_reason":"stop"}));
    assert_eq!(physical["usage"]["output_tokens"], 123);
    assert!(read_content(Uuid::new_v4(), &mut physical).await.is_err());
    read_content(run, &mut physical).await.unwrap();
    assert_eq!(physical["result"], original["result"]);
    assert_eq!(physical["structured_output"], original["structured_output"]);
    read_content(run, &mut logical).await.unwrap();
    assert_eq!(logical, original);
    files::cleanup_test_run(run);
}

#[tokio::test]
async fn interrupted_receipt_respects_producers_replacements_and_page_boundaries() {
    let (run, attempt) = (Uuid::new_v4(), Uuid::new_v4());
    files::write_input(run, &json!({})).await.unwrap();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let mut writer = stream::Writer::open(run, attempt, first).await.unwrap();
    writer
        .push(&AIMessage::text("discarded".into(), "id"))
        .await
        .unwrap();
    writer.flush().await.unwrap();
    drop(writer);
    let mut writer = stream::Writer::open(run, attempt, second).await.unwrap();
    writer
        .push(&AIMessage::text("replace".into(), "id"))
        .await
        .unwrap();
    writer.flush().await.unwrap();
    let accepted_stop = stream::highwater(run, attempt).await.unwrap();
    let mut replacement = AIMessage::text("new ".into(), "id");
    replacement.stream_mode = StreamMode::Snapshot;
    writer.push(&replacement).await.unwrap();
    let suffix = "é".repeat(160_000);
    writer
        .push(&AIMessage::text(suffix.clone(), "id"))
        .await
        .unwrap();
    writer.flush().await.unwrap();
    drop(writer);
    // A committed stop must exclude a replacement and suffix flushed
    // by a writer that had not observed the cancellation yet.
    let stopped = partial_through(run, attempt, accepted_stop, |id| id == second)
        .await
        .unwrap();
    assert_eq!(stopped.len(), 1);
    assert_eq!(stopped[0]["content"], "replace");
    let messages = partial_messages(run, attempt, |id| id == second)
        .await
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["content"], format!("new {suffix}"));
    assert_eq!(messages[0]["stream_mode"], "snapshot");
    files::cleanup_test_run(run);
}
