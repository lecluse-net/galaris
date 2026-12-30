#[tokio::test]
async fn missing_echo_releases_the_caller_and_rejects_late_answers() {
    let (sender, mut commands) = mpsc::channel(1);
    let transport = Transport {
        id: Uuid::new_v4(),
        proof: [0; 32],
        stop: CancellationToken::new(),
        sender,
    };
    let result = crate::core::settings::TEST_CONTROL_TIMEOUT.scope(
        Some(Duration::from_millis(20)), transport.call("get_login_info", None),
    ).await;
    assert!(result.is_none());
    let pending = commands.try_recv().unwrap();
    assert!(pending.answer.send(json!({"user_id":42})).is_err());
    assert!(commands.try_recv().is_err());
}
