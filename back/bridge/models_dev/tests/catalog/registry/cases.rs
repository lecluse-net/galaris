#[cfg(test)]
#[test]
fn oversized_catalogues_remain_usable_without_retaining_keys_or_nested_metadata() {
    use serde_json::json;
    assert!(Registry::project(json!({})).is_err());
    let rows = json!({"provider":{"models":{
        "first":{"name":"One"},
        "second":{"name":"Two","cost":{"input":"0.5"}}
    }}});
    assert!(Registry::bounded(rows.clone(), 2, 2048).unwrap().retain);
    let mut long_key = rows.clone();
    long_key["provider"]["models"]["x".repeat(2048)] = json!({});
    let mut nested = rows.clone();
    nested["provider"]["models"]["second"]["cost"]["input"] = json!("1".repeat(2048));
    for (input, limit) in [(rows, 1), (long_key, 3), (nested, 2)] {
        let registry = Registry::bounded(input, limit, 2048).unwrap();
        assert!(!registry.retain);
        assert_eq!(
            registry
                .provider("provider")
                .unwrap()
                .model("first")
                .unwrap()["name"],
            "One"
        );
    }
}
