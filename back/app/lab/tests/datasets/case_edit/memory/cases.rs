#[test]
fn legacy_memory_messages_keep_their_author_when_replayed() {
    let input = json!({"source_kind":"conversation_round","timezone":"UTC","topic":{"title":"Garden"},
        "current":[{"role":"assistant","text":"Garden opens at ten."}]});
    let normalized = normalize_native(input).unwrap();
    assert_eq!(normalized["current"][0]["speaker_kind"], "AI");
    assert_eq!(normalized["timezone"], "UTC");
    assert_eq!(normalized["existing_memories"], json!([]));
    assert_eq!(normalize_native(normalized.clone()).unwrap(), normalized);
}

#[test]
fn memory_evidence_rejects_foreign_ids_and_incomplete_speakers() {
    let validate = |speakers: Value, ids: Value| {
        super::validate("memory_extraction",
        serde_json::from_value(json!({"variable_value":["hello","world"],"context":{"topic":{"title":"Trip"},"speaker_context":speakers}})).unwrap(),
        json!({"relevant_memory_ids":ids}),&json!({"source_kind":"conversation_round","existing_memories":[]}))
    };
    assert!(validate(json!([]), json!([])).is_ok());
    assert!(validate(json!([{"role":"assistant"}]), json!([])).is_err());
    assert!(validate(json!([]), json!(["foreign"])).is_err());
}

#[test]
fn ranking_is_diagnostic_and_does_not_authorize_link_targets() {
    let save = |output: Value| {
        let input = serde_json::from_value(
            json!({"variable_value":["hello"],"context":{"topic":{"title":"Trip"}}}),
        )
        .unwrap();
        super::validate(
            "memory_extraction",
            input,
            output,
            &json!({"source_kind":"conversation_round","existing_memories":[]}),
        )
    };
    let (_, saved) = save(json!({"ranked_memory_ids":["absent"],"operations":[{"action":"CREATE","extra":1}],"extra":true})).unwrap();
    assert_eq!(saved["ranked_memory_ids"], json!(["absent"]));
    assert_eq!(saved["relevant_memory_ids"], json!([]));
    assert_eq!(saved["operations"][0]["future_utility"], "low");
    assert_eq!(saved["operations"][0]["evidence_refs"], json!([]));
    assert!(saved["operations"][0].get("extra").is_none());
    assert!(saved.get("extra").is_none());
    assert!(save(json!({"ranked_memory_ids":["absent"],"operations":[{"action":"LINK","target_memory_id":"absent"}]})).is_err());
    assert!(save(json!({"ranked_memory_ids":[true]})).is_err());
    assert!(save(json!({"operations":[{}]})).is_err());
    assert!(
        save(json!({"operations":[{"action":"CREATE","temporal":{"month":2,"day":30}}]})).is_err()
    );
}
