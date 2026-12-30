#[test]
fn clarification_prefers_new_questions_and_always_asks_before_execution() {
    let history = [json!({"questions":["Which gallery?"],"answer":"North."})];
    for values in [json!([]), json!([" "]), json!(["?", "？"])] {
        let decision = json!({"clarification_questions":values});
        assert!(questions_for(&decision, &[], "en")[0].contains("scope"));
        assert!(questions_for(&decision, &history, "fr")[0].contains("périmètre"));
    }
    let mut decision = json!({"clarification_questions":["Which  gallery ?", "WHICH GALLERY?"]});
    assert_eq!(
        questions_for(&decision, &history, "en"),
        ["Which  gallery ?"]
    );
    let long = "x".repeat(2001);
    decision["clarification_questions"] = json!(["Which gallery?", "A", "B", "C", long]);
    assert_eq!(
        questions_for(&decision, &history, "en"),
        ["A", "B", "C", &long]
    );
}
