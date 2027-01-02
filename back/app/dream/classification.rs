use serde::Serialize;
use serde_json::Value;
#[derive(Default, Serialize)]
pub struct Decision {
    pub action: Option<String>,
    pub reason: Option<String>,
    pub confidence: Option<f64>,
}
pub fn decision(payload: &Value, forced: Option<&str>) -> Decision {
    let diagnostics = &payload["diagnostics"];
    let classified = &diagnostics["classification"];
    let choice = &payload["decision"];
    let action = forced
        .or_else(|| diagnostics["resolution"].as_str().filter(|s| !s.is_empty()))
        .or_else(|| choice["action"].as_str())
        .filter(|s| matches!(*s, "reuse" | "create" | "continuity"));
    let (reason, score) = if action == Some("continuity") {
        let semantic = &diagnostics["semantic_continuity"];
        (
            semantic["reason"].as_str(),
            &semantic["same_topic_probability"],
        )
    } else {
        (
            choice["reason"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| classified["reason"].as_str()),
            if choice["confidence"].is_null() {
                &classified["confidence"]
            } else {
                &choice["confidence"]
            },
        )
    };
    Decision {
        action: action.map(str::to_owned),
        reason: reason
            .filter(|s| !s.is_empty())
            .map(|s| s.trim().to_owned()),
        confidence: score
            .as_f64()
            .or_else(|| score.as_str()?.parse().ok())
            .filter(|v| (0.0..=1.0).contains(v)),
    }
}
