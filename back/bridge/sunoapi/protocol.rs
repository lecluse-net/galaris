use galaris_app_multimedia::contracts::ExchangeError;
use serde_json::Value;
pub fn model_supported(model: &str) -> bool {
    matches!(
        model,
        "V4" | "V4_5"
            | "V4_5PLUS"
            | "V4_5ALL"
            | "V5"
            | "V5_5"
            | "V6"
            | "V6_WILD"
            | "V6_MINI"
            | "V6_1"
            | "V6_1_WILD"
    )
}
pub fn status_code(wire: &Value, post: bool) -> Result<(), ExchangeError> {
    match wire["code"].as_u64() {
        Some(200) => Ok(()),
        // A provider-level 429 rejects a new generation. During polling it
        // only limits the read and must not terminate an admitted task.
        Some(code)
            if (400..500).contains(&code)
                && !matches!(code, 408 | 455)
                && (post || code != 429) =>
        {
            Err(ExchangeError::Rejected)
        }
        _ => Err(if post {
            ExchangeError::UncertainSubmission
        } else {
            ExchangeError::Unavailable
        }),
    }
}
