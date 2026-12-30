#[test]
fn transport_policy_does_not_block_a_native_text_launch() {
    let mut policy = ExecutionPolicy {
        idle_timeout_seconds: Some(10.0),
        stream_close_timeout_seconds: 1.0,
        max_message_bytes: 4096,
        max_result_bytes: 8192,
        max_stream_bytes: 16384,
        ..Default::default()
    };
    assert!(check_text_policy(&policy).is_ok());
    policy.disabled_capabilities.insert("execute".into());
    assert!(check_text_policy(&policy).is_err());
}
