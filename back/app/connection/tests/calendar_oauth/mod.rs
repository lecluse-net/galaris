use super::*;

#[test]
fn historical_bindings_preserve_python_json_separators_and_unicode_escaping() {
    assert_eq!(
        legacy_json(&json!([1,{"z":null,"a":"é ☀ 𝄞"}])),
        "[1, {\"a\": \"\\u00e9 \\u2600 \\ud834\\udd1e\", \"z\": null}]"
    );
}
