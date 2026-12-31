use super::*;

#[derive(Deserialize)]
struct TestContext {
    marker: String,
}

impl SystemContext for TestContext {
    fn consume(&mut self, content: &str) -> Result<bool, ApiError> {
        Ok(content == self.marker)
    }
}

#[test]
fn only_recognized_system_text_is_removed() {
    let mut request: Request<TestContext> = serde_json::from_value(json!({
        "model": "synthetic", "marker": "metadata", "temperature": 0.4,
        "messages": [
            {"role": "system", "content": "instructions"},
            {"role": "system", "content": "metadata"},
            {"role": "system", "content": [{"text": "metadata"}]},
            {"role": "user", "content": "metadata"}
        ]
    })).unwrap();
    request.prepare_messages().unwrap();
    let messages: Vec<_> = request.messages.iter()
        .map(|m| (m.role.as_str(), m.text("")))
        .collect();
    assert_eq!(messages, [
        ("system", "instructions".to_owned()),
        ("system", "metadata".to_owned()),
        ("user", "metadata".to_owned()),
    ]);
}

#[test]
fn a_consumed_message_alone_cannot_start_a_dialogue() {
    let mut request: Request<TestContext> = serde_json::from_value(json!({
        "model": "synthetic", "marker": "metadata",
        "user_message": {"role": "system", "content": "metadata"}
    })).unwrap();
    assert!(request.prepare_messages().is_err());
}
