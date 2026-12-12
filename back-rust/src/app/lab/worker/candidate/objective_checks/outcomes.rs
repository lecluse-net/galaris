//! Case-owned executor expectations never enter the candidate's prompt.
use super::{Checks, Value, array, present};

fn selected(call: &Value) -> (&str, &Value) {
    let args = &call["arguments"];
    if call["name"] == "executor_tool_call" {
        (
            args["tool_name"].as_str().unwrap_or_default(),
            &args["arguments"],
        )
    } else {
        (call["name"].as_str().unwrap_or_default(), args)
    }
}

// Tool binding may normalize 5.0 to 5. Do not apply this to case-owned JSON,
// where revision numbers and booleans must remain distinct.
fn equivalent(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, v)| b.get(key).is_some_and(|w| equivalent(v, w)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(v, w)| equivalent(v, w))
        }
        (Value::Number(a), Value::Number(b)) if a.is_f64() != b.is_f64() => {
            // Conversion of a large integer to f64 can silently change a revision.
            let (float, integer) = if a.is_f64() { (a, b) } else { (b, a) };
            let integer = integer
                .as_i64()
                .map(i128::from)
                .or_else(|| integer.as_u64().map(i128::from));
            float
                .as_f64()
                .is_some_and(|n| n.fract() == 0.0 && Some(n as i128) == integer)
        }
        _ => left == right,
    }
}

fn evidence(call: &Value, result: &Value, defaults: &Value) -> bool {
    let Some(name) = call["name"].as_str() else {
        return false;
    };
    let (Some(left), Some(right)) = (
        call["arguments"].as_object(),
        result["arguments"].as_object(),
    ) else {
        return false;
    };
    let defaults = &defaults[name];
    result["name"] == name
        && left.keys().chain(right.keys()).all(|key| {
            match (
                left.get(key).or_else(|| defaults.get(key)),
                right.get(key).or_else(|| defaults.get(key)),
            ) {
                (Some(l), Some(r)) => equivalent(l, r),
                _ => false,
            }
        })
}

fn contains(actual: &Value, expected: &Value) -> bool {
    if let Some(map) = expected.as_object() {
        actual.is_object()
            && map
                .iter()
                .all(|(key, v)| actual.get(key).is_some_and(|a| contains(a, v)))
    } else {
        actual == expected
    }
}

fn matches_call(required: &Value, name: &str, args: &Value, result: &Value) -> bool {
    let successful = result["success"] != false && !present(&result["error"]);
    if required["tool"] != name
        || successful != required["successful"].as_bool().unwrap_or(true)
        || required
            .get("arguments")
            .is_some_and(|v| !contains(args, v))
    {
        return false;
    }
    for field in [
        "argument_json",
        "argument_values",
        "argument_any_values",
        "argument_forbidden_values",
    ] {
        for (key, values) in required[field].as_object().into_iter().flatten() {
            let Some(text) = args[key].as_str() else {
                return false;
            };
            let found = |v: &Value| v.as_str().is_some_and(|s| text.contains(s));
            let passed = match field {
                "argument_json" => {
                    serde_json::from_str::<Value>(text).is_ok_and(|v| contains(&v, values))
                }
                "argument_values" => array(values).iter().all(found),
                "argument_any_values" => array(values).iter().any(found),
                _ => !array(values).iter().any(found),
            };
            if !passed {
                return false;
            }
        }
    }
    true
}

// Augmenting paths let a more specific requirement claim an earlier receipt
// only if the previous requirement can move to another matching position.
fn assign(
    index: usize,
    candidates: &[Vec<usize>],
    assigned: &mut [Option<usize>],
    visited: &mut [bool],
) -> bool {
    for &pos in &candidates[index] {
        if std::mem::replace(&mut visited[pos], true) {
            continue;
        }
        if assigned[pos].is_none_or(|prior| assign(prior, candidates, assigned, visited)) {
            assigned[pos] = Some(index);
            return true;
        }
    }
    false
}

pub(super) fn check(
    checks: &mut Checks,
    kind: &str,
    native: &Value,
    output: &Value,
    expected: &Value,
    defaults: &Value,
) {
    let calls = array(&output["tool_calls"]);
    let results = array(&output["tool_results"]);
    checks.check(
        "tool_evidence",
        output.is_object()
            && ["tool_calls", "tool_results"]
                .iter()
                .all(|key| output.get(*key).is_none_or(Value::is_array))
            && calls.len() == results.len()
            && calls
                .iter()
                .zip(results)
                .all(|(c, r)| evidence(c, r, defaults)),
        "Every tool call has its own matching recorded result",
    );
    let calls: Vec<_> = calls.iter().map(selected).collect();
    let allowed = calls.iter().all(|(name, _)| {
        array(&native["available_tools"])
            .iter()
            .any(|tool| tool == *name)
    });
    if kind == "work" {
        checks.check(
            "allowed_work_tools",
            allowed,
            "Requested Work tools belong to the supplied catalog",
        );
    } else {
        checks.check(
            "allowed_foreground_tools",
            allowed,
            "Foreground calls belong to the supplied current inventory",
        );
    }
    let Some(oracle) = expected.get("outcome_checks") else {
        return;
    };
    let required = array(&oracle["required_calls"]);
    let candidates: Vec<Vec<_>> = required
        .iter()
        .map(|req| {
            calls
                .iter()
                .zip(results)
                .enumerate()
                .filter_map(|(i, ((name, args), result))| {
                    matches_call(req, name, args, &result["result"]).then_some(i)
                })
                .collect()
        })
        .collect();
    let mut assigned = vec![None; calls.len()];
    let mut cursor = 0;
    for (index, req) in required.iter().enumerate() {
        let passed = if oracle["ordered_calls"] == false {
            assign(
                index,
                &candidates,
                &mut assigned,
                &mut vec![false; calls.len()],
            )
        } else if let Some(&pos) = candidates[index].iter().find(|&&pos| pos >= cursor) {
            cursor = pos + 1;
            true
        } else {
            false
        };
        let tool = req["tool"].as_str().unwrap_or_default();
        checks.check(
            &format!("outcome_call_{}", index + 1),
            passed,
            &format!("Required distinct effect: {tool}, with the case's target and arguments"),
        );
    }
    checks.check(
        "outcome_forbidden_tools",
        !calls
            .iter()
            .any(|(name, _)| array(&oracle["forbidden_tools"]).iter().any(|t| t == *name)),
        "No case-forbidden effect, redundant resource or unauthorized alternative",
    );
    if let Some(limit) = oracle["max_tool_calls"].as_u64() {
        checks.check(
            "outcome_call_budget",
            calls.len() as u64 <= limit,
            "Case-owned bound on unnecessary actions",
        );
    }
    for (name, limit) in oracle["tool_call_limits"].as_object().into_iter().flatten() {
        let count = calls
            .iter()
            .filter(|(tool, _)| *tool == name.as_str())
            .count();
        checks.check(
            &format!("outcome_limit_{name}"),
            limit.as_u64().is_some_and(|n| count as u64 <= n),
            "No duplicate effect beyond the case's allowed function count",
        );
    }
    let response = output["response"].as_str().unwrap_or_default();
    for (index, value) in array(&oracle["response_values"]).iter().enumerate() {
        checks.check(
            &format!("outcome_fact_{}", index + 1),
            value.as_str().is_some_and(|v| response.contains(v)),
            "Required exact factual value or canonical reference preserved",
        );
    }
}
