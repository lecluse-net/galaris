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

#[test]
fn service_signal_media_inventory_preserves_bindings_and_permissions() {
    use crate::app::services::native_capabilities as caps;
    let media: BTreeMap<_, _> = definitions().iter()
        .filter(|tool| tool.service == "multimedia")
        .map(|tool| (tool.name.as_str(), tool.default))
        .collect();
    for native in caps::for_configuration("multimedia", false) {
        assert_eq!(media.get(native.name), Some(&native.capability().default), "{}", native.name);
    }
    assert!(media.contains_key("image_generate"));
    assert!(media.contains_key("music_generate"));
}
