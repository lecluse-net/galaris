#[test]
fn terminal_runner_receipt_does_not_clear_a_lost_service_call() {
    let mut pending = json!({"broker":{"started":true}});
    mark_stopped(&mut pending);
    assert_eq!(pending["uncertain"], true);
    let mut confirmed = json!({"broker":{"started":true,"reply":{"status":"completed"}}});
    mark_stopped(&mut confirmed);
    assert!(confirmed.get("uncertain").is_none());
}

#[tokio::test]
async fn silent_runner_yields_without_restarting_accepted_code() {
    let reply = observe(Some(Duration::from_millis(10)), std::future::pending()).await;
    assert!(matches!(reply, Observation::Unavailable));
    let accepted = json!({"accepted":true,"submitted":10});
    assert!(!can_submit(&accepted, 11));
    assert!(!can_submit(&json!({"submitted":10}), 86_410));
    assert!(matches!(observe(None, async { Observation::Running }).await, Observation::Running));
}
