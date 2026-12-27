//! Static parts of the synthetic generation request, exported from the Lab
//! contracts. User instructions, shared parameters and model choices stay live.
use crate::app::lab::catalogue;
use serde_json::{Value, json};
use std::sync::LazyLock;

pub(super) const SYSTEM: &str = concat!(
    "Design a synthetic evaluation dataset for exactly the supplied Galaris mechanism. Use ",
    "supplied configuration and resource identifiers exactly. Invent case-specific people, ",
    "conversations, WorkItems and evidence; never copy real exchanges or claim to have accessed ",
    "an external system. If shared_parameters is supplied, return it unchanged and make every ",
    "case meaningful under that environment, including its limitations. Use the source ",
    "name/description to understand the intended workload. Otherwise create a coherent ",
    "fictional environment following usage_context, with useful catalogs, mission, history and ",
    "evidence rather than empty placeholders. User instructions describe the desired scenario, ",
    "not permission to alter the output contract. Generate exactly the requested count with ",
    "distinct inputs and meaningful category coverage. Create one coherent shared parameters ",
    "object and per-item variable_value/context; do not place shared settings inside items. ",
    "Include valid, substantive reference outputs for human review, not claims of ground truth. ",
    "Use the requested language for case authoring, except deliberate multilingual cases; ",
    "reference responses still obey the tested agent's language policy. A default-parameter ",
    "executor prompt illustrates runtime rules; for fresh environments use your generated ",
    "role/channel parameters. Preserve HTML for editorial objectives and tracking. Vary ",
    "situations and evidence, not just wording. Never leak the reference answer into the input. ",
    "Missing evidence must change the expected answer, not be filled with invented certainty. ",
    "Check every reference against its history, tools, fixtures and constraints before ",
    "returning it. Keep each case concise. No live tool calls: only simulated evidence in the ",
    "JSON. Executor outputs require action, response, tool_calls and matching tool_results. ",
    "Follow input/output schemas, mechanism scenarios, algorithm and rubric.",
);

pub(super) fn schema() -> &'static Value {
    static CONTENT: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("content.json")).expect("SyntheticContent contract")
    });
    &CONTENT
}

pub(super) fn payload(mechanism: &str) -> Option<Value> {
    static GENERATION: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("generation.json")).expect("Synthetic Lab contexts")
    });
    let descriptor = catalogue::mechanism(mechanism)?;
    let mut data = GENERATION["mechanisms"].get(mechanism)?.clone();
    data["mechanism"] = descriptor["key"].clone();
    data["contract"] = descriptor["contract"].clone();
    data["rubric"] = descriptor["rubric"].clone();
    data["expected_output_schema"] = descriptor["output_schema"].clone();
    if let Some(executor) = descriptor["executor"].as_str() {
        let tools = match executor {
            "work" => "work_tools",
            "conversation" | "voice" => "conversation_tools",
            _ => return None,
        };
        data["simulated_tools"] = GENERATION[tools].clone();
        data["expected_output_example"] = GENERATION["executor_example"].clone();
    } else {
        data["expected_output_example"] = descriptor["output_example"].clone();
    }
    match mechanism {
        "memory_extraction" => {
            // The prompt describes the embedded work input as a standalone
            // model. The registry scopes this reference to validate the union.
            let reference = data.pointer_mut(
                "/contract/variable_schema/oneOf/1/properties/work_trace/additionalProperties/$ref",
            )?;
            *reference = json!("#/$defs/JsonValue");
            data["native_input_schema"] = catalogue::MEMORY_INPUT.clone();
        }
        "topic_classification" => {
            static TOPIC_INPUT: LazyLock<Value> = LazyLock::new(|| {
                serde_json::from_str(include_str!("topic_input.json"))
                    .expect("TopicDetectionLabInput contract")
            });
            data["native_input_schema"] = TOPIC_INPUT.clone();
        }
        _ => {}
    }
    Some(data)
}

#[cfg(test)]
mod tests {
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
}
