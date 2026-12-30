use super::*;

#[test]
fn deep_binding_fences_claim_and_preserves_a_frozen_request_allowance() {
    let lease = Uuid::new_v4();
    let mut stored = json!({
        "model_id": 1, "model_code": "synthetic-claude", "reasoning_effort": "high",
        "claim": lease, "request_limit": 5, "tool_call_limit": 3, "tool_calls_used": 2,
    });
    let matches = |stored: &Value, limit, lease| {
        matches_binding(stored, 1, "synthetic-claude", Some("high"), limit, lease)
    };
    assert!(matches(&stored, Some(5), Some(lease)));
    assert!(!matches(&stored, Some(6), Some(lease)));
    assert!(!matches(&stored, Some(5), Some(Uuid::new_v4())));
    assert!(!matches(&stored, None, Some(lease)));
    stored.as_object_mut().unwrap().remove("request_limit");
    assert!(matches(&stored, Some(6), Some(lease)));
}

#[test]
fn claude_checkpoint_denies_a_parked_or_unverified_lease() {
    let key =
        Encryption::from_master_key(Some("synthetic checkpoint encryption material"), false)
            .unwrap();
    let submission = Uuid::new_v4();
    let record = |status| {
        key.encrypt(
            &json!({
                "driver_code": "claude_embedded",
                "runtime_run_id": submission,
                "status": status,
                "data": {"format": "galaris.claude-effects/v1", "effects": []},
            })
            .to_string(),
        )
    };
    assert!(authorize_checkpoint(&record("running"), Some(&key), submission).is_ok());
    assert_eq!(
        authorize_checkpoint(&record("waiting_for_authorization"), Some(&key), submission),
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        authorize_checkpoint(&record("running"), None, submission),
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        authorize_checkpoint(&record("running"), Some(&key), Uuid::new_v4()),
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        authorize_checkpoint("invalid-ciphertext", Some(&key), submission),
        Err(InferenceError::Forbidden)
    );
}
