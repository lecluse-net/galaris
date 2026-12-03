//! Planner output policy for a new plan, a recovery fragment, or final synthesis.

use std::io::{BufRead, Write};

use galaris_llm::structured;
use galaris_runtime_protocol::receive;
use serde::Deserialize;
use serde_json::Value;

const MAX_MECHANICAL_BATCH_ITEMS: u64 = 5;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Plan,
    Recovery,
    Synthesis,
}

#[derive(Deserialize)]
struct Planner {
    stage: Stage,
    max_depth: usize,
    max_leaves: usize,
    #[serde(flatten)]
    request: structured::Request,
}

impl Planner {
    fn validate(&self, result: &Value) -> Result<(), &'static str> {
        if matches!(self.stage, Stage::Synthesis) {
            return result
                .as_str()
                .map(|_| ())
                .ok_or("Return the final answer as text.");
        }
        let steps = result["steps"]
            .as_array()
            .ok_or("Return a list of steps.")?;
        let is_clarification = matches!(self.stage, Stage::Plan)
            && result["clarification_questions"]
                .as_array()
                .is_some_and(|questions| !questions.is_empty());
        if matches!(self.stage, Stage::Recovery) {
            match result["outcome"].as_str() {
                Some("REPLAN") if !steps.is_empty() => {}
                Some("FAIL") if steps.is_empty() => {}
                _ => {
                    return Err(
                        "Choose REPLAN with recovery steps or FAIL with no executable steps.",
                    );
                }
            }
        }
        let mut leaves = 0;
        self.validate_steps(steps, 1, &mut leaves, !is_clarification)
    }

    fn validate_steps(
        &self,
        steps: &[Value],
        depth: usize,
        leaves: &mut usize,
        enforce_bounds: bool,
    ) -> Result<(), &'static str> {
        let mut closing_seen = false;
        for step in steps {
            let closing = step["run_after_failure"] == true;
            if closing_seen && !closing && (enforce_bounds || depth > 1) {
                return Err("Actions that run after failure must be trailing steps.");
            }
            closing_seen |= closing;
            let children = step["steps"]
                .as_array()
                .ok_or("Return a list of substeps.")?;
            let collection = !step["collection"].is_null();
            validate_work_unit(step, children, collection, closing)?;
            if enforce_bounds && depth + usize::from(collection) > self.max_depth {
                return Err("Plan exceeds maximum depth; keep complete work in each leaf.");
            }
            if children.is_empty() {
                *leaves += 1;
                if enforce_bounds && *leaves > self.max_leaves {
                    return Err("Plan exceeds the maximum number of leaves.");
                }
            } else {
                self.validate_steps(children, depth + 1, leaves, enforce_bounds)?;
            }
        }
        Ok(())
    }
}

fn validate_work_unit(
    step: &Value,
    children: &[Value],
    collection: bool,
    closing: bool,
) -> Result<(), &'static str> {
    if collection {
        if !children.is_empty() {
            return Err("A collection cannot also contain static substeps.");
        }
        let tools = step["collection"]["inventory_tools"]
            .as_array()
            .ok_or("Return the exact inventory tools.")?;
        if !["file_create", "file_read"]
            .iter()
            .all(|required| tools.iter().any(|tool| tool == *required))
        {
            return Err("Collection discovery requires file_create and file_read.");
        }
    }
    if closing && (collection || !children.is_empty()) {
        return Err("An action that runs after failure must be a leaf.");
    }
    let small_batch = step["item_work"] == "mechanical"
        && step["item_count"]
            .as_u64()
            .is_some_and(|n| n <= MAX_MECHANICAL_BATCH_ITEMS);
    if children.is_empty() && !collection && step["item_count"] != 1 && !small_batch {
        return Err("Repeated or unbounded work needs substeps or a collection.");
    }
    Ok(())
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let planner: Planner =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid Rust planner request")?;
    structured::run(
        input,
        output,
        &planner.request,
        |candidate| {
            if matches!(planner.stage, Stage::Synthesis) {
                candidate.is_string()
            } else {
                candidate.is_object()
            }
        },
        |result| planner.validate(result),
        "Return a result matching the requested planning output.",
    )
}
