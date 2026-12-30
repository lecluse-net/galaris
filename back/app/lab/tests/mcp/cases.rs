#[test]
fn lab_pagination_accepts_empty_options_and_rejects_ambiguous_values() {
    for op in LabRead::ALL.into_iter().filter(|op| op.paged()) {
        let schema = schema(op);
        assert!(schema["required"].as_array().unwrap().iter().any(|key| key == "pagination"));
        let page = &schema["properties"]["pagination"];
        assert_eq!(page["properties"]["limit"]["default"], 50);
        let validator = jsonschema::validator_for(page).unwrap();
        for input in [json!({}), json!({"limit":10}), json!(null), json!({"limit":-1}), json!({"offset":-1}), json!({"unknown":true})] {
            assert_eq!(validator.is_valid(&input), super::datasets::mcp::Page::parse(&input).is_ok());
        }
    }
}
