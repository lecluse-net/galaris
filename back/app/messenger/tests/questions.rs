use super::*;

#[test]
fn ask_question_arguments_and_button_identity() {
    let q = Question::parse(json!({"question":"Format?","type":"choice","options":["PDF","Text"]}))
        .unwrap();
    assert_eq!(
        q.buttons(),
        json!([{"id":"1","label":"PDF"},{"id":"2","label":"Text"}])
    );
    for kind in ["text", "attachment"] {
        assert!(Question::parse(json!({"question":"Please reply","type":kind})).is_some());
        assert!(
            Question::parse(json!({"question":"Please reply","type":kind,"options":["A"]}))
                .is_none()
        );
    }
    for invalid in [
        json!({"question":"Format?","type":"choice"}),
        json!({"question":"Format?","type":"choice","options":[" "]}),
        json!({"question":" ","type":"text"}),
        json!({"question":"Format?","type":"text","user_id":1}),
    ] {
        assert!(Question::parse(invalid).is_none());
    }
}

#[test]
fn ask_question_routes_only_known_options_and_preserves_ambiguity() {
    let candidate = |options| Candidate {
        id: Uuid::new_v4(),
        prompt: Uuid::new_v4(),
        reference: "abc".into(),
        kind: "question".into(),
        body: "Which format?".into(),
        options,
        attachment: false,
    };
    let format = candidate(json!([{"id":"1","label":"PDF"},{"id":"2","label":"Text"}]));
    let open = candidate(json!([]));
    assert_eq!(choice(&format, " pdf ").as_deref(), Some("1"));
    assert_eq!(choice(&format, "2").as_deref(), Some("2"));
    assert_eq!(choice(&format, "CSV"), None);
    let ambiguous = candidate(json!([{"id":"1","label":"PDF"},{"id":"2","label":"pdf"}]));
    assert_eq!(choice(&ambiguous, "pdf"), None);
    let (criteria, keys) = criteria(&[format, open]);
    assert!(criteria.get("none").is_some());
    assert_eq!(
        keys,
        vec![(0, Some("1".into())), (0, Some("2".into())), (1, None)]
    );
}
