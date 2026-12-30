//! Keep runs comparable with the four independent digests in
//! app.lab.inference_profile.benchmark_fingerprints.
use crate::app::lab::datasets::commands::restore::fingerprint;
use serde_json::{Value, json};

pub(super) fn benchmark_fingerprints(
    cases: &[Value],
    configuration: &Value,
    candidate: &Value,
    judge: &Value,
) -> Option<Value> {
    let empty = json!({});
    let binding = candidate.get("binding")?;
    let mut corpus = Vec::with_capacity(cases.len());
    let mut reasoning = Vec::with_capacity(cases.len());
    for case in cases {
        let input = &case["input_data"];
        let variable = input.get("variable_value")?;
        let expected = case.get("expected_output")?;
        corpus.push(json!({
            "variable": variable,
            "context": input.get("context").unwrap_or(&empty),
            "expected": expected,
        }));
        reasoning.push(&case["reasoning_effort"]);
    }

    let mut context = configuration.as_object()?.clone();
    for key in [
        "dataset_id",
        "dataset_revision",
        "dataset_name",
        "rubric",
        "judge_reasoning_effort",
        "fingerprints",
    ] {
        context.remove(key);
    }
    if let Some(algorithm) = context.get_mut("algorithm").and_then(Value::as_object_mut) {
        algorithm.remove("rubric");
        algorithm.remove("judge_inference");
    }

    // Parameters intentionally occur both at the top level and in configuration.
    Some(json!({
        "corpus": fingerprint(&Value::Array(corpus)),
        "context": fingerprint(&json!({
            "parameters": configuration.get("parameters").unwrap_or(&empty),
            "configuration": context,
        })),
        "candidate": fingerprint(&json!({"binding": binding, "reasoning": reasoning})),
        "judge": fingerprint(&json!({
            "binding": judge["binding"],
            "rubric": configuration["rubric"],
            "reasoning": configuration["judge_reasoning_effort"],
        })),
    }))
}

#[cfg(test)]
#[path = "../../../tests/datasets/runs/start/fingerprints/mod.rs"]
mod tests;
