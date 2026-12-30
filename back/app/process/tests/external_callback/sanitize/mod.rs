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
