#[test]
fn bundled_inventory_has_unambiguous_names_and_valid_parameters() {
    let mut names = BTreeSet::new();
    assert!(!definitions().is_empty());
    for tool in definitions() {
        let name = tool.name.as_str();
        assert!(!tool.service.trim().is_empty() && !name.trim().is_empty());
        assert!(names.insert(name), "Ambiguous tool name: {name}");
        assert!(!tool.description.trim().is_empty(), "Missing description: {name}");
        assert!(!tool.enabled || tool.conversation, "Invalid conversation default: {name}");
        assert_eq!(tool.schema["type"], "object", "Invalid arguments: {name}");
        jsonschema::validator_for(&tool.schema)
            .unwrap_or_else(|error| panic!("Invalid schema for {name}: {error}"));
        if let Some(fields) = tool.schema["required"].as_array() {
            for field in fields {
                let key = field.as_str().expect("required argument name");
                assert!(tool.schema["properties"].get(key).is_some(), "{name} requires unknown {key}");
            }
        }
    }
}
