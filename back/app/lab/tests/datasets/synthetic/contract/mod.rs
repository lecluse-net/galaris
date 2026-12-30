use super::*;

#[test]
fn generation_describes_every_registered_mechanism_and_only_simulated_executor_tools() {
    for descriptor in catalogue::REGISTRY.iter() {
        let mechanism = descriptor["key"].as_str().unwrap();
        let data = payload(mechanism).unwrap();
        assert_eq!(data["contract"]["key"], mechanism);
        for field in ["scenarios", "usage_context"] {
            assert!(!data[field].as_str().unwrap().trim().is_empty());
        }
        assert!(!data["rubric"]["dimensions"].as_array().unwrap().is_empty());
        assert!(data["expected_output_schema"].is_object());
        assert_eq!(
            data.get("native_input_schema").is_some(),
            matches!(mechanism, "topic_classification" | "memory_extraction")
        );
        if let Some(executor) = descriptor["executor"].as_str() {
            let tools = data["simulated_tools"].as_array().unwrap();
            assert!(!tools.is_empty());
            assert_eq!(
                tools
                    .iter()
                    .any(|tool| tool["name"] == "executor_tool_call"),
                executor == "work"
            );
            let output = jsonschema::validator_for(&data["expected_output_schema"]).unwrap();
            assert!(output.is_valid(&data["expected_output_example"]));
        } else {
            assert!(data.get("simulated_tools").is_none());
        }
    }
    assert!(payload("unregistered").is_none());
}

#[test]
fn structured_contract_accepts_large_batches_and_still_requires_references() {
    let validator = jsonschema::validator_for(schema()).unwrap();
    let case = json!({
        "name":"Parcel tracking", "categories":["nominal"],
        "input_data":{"variable_value":"Locate the parcel"},
        "expected_output":{"action":"reply"}
    });
    let mut batch =
        json!({"description":"Fictional delivery", "parameters":{}, "cases":[case]});
    assert!(validator.is_valid(&batch));
    batch["cases"][0]
        .as_object_mut()
        .unwrap()
        .remove("expected_output");
    assert!(!validator.is_valid(&batch));
    batch["cases"] = Value::Array(vec![case; 21]);
    assert!(validator.is_valid(&batch));
}
