use serde_json::Value;

use crate::app::dispatch::plan::PlanLimits;
use crate::app::inference::{
    contracts::InferenceError,
    facade::OutputValidator,
};

pub(in crate::app::orchestration::work) fn validator(limits: PlanLimits) -> OutputValidator {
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
        too_deep |= depth + usize::from(has_collection) > limits.max_depth;
        if children.is_empty() {
            leaf_count += 1;
        } else {
            steps.push((children.iter(), depth + 1));
        }
    }
    if !clarification && too_deep {
        return Err(InferenceError::InvalidOutput(
            "Plan exceeds maximum depth.",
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
