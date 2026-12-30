use super::super::scalar_reply;
use super::*;

#[test]
fn process_inputs_preserve_dates_and_structured_data_without_nested_references() {
    let date = json!({"name":"day","type":"date","nullable":false});
    assert!(scalar_reply(&date, &json!("2024-02-29"), false).is_some());
    assert!(scalar_reply(&date, &json!("2026-02-29"), false).is_none());
    let items = json!({"name":"items","type":"array","nullable":false});
    let raw = json!([{"active":false,"quantity":0,"price":1.5}, [], "item"]);
    let value = scalar_reply(&items, &raw, false).unwrap();
    assert_eq!(plain(&value), Some(raw));
    assert_eq!(scalar_reply(&items, &value, true), Some(value));
    let nested = |item: Value| json!({"type":"array","value":[item]});
    assert!(scalar_reply(&items, &nested(json!({"type":"date","value":null})), true).is_some());
    let large = nested(json!({"type":"int","value":9_007_199_254_740_993_u64}));
    assert_eq!(scalar_reply(&items, &large, true), Some(large));
    for invalid in [
        json!({"type":"File","value":"file://00000000-0000-4000-8000-000000000001"}),
        json!({"type":"string","value":"invalid\0text"}),
        json!({"type":"int","value":1.5}),
    ] {
        assert!(scalar_reply(&items, &nested(invalid), true).is_none());
    }
}
