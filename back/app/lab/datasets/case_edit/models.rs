//! Canonical Lab expectations. These output models ignore extra fields and
//! use empty lists for optional arrays without an explicit schema default.
use super::{ApiError, Value, invalid, json};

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
    let definition = crate::app::lab::catalogue::mechanism(mechanism).ok_or_else(invalid)?;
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

#[cfg(test)]
include!("../../tests/datasets/case_edit/models/cases.rs");
