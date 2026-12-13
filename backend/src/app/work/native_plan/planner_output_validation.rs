use serde_json::Value;

use crate::app::dispatch::plan::{PlanLimits, repeated_work_requires_structure};
use crate::app::harness::{
    contracts::InferenceError,
    inference::OutputValidator,
};

pub(in crate::app::work) fn validator(limits: PlanLimits) -> OutputValidator {
    Box::new(move |candidate| validate_output(candidate, limits))
}

/// Apply the planner's model validation using the limits frozen in the PLAN
/// attempt. The publication pipeline checks the materialization rules later.
fn validate_output(candidate: &Value, limits: PlanLimits) -> Result<(), InferenceError> {
    let clarification = candidate["clarification_questions"]
        .as_array()
        .is_some_and(|questions| !questions.is_empty());
    let mut steps = vec![(children(candidate).iter(), limits.parent_depth + 1)];
    let mut too_deep = false;
    let mut leaf_count = 0;
    while let Some((batch, depth)) = steps.last_mut() {
        let Some(step) = batch.next() else {
            steps.pop();
            continue;
        };
        let depth = *depth;
        let children = children(step);
        let has_collection = !step["collection"].is_null();
        if repeated_work_requires_structure(
            !children.is_empty() || has_collection,
            step["item_count"].as_u64(),
            step["item_work"] == "mechanical",
        ) {
            return Err(InferenceError::InvalidOutput(
                "Repeated or unbounded work needs substeps or a collection.",
            ));
        }
        too_deep |= depth + usize::from(has_collection) > limits.max_depth;
        if children.is_empty() {
            leaf_count += 1;
        } else {
            steps.push((children.iter(), depth + 1));
        }
    }
    if !clarification && too_deep {
        return Err(InferenceError::InvalidOutput(
            "Plan exceeds maximum depth; do not flatten work into a leaf.",
        ));
    }
    if !clarification && leaf_count > limits.max_leaves {
        return Err(InferenceError::InvalidOutput(
            "Plan too large; respect the maximum number of leaves.",
        ));
    }
    Ok(())
}

fn children(step: &Value) -> &[Value] {
    step["steps"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}
