//! Use a single live size limit for the event journal, output and error message.
//! Diagnostic exports also hide temporary download URLs.
use serde_json::Value;
use sqlx::PgConnection;

use crate::core::{http::ApiError, params};

pub(super) const NAME: &str = "PROCESS_SANITIZE_MAX_BYTES";

pub(in crate::app::process) async fn limit(db: &mut PgConnection) -> Result<usize, ApiError> {
    let stored = params::stored_value_in(db, NAME).await?;
    parse_limit(stored.as_deref())
}

pub(super) fn parse_limit(stored: Option<&str>) -> Result<usize, ApiError> {
    params::normalized_runtime_value(NAME, stored)
        .and_then(|value| value.parse().ok())
        .ok_or_else(ApiError::internal)
}

pub(in crate::app::process) fn clean(value: Value, max_bytes: usize) -> Result<Value, ApiError> {
    super::super::export::sanitize_bounded(value, false, max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn process_callback_sanitizer_matches_python_limits_and_masks_secrets() {
        let payload = json!([{
            " X-N8N-API-Key ": "hidden",
            "\u{1c}Authorization\u{1f}": "hidden",
            "set-cookie": ["hidden"],
            "Callback_Token": {"nested": "hidden"},
            "result": "ok"
        }]);
        let masked = clean(payload.clone(), 1024).unwrap();
        assert_eq!(
            masked,
            json!([{
                " X-N8N-API-Key ": "***",
                "\u{1c}Authorization\u{1f}": "***",
                "set-cookie": "***",
                "Callback_Token": "***",
                "result": "ok"
            }])
        );
        let preview = clean(payload, 48).unwrap();
        assert_eq!(preview["_truncated"], true);
        assert!(!preview["preview"].as_str().unwrap().contains("hidden"));

        // The serialized byte count includes the space after the colon.
        let unicode = json!({"x": "é"});
        assert_eq!(clean(unicode.clone(), 11).unwrap(), unicode);
        assert_eq!(
            clean(unicode, 8).unwrap(),
            json!({"_truncated": true, "preview": "{\"x\": \"...(truncated)"})
        );
        assert_eq!(clean(json!("abcdef"), 4).unwrap(), "abcd...(truncated)");
        let nested = (0..10).fold(json!({"token":"hidden","value":42}), |value, _| {
            json!([value])
        });
        let bounded = clean(nested, 1024).unwrap();
        assert_eq!(
            bounded.pointer(&"/0".repeat(10)),
            Some(&json!({"token":"***","value":42}))
        );
    }
}
