use super::*;
#[test]
fn only_a_fresh_supported_checkpoint_allows_a_submission() {
    assert_eq!(next(&json!({})).unwrap(), Next::Submit);
    for pending in [
        json!({"submission":"started","call_id":Uuid::nil()}),
        json!({"provider_outcome":"success","provider_state":"waiting"}),
        json!({"call_id":Uuid::nil()}),
    ] {
        assert_eq!(next(&pending).unwrap(), Next::Uncertain);
    }
    assert_eq!(
        next(&json!({"submission":"accepted","external_id":"123"})).unwrap(),
        Next::Poll("123")
    );
    assert_eq!(
        next(&json!({"provider_state":"success","output_count":3})).unwrap(),
        Next::Deliver(3)
    );
    // The task ID is encoded as a query value, never a path component.
    assert_eq!(
        next(&json!({"external_id":".."})).unwrap(),
        Next::Poll("..")
    );
    for malformed in [
        json!({"multimedia_version":2}),
        json!({"external_id":""}),
        json!({"provider_state":"success"}),
        json!({"submission":"other"}),
    ] {
        assert!(next(&malformed).is_err());
    }
}
