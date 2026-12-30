#[tokio::test]
async fn retry_only_rejected_memory_output_and_stop_on_transport_failure() {
    let mut calls = 0;
    let result = extract("Synthetic benchmark", 3, async |writer: String| {
        calls += 1;
        assert_eq!(writer.ends_with(RETRY), calls > 1);
        Ok(json!(if calls == 1 {
            "trailing prose"
        } else {
            r#"{"operations":[]}"#
        }))
    })
    .await
    .unwrap();
    assert!(result.is_empty());
    assert_eq!(calls, 2);
    let failed = extract("Synthetic benchmark", 3, async |_: String| {
        calls += 1;
        Err("provider unavailable".to_owned())
    })
    .await;
    assert_eq!(failed.unwrap_err(), "provider unavailable");
    assert_eq!(calls, 3);
}

#[test]
fn only_unambiguous_decisions_bypass_the_writer() {
    let memories = [json!({"id":"local"})];
    assert_eq!(questions(&memories).unwrap().len(), 2);
    let mut answers = json!({"retention":{"choice":"ignore"},"memory_0":{"choice":"skip"}});
    assert!(early_decision(&memories, &answers).unwrap().is_empty());
    answers["memory_0"]["choice"] = json!("link");
    assert!(early_decision(&memories, &answers).is_none());
    answers["retention"]["choice"] = json!("link");
    assert_eq!(
        early_decision(&memories, &answers).unwrap()[0]["target_memory_id"],
        "local"
    );
    answers["memory_0"]["choice"] = json!("skip");
    assert!(early_decision(&memories, &answers).is_none());
    assert!(INSTRUCTIONS.contains("MemoryExtractionDecision"));
}
