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
    fn process_memory_output_keeps_long_multibyte_text_after_redaction() {
        let report = "🌿".repeat(12_001);
        let text = memory_output(&json!({"api-key":"synthetic","report":report}));
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["api-key"], "***");
        assert_eq!(parsed["report"], report);
    }
