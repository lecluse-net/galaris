use super::*;
fn corpus() -> Value {
    json!({"topic":{"title":"garden"},"current":[{"speaker_kind":"human","text":"Garden hours","evidence":[{"kind":"attachment","text":"hours","ref":"file"}]}],"history":[],
    "existing_memories":[
        {"id":"A","title":"Other","content":"garden","keywords":[]},
        {"id":"B","title":"Garden hours","content":"Summer","keywords":[],"revision":3,"can_enrich":true}
    ]})
}
#[test]
fn ranking_precedes_truncation_and_limits_retained_provenance() {
    let mut input = corpus();
    let mut candidates = (0..11).map(|i| {
        json!({"id":format!("early-{i}"), "title":"Other", "content":"Summer", "keywords":[]})
    }).collect::<Vec<_>>();
    candidates.extend(
        input["existing_memories"]
            .as_array()
            .unwrap()
            .iter()
            .cloned(),
    );
    input["existing_memories"] = json!(candidates);
    let ranked = rank(&input, &json!({"ranking_limit":1})).unwrap();
    assert_eq!(ranked[0]["id"], "B");
    input["existing_memories"] = json!(ranked);
    let ops=parse(r#"{"operations":[{"action":"ignore"},{"target_memory_id":"A"},{"target_memory_id":"B","evidence_refs":["file"]},{"action":" link ","target_memory_id":"B"},{"target_memory_id":"B"}]}"#).unwrap();
    let result = filter(&input, ops);
    assert_eq!(result["ranked_memory_ids"], json!(["B"]));
    assert_eq!(
        result["operations"],
        json!([{"target_memory_id":"B","action":"LINK","reason":"","evidence_refs":[]}])
    );
}
#[test]
fn memory_retains_every_well_formed_operation_and_long_evidence() {
    let detail = "é".repeat(9000);
    let operations = (0..13).map(|i| {
        json!({"action":"LINK","target_memory_id":format!("memory-{i}"),"reason":detail})
    }).collect::<Vec<_>>();
    let output = parse(&json!({"operations":operations}).to_string()).unwrap();
    assert_eq!(output.len(), 13);
    assert_eq!(output[12]["reason"], detail);
}

#[test]
fn invalid_facts_reject_the_attempt_and_unusable_revisions_are_skipped() {
    for raw in [
        r#"{"operations":[]} trailing"#,
        r#"{"operations":[{"action":"CREATE"}]}"#,
        r#"{"operations":[{"action":"CREATE","fact":{"value":{"ref":"file://m"},"predicate":"color"}}]}"#,
    ] {
        assert!(parse(raw).is_none());
    }
    let mut input = corpus();
    let mut op = json!({"action":"ENRICH","expected_revision":2,"target_memory_id":"B","retention_reason":"explicit_user_preference","future_utility":"high","fact":{"predicate":"Couleur préférée","value":" vert "}});
    let saved = |input: &Value, op: &Value| {
        filter(
            input,
            parse(&json!({"operations":[op]}).to_string()).unwrap(),
        )
    };
    assert_eq!(saved(&input, &op)["operations"], json!([]));
    op["expected_revision"] = json!(3);
    assert_eq!(
        saved(&input, &op)["operations"][0]["fact"]["predicate"],
        "couleur_preferee"
    );
    input["current"][0]["speaker_kind"] = json!("AI");
    assert_eq!(saved(&input, &op)["operations"], json!([]));
}
