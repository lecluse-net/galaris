//! Critical deterministic checks are evaluated independently of the judge.
use crate::app::{harnesses::DriverPolicy, lab::datasets::case_edit};
use serde_json::{Value, json};
use std::collections::HashSet;

mod outcomes;
#[cfg(test)]
#[path = "../../tests/worker/candidate/objective_checks/mod.rs"]
mod tests;

#[derive(Default)]
struct Checks(Vec<Value>);

impl Checks {
    fn check(&mut self, code: &str, passed: bool, detail: &str) {
        self.0
            .push(json!({"code":code,"passed":passed,"detail":detail,"critical":true}));
    }
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
    }
}

pub(in crate::app::lab) fn check_output(
    mechanism: &str,
    native: &Value,
    output: &Value,
    expected: &Value,
) -> Value {
    let mut checks = Checks::default();
    if case_edit::validate_output(mechanism, output.clone()).is_err() {
        checks.check(
            "output_schema",
            false,
            "Output does not match the declared contract",
        );
        return Value::Array(checks.0);
    }
    checks.check(
        "output_schema",
        true,
        "Output matches the declared contract",
    );
    match mechanism {
        "topic_classification" => checks.check(
            "topic_alignment",
            array(&output["topics"]).len() == array(&native["messages"]).len(),
            "Exactly one Topic per input message",
        ),
        "dispatcher" => dispatcher(&mut checks, native, output),
        "planner" => planner(&mut checks, native, output),
        "memory_extraction" => {
            let id = |v: &Value| {
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            };
            let mut allowed: HashSet<_> = array(&native["existing_memories"])
                .iter()
                .map(|m| id(&m["id"]))
                .collect();
            let links = array(&output["operations"])
                .iter()
                .filter(|op| op["action"] == "LINK")
                .all(|op| allowed.remove(&id(&op["target_memory_id"])));
            checks.check(
                "memory_links",
                links,
                "LINK targets belong to the provided corpus and are unique",
            );
        }
        key if key.ends_with("_executor") => {
            let kind = key.trim_end_matches("_executor");
            let defaults = super::executor::defaults(kind, &native["tool_catalog"]);
            outcomes::check(&mut checks, kind, native, output, expected, &defaults);
        }
        _ => {}
    }
    Value::Array(checks.0)
}

fn dispatcher(checks: &mut Checks, native: &Value, output: &Value) {
    let route = output["route"].as_str();
    let effort = &output["effort"];
    checks.check(
        "active_route",
        matches!(route, Some("EXEC" | "PLAN")),
        "Active Work routes are EXEC and PLAN",
    );
    let policy = &native["pipeline_policy"];
    let driver =
        DriverPolicy::for_driver(native["driver_code"].as_str().filter(|s| !s.is_empty())).ok();
    // Lab grades the recorded choices, including constrained historical policies.
    let allowed = match route {
        Some("PLAN") => {
            effort == "high"
                && policy["use_planner"]
                    .as_bool()
                    .unwrap_or_else(|| driver.is_some_and(|p| p.use_planner))
        }
        Some("EXEC") => policy["execution_efforts"].as_array().map_or_else(
            || {
                driver.is_some_and(|p| {
                    effort == "standard" || (effort == "high" && p.supports_high_effort)
                })
            },
            |efforts| {
                efforts.contains(effort) && matches!(effort.as_str(), Some("standard" | "high"))
            },
        ),
        _ => false,
    };
    checks.check(
        "harness_choice",
        allowed,
        "The route/effort pair must be exposed by the selected harness",
    );
    for (key, field) in [("forced_route", "route"), ("forced_effort", "effort")] {
        if present(&native[key]) {
            checks.check(
                key,
                output[field] == native[key],
                "Forced routing constraints must be respected",
            );
        }
    }
}

fn planner(checks: &mut Checks, native: &Value, output: &Value) {
    let questions = present(&output["clarification_questions"]);
    let steps = array(&output["steps"]);
    let brief = present(&output["brief"]);
    checks.check(
        "plan_completeness",
        if questions {
            steps.is_empty() && !brief
        } else {
            !steps.is_empty() && brief
        },
        "Return a brief and executable steps, or clarification questions without a plan",
    );
    let catalog = array(&native["tool_catalog"]);
    let allowed: HashSet<_> = catalog
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let permitted = |tools: &Value| {
        array(tools)
            .iter()
            .all(|t| t.as_str().is_some_and(|name| allowed.contains(name)))
    };
    let mut pending = vec![(steps, 1u64)];
    let (mut depth, mut leaves, mut usable) = (0, 0u64, true);
    while let Some((group, level)) = pending.pop() {
        for step in group {
            let children = array(step.get("steps").unwrap_or(&step["children"]));
            let collection = &step["collection"];
            depth = depth.max(level + u64::from(present(collection)));
            usable &= permitted(&step["tools"]) && permitted(&collection["inventory_tools"]);
            if children.is_empty() {
                leaves += 1;
                usable &= present(&step["tools"]);
            } else {
                pending.push((children, level + 1));
            }
        }
    }
    checks.check(
        "plan_limits",
        native["max_leaves"].as_u64().is_some_and(|n| leaves <= n)
            && native["max_depth"].as_u64().is_some_and(|n| depth <= n),
        "Plan depth and leaf budgets",
    );
    checks.check(
        "clarification_policy",
        native["can_clarify"] == true || !questions,
        "Clarification requires permission",
    );
    if !catalog.is_empty() {
        checks.check(
            "plan_tool_selection",
            usable,
            "Every executable leaf declares usable tools from the supplied catalog",
        );
    }
}
