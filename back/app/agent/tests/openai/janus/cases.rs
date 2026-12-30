#[test]
fn janus_keeps_only_the_selected_agents_exchange() {
    let rows = ["alpha", "beta"]
        .into_iter()
        .enumerate()
        .map(|(index, code)| Agent {
            id: index as i32 + 1,
            code: code.into(),
            driver: "internal".into(),
            name: code.into(),
            title: None,
        })
        .collect::<Vec<_>>();
    let conversation = uuid::Uuid::new_v4().to_string();
    let check = |selector: &str, expected: &[&str]| {
        let mut history: Vec<Message> = serde_json::from_value(json!([
            {"role":"user","content":selector},
            {"role":"assistant","content":"Synthetic history"},
            {"role":"user","content":"Continue"}
        ]))
        .unwrap();
        assert_eq!(
            select(&rows, &mut history, 19, &conversation, false).map(|a| a.id),
            Ok(1)
        );
        assert_eq!(
            history.iter().map(|m| m.text(" ")).collect::<Vec<_>>(),
            expected
        );
    };
    check("@alpha Start", &["Start", "Synthetic history", "Continue"]);
    check("@beta Other", &["Continue"]);
    check("@alpha Start", &["Start", "Synthetic history", "Continue"]);
}
