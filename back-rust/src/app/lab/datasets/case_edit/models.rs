//! Canonical Lab expectations. These output models ignore extra fields and
//! use empty lists for optional arrays without an explicit schema default.
use super::{ApiError, MECHANISMS, Value, invalid, json};

fn fill(value: &mut Value, schema: &Value) -> Result<(), ApiError> {
    let properties = schema["properties"].as_object().ok_or_else(invalid)?;
    let fields = value.as_object_mut().ok_or_else(invalid)?;
    if schema["additionalProperties"] != false {
        fields.retain(|name, _| properties.contains_key(name));
    }
    for (name, spec) in properties {
        if let Some(default) = spec.get("default") {
            fields.entry(name).or_insert_with(|| default.clone());
        } else if spec["type"] == "array"
            && !schema["required"].as_array().is_some_and(|required| {
                required
                    .iter()
                    .any(|key| key.as_str() == Some(name.as_str()))
            })
        {
            fields.entry(name).or_insert(json!([]));
        }
    }
    Ok(())
}

pub(super) fn normalize(mechanism: &str, output: &mut Value) -> Result<(), ApiError> {
    let definition = MECHANISMS
        .iter()
        .find(|item| item["key"] == mechanism)
        .ok_or_else(invalid)?;
    let schema = &definition["algorithm"]["output_schema"];
    fill(output, schema)?;
    let nested: &[(&str, &str)] = match mechanism {
        "work_analysis" => &[
            ("findings", "AnalysisFinding"),
            ("root_causes", "AnalysisRootCause"),
            ("recommendations", "AnalysisRecommendation"),
        ],
        "outcome_reflection" => &[("lessons", "ExperienceLesson")],
        "memory_extraction" => {
            let operations = output["operations"].as_array_mut().ok_or_else(invalid)?;
            if operations.len() > 12 {
                return Err(invalid());
            }
            for operation in operations {
                let model = match operation["action"].as_str() {
                    Some("LINK") => "MemoryLinkOperation",
                    Some("CREATE") => "MemoryCreateOperation",
                    Some("ENRICH") => "MemoryEnrichOperation",
                    Some("CONTRADICT") => "MemoryContradictOperation",
                    _ => return Err(invalid()),
                };
                fill(operation, &schema["$defs"][model])?;
                if let Some(temporal) = operation.get_mut("temporal") {
                    super::memory::normalize_anchor(temporal)?;
                }
                if !operation["fact"].is_null() {
                    fill(&mut operation["fact"], &schema["$defs"]["AtomicMemoryFact"])?;
                }
            }
            &[]
        }
        _ => return Err(invalid()),
    };
    for &(key, model) in nested {
        for item in output[key].as_array_mut().ok_or_else(invalid)? {
            fill(item, &schema["$defs"][model])?;
        }
    }
    Ok(())
}

#[test]
fn editor_expectations_apply_nested_defaults_and_discard_extras() {
    let save = |key: &str, variable: Value, output: Value| {
        let input = serde_json::from_value(json!({"variable_value":variable})).unwrap();
        super::validate(key, input, output, &Value::Null).map(|(_, oracle)| oracle)
    };
    let work = |output| save("work_analysis", json!({"selected_work":{}}), output);
    let mut analysis = json!({"verdict":"inconclusive","confidence":0,"summary":"","goal_assessment":"","observed_outcome":"","extra":true});
    let saved = work(analysis.clone()).unwrap();
    assert!(saved.get("extra").is_none());
    for name in [
        "strengths",
        "findings",
        "root_causes",
        "recommendations",
        "missing_evidence",
        "next_questions",
    ] {
        assert_eq!(saved[name], json!([]));
    }
    analysis["root_causes"] = json!([{"cause":"Sample","confidence":0.5,"extra":42}]);
    assert_eq!(
        work(analysis).unwrap()["root_causes"],
        json!([{"cause":"Sample","confidence":0.5,"evidence":[]}])
    );

    let reflect = |output| {
        save(
            "outcome_reflection",
            json!({"terminal_status":"completed"}),
            output,
        )
    };
    assert_eq!(
        reflect(json!({"extra":true})).unwrap(),
        json!({"lessons":[]})
    );
    let mut lesson = json!({"outcome_kind":"mixed","lesson_kind":"observation","situation":"Delay",
        "applicability":"Draft","observed_result":"Partial","confidence":0.5,"extra":true});
    assert!(reflect(json!({"lessons":[lesson]})).is_err());
    lesson["evidence_refs"] = json!(["item-1"]);
    let saved = reflect(json!({"lessons":[lesson]})).unwrap();
    let lesson = &saved["lessons"][0];
    assert_eq!(lesson["recommended_action"], "");
    assert_eq!(lesson["avoid_action"], "");
    assert_eq!(lesson["scope"], "agent");
    assert!(lesson.get("extra").is_none());
}
