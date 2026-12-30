use super::*;

#[test]
fn dictionary_catalog_options_preserve_types_order_and_quoting() {
    let options = dictionary_options(
        r#""a,b""c" = E'can''t, back\\slash', negative = -.5, scale = 001., boolean = 'true', empty = ''"#,
    )
    .unwrap();
    let exported = serde_json::to_value(&options).unwrap();
    assert_eq!(
        exported,
        serde_json::json!([
            {"name": "a,b\"c", "value": "can't, back\\slash"},
            {"name": "negative", "value": "-0.5".parse::<Number>().unwrap()},
            {"name": "scale", "value": "1.0".parse::<Number>().unwrap()},
            {"name": "boolean", "value": "true"},
            {"name": "empty", "value": ""}
        ])
    );
    let encoded = serde_json::to_string(&options).unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<DictionaryOption>>(&encoded).unwrap(),
        options
    );
    assert!(dictionary_options("maxlen = 4, ").is_none());
}
