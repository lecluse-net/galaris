//! Detached Lab scores. Reference similarity is diagnostic only.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Value, json};

use crate::app::lab::datasets::case_edit::validate_output;

type Fields<'a> = HashMap<String, (usize, &'a Value)>;

fn flatten<'a>(value: &'a Value, path: String, fields: &mut Fields<'a>) {
    match value {
        Value::Object(object) if !object.is_empty() => {
            for (key, child) in object {
                flatten(child, format!("{path}.{key}"), fields);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (index, child) in items.iter().enumerate() {
                flatten(child, format!("{path}[{index}]"), fields);
            }
        }
        _ => {
            // Colliding paths retain their first position and their last value.
            let position = fields.len();
            fields.entry(path).or_insert((position, value)).1 = value;
        }
    }
}

fn normalized(text: &str) -> String {
    let words = text
        .split(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    caseless::default_case_fold_str(&words.join(" "))
}

// Python compares booleans as integers. Avoid converting large integer IDs to lossy floats.
fn numeric_key(value: &Value) -> Option<String> {
    match value {
        Value::Bool(flag) => Some(u8::from(*flag).to_string()),
        Value::Number(number) if number.as_str().contains(['.', 'e', 'E']) => {
            let float = number.as_f64()?;
            Some(if float == 0.0 {
                "0".into()
            } else if float.fract() == 0.0 {
                format!("{float:.0}")
            } else {
                float.to_string()
            })
        }
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn equivalent(expected: &Value, actual: &Value) -> bool {
    if expected == actual {
        return true;
    }
    match (expected, actual) {
        (Value::String(a), Value::String(b)) => normalized(a) == normalized(b),
        _ => numeric_key(expected).is_some_and(|key| numeric_key(actual).as_ref() == Some(&key)),
    }
}

pub(super) fn structured_score(expected: &Value, actual: &Value) -> (f64, Value) {
    let mut reference = Fields::new();
    let mut candidate = Fields::new();
    flatten(expected, "$".into(), &mut reference);
    flatten(actual, "$".into(), &mut candidate);
    let total = reference.len();
    let mut mismatches = Vec::new();
    for (path, (position, value)) in reference {
        let other = candidate.get(&path).map_or(&Value::Null, |(_, leaf)| *leaf);
        if !equivalent(value, other) {
            mismatches.push((position, path));
        }
    }
    let matched = total - mismatches.len();
    mismatches.sort_unstable_by_key(|(position, _)| *position);
    let paths = mismatches
        .into_iter()
        .take(100)
        .map(|(_, path)| path)
        .collect::<Vec<_>>();
    (
        matched as f64 / total as f64 * 100.0,
        json!({
            "expected_fields":total,"matched_fields":matched,"missing_or_different_fields":paths
        }),
    )
}

pub(super) fn semantic_score(rubric: &Value, judged: &Value) -> Option<f64> {
    let mut scores = HashMap::new();
    for item in judged["dimensions"].as_array()? {
        let code = item["code"].as_str()?;
        let score = item["score_percent"].as_f64()?;
        if !(0.0..=100.0).contains(&score) || scores.insert(code, score).is_some() {
            return None;
        }
    }
    let mut total_weight = 0i64;
    let mut sum = 0.0_f64;
    let mut correction = 0.0;
    for item in rubric["dimensions"].as_array()? {
        let score = scores.remove(item["code"].as_str()?)?;
        let weight = item["weight_percent"].as_i64()?;
        total_weight = total_weight.checked_add(weight)?;
        // Compensated summation follows Python's sum of floating-point scores.
        let term = score * weight as f64 / 100.0;
        let next = sum + term;
        correction += if sum.abs() >= term.abs() {
            (sum - next) + term
        } else {
            (term - next) + sum
        };
        sum = next;
    }
    if total_weight != 100 || !scores.is_empty() {
        return None;
    }
    let cap = rubric["critical_failure_cap_percent"].as_f64()?;
    let weighted = sum + correction;
    match judged.get("critical_failures") {
        Some(failures) if !failures.as_array()?.is_empty() => Some(weighted.min(cap)),
        _ => Some(weighted),
    }
}

#[derive(Default)]
struct Actions<'a> {
    counts: BTreeMap<&'a str, usize>,
    links: BTreeSet<&'a str>,
}

impl<'a> Actions<'a> {
    fn read(output: &'a Value) -> Option<Self> {
        let mut actions = Self::default();
        for operation in output["operations"].as_array()? {
            let action = operation["action"].as_str()?;
            *actions.counts.entry(action).or_default() += 1;
            if action == "LINK" {
                actions
                    .links
                    .insert(operation["target_memory_id"].as_str()?);
            }
        }
        Some(actions)
    }

    fn decision(&self) -> String {
        if self.counts.is_empty() {
            return "IGNORE".into();
        }
        self.counts.keys().copied().collect::<Vec<_>>().join("+")
    }

    fn count(&self, action: &str) -> usize {
        self.counts.get(action).copied().unwrap_or_default()
    }
}

fn ratio(hits: usize, total: usize) -> f64 {
    (hits as f64 / total as f64 * 1_000_000.0).round_ties_even() / 1_000_000.0
}

pub(super) fn memory_extraction_metrics(expected: &Value, actual: &Value) -> Option<Value> {
    let reference = validate_output("memory_extraction", expected.clone()).ok()?;
    let candidate = validate_output("memory_extraction", actual.clone()).ok()?;
    let expected_actions = Actions::read(&reference)?;
    let actions = Actions::read(&candidate)?;
    let false_links = actions
        .links
        .difference(&expected_actions.links)
        .copied()
        .collect::<Vec<_>>();
    let relevant = reference["relevant_memory_ids"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<BTreeSet<_>>>()?;
    let ranked = candidate["ranked_memory_ids"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    let (recall, mrr) = if relevant.is_empty() {
        (1.0, 1.0)
    } else {
        let top = ranked.iter().take(5).copied().collect::<BTreeSet<_>>();
        let first = ranked.iter().position(|id| relevant.contains(id));
        (
            ratio(relevant.intersection(&top).count(), relevant.len()),
            first.map_or(0.0, |i| ratio(1, i + 1)),
        )
    };
    Some(json!({
        "decision": actions.decision(),
        "expected_decision": expected_actions.decision(),
        "create_count": actions.count("CREATE"),
        "link_count": actions.count("LINK"),
        "enrich_count": actions.count("ENRICH"),
        "contradict_count": actions.count("CONTRADICT"),
        "ignore": actions.counts.is_empty(),
        "false_link_count": false_links.len(),
        "false_link_ids": false_links,
        "retrieval_recall_at_5": recall,
        "retrieval_mrr": mrr,
        "relevant_memory_count": relevant.len()
    }))
}

#[cfg(test)]
#[path = "../tests/worker/scoring/mod.rs"]
mod tests;
