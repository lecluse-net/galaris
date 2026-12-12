use super::Item;
use crate::app::lab::statistics::{Cases, Estimate};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn compute(items: &[Item]) -> Value {
    let mut reviewed = 0;
    let mut paired = 0;
    let mut failures = 0;
    let mut false_passes = 0;
    let mut false_failures = 0;
    let mut disagreements = 0;
    let keys = items
        .iter()
        .map(|item| serde_json::to_string(&(&item.input, &item.reference)).expect("JSON case"))
        .collect::<Vec<_>>();
    let mut bias = Cases::new();
    let mut absolute = Cases::new();
    let mut rates = Cases::new();
    let mut dimensions: BTreeMap<&str, Cases<'_>> = BTreeMap::new();
    for (item, key) in items.iter().zip(&keys) {
        let Some(assessment) = &item.assessment else {
            continue;
        };
        reviewed += 1;
        let (Some(judge), Some(human)) = (&item.judge, item.human_score) else {
            continue;
        };
        let Some(score) = judge["score_percent"].as_f64() else {
            continue;
        };
        let Some(verdict @ ("pass" | "fail")) = judge["verdict"].as_str() else {
            continue;
        };
        if judge["status"] != "completed" || judge["error"].as_str().is_some_and(|s| !s.is_empty())
        {
            continue;
        }
        paired += 1;
        bias.entry(key).or_default().push(score - human);
        absolute.entry(key).or_default().push((score - human).abs());
        if item.human_verdict.as_deref() != Some(verdict) {
            disagreements += 1;
        }
        if item.human_verdict.as_deref() == Some("fail") {
            failures += 1;
            if verdict == "pass" {
                false_passes += 1;
            }
            rates
                .entry(key)
                .or_default()
                .push(if verdict == "pass" { 100. } else { 0. });
        } else if verdict == "fail" {
            false_failures += 1;
        }
        if let (Some(expected), Some(actual)) = (
            assessment["dimensions"].as_array(),
            judge["output"]["dimensions"].as_array(),
        ) {
            for dim in actual {
                let Some(code) = dim["code"].as_str() else {
                    continue;
                };
                let Some(reference) = expected
                    .iter()
                    .find(|d| d["code"] == code)
                    .and_then(|d| d["score_percent"].as_f64())
                else {
                    continue;
                };
                if let Some(value) = dim["score_percent"].as_f64() {
                    dimensions
                        .entry(code)
                        .or_default()
                        .entry(key)
                        .or_default()
                        .push(value - reference);
                }
            }
        }
    }
    let dimension_bias = dimensions
        .into_iter()
        .map(|(key, values)| (key, Estimate::bootstrap(values)))
        .collect::<BTreeMap<_, _>>();
    json!({
        "eligible":items.len(),"reviewed":reviewed,"paired":paired,"missing_judgments":reviewed-paired,
        "human_failures":failures,"false_passes":false_passes,"false_failures":false_failures,
        "disagreements":disagreements,"bias":Estimate::bootstrap(bias),"absolute_error":Estimate::bootstrap(absolute),
        "false_pass_rate":Estimate::bounded(rates),"dimension_bias":dimension_bias,"judge_repeatability":"not_measured"
    })
}
