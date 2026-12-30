use super::*;
use serde_json::json;

#[test]
fn human_choice_takes_precedence_over_continuity_diagnostics() {
    let payload = json!({"diagnostics":{"resolution":"continuity",
        "semantic_continuity":{"reason":"same subject","same_topic_probability":"0.8"}},
        "decision":{"reason":" manual selection ","confidence":2.5}});
    let automatic = decision(&payload, None);
    assert_eq!(automatic.confidence, Some(0.8));
    assert_eq!(automatic.reason.as_deref(), Some("same subject"));
    let confirmed = decision(&payload, Some("reuse"));
    assert_eq!(confirmed.action.as_deref(), Some("reuse"));
    assert_eq!(confirmed.reason.as_deref(), Some("manual selection"));
    assert_eq!(confirmed.confidence, None);
    let reason = "description ".repeat(100);
    let long = decision(&json!({"decision":{"reason":reason}}), Some("reuse"));
    assert_eq!(long.reason.as_deref(), Some(reason.trim()));
}
