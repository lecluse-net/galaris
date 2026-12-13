//! Render an external Process result for the private Memory projection.
use super::export::sanitize_bounded;
use crate::core::editorial::redact_secrets;
use serde_json::Value;

const LIMIT: usize = 12_000;
const OMITTED: &str = "[sensitive output omitted]";

/// Redact structured fields before taking a byte preview. The final limit
/// applies to characters after indentation and free-text redaction.
pub(crate) fn memory_output(value: &Value) -> String {
    let Ok(mut cleaned) = sanitize_bounded(value.clone(), false, LIMIT) else {
        return OMITTED.into();
    };
    cleaned.sort_all_objects();
    let Ok(serialized) = serde_json::to_string_pretty(&cleaned) else {
        return OMITTED.into();
    };
    let Some(safe) = redact_secrets(&serialized) else {
        return OMITTED.into();
    };
    let mut chars = safe.char_indices();
    if let Some((cut, _)) = chars.nth(LIMIT - 1)
        && chars.next().is_some()
    {
        return format!("{}…", safe[..cut].trim_end());
    }
    safe
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn process_memory_output_masks_nested_credentials_and_inline_material() {
        let output = json!({
            "report": "Published report. password=synthetic, Bearer synthetic-value",
            "details": [{" Callback-Token ": "synthetic", "credentials": {"name": "synthetic"}}],
        });
        assert_eq!(
            memory_output(&output),
            r#"{
  "details": [
    {
      " Callback-Token ": "***",
      "credentials": "***"
    }
  ],
  "report": "Published report. password=[redacted], Bearer [redacted]"
}"#
        );
        assert_eq!(
            memory_output(&json!({"note": "-----BEGIN OPENSSH PRIVATE KEY-----"})),
            OMITTED
        );
    }

    #[test]
    fn process_memory_output_bounds_utf8_before_rendering_and_characters_after() {
        let preview = memory_output(&json!({"api-key":"synthetic","report":"🌿".repeat(4_000)}));
        let parsed: Value = serde_json::from_str(&preview).unwrap();
        assert_eq!(parsed["_truncated"], true);
        let text = parsed["preview"].as_str().unwrap();
        assert!(text.contains("***") && !text.contains("synthetic"));
        assert!(text.ends_with("🌿...(truncated)"));
        assert!(!text.contains('�'));

        let exact = memory_output(&json!("x".repeat(LIMIT - 2)));
        assert_eq!(exact.chars().count(), LIMIT);
        assert!(exact.ends_with('"'));
        let long = memory_output(&json!({"report":"x".repeat(LIMIT)}));
        assert_eq!(long.chars().count(), LIMIT);
        assert!(long.ends_with('…'));
    }
}
