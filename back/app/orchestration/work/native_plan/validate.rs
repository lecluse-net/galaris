use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::dispatch::plan::{
    Plan, PlanLimits, PlanResultRequirements, PlanScope, PlanStep,
};

use super::{PlanPublishError, PreparedPlan};
use crate::app::orchestration::work::{native_create::generated_objective, native_text::plain_objective};

const PLAN_FIELDS: &[&str] = &[
    "brief",
    "clarification_questions",
    "steps",
    "tool_catalog_version",
];
const LEAF_FIELDS: &[&str] = &[
    "artifact_policy",
    "collection",
    "delivery_policy",
    "effort",
    "item_count",
    "item_work",
    "label",
    "objective",
    "organization",
    "requirement_ids",
    "run_after_failure",
    "steps",
    "target_refs",
    "tools",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RootScope {
    schema_version: String,
    revision: u32,
    source_work_id: Uuid,
    delivery_owner_work_id: Uuid,
    requirements: Vec<Requirement>,
    #[serde(rename = "grants")]
    _grants: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Requirement {
    key: String,
    instruction: String,
    source_reference: String,
}

#[cfg(test)]
fn prepare_plan(
    output: Value,
    root_id: Uuid,
    scope: &Value,
    limits: PlanLimits,
) -> Result<PreparedPlan, PlanPublishError> {
    prepare_with_catalogue(output, root_id, scope, limits, &BTreeSet::new())
}

pub(super) fn prepare_with_catalogue(
    output: Value,
    root_id: Uuid,
    scope: &Value,
    limits: PlanLimits,
    tools: &BTreeSet<String>,
) -> Result<PreparedPlan, PlanPublishError> {
    let known_requirements = validate_scope(root_id, scope)?;
    let output_fields = output.as_object().ok_or(PlanPublishError::Unsupported)?;
    if output_fields
        .keys()
        .any(|key| !PLAN_FIELDS.contains(&key.as_str()))
    {
        return Err(PlanPublishError::Unsupported);
    }
    let raw_steps = output["steps"]
        .as_array()
        .ok_or(PlanPublishError::Unsupported)?;
    if raw_steps.is_empty() {
        return Err(PlanPublishError::Unsupported);
    }
    let mut pending = raw_steps.iter().collect::<Vec<_>>();
    while let Some(step) = pending.pop() {
        if step.as_object().is_none_or(|fields| {
            fields
                .keys()
                .any(|key| !LEAF_FIELDS.contains(&key.as_str()))
        }) {
            return Err(PlanPublishError::Unsupported);
        }
        if let Some(children) = step["steps"].as_array() {
            pending.extend(children);
        }
    }

    // A provider's catalogue version is descriptive. Only the server snapshot
    // and the live account binding authorize a tool.
    let granted_targets = scope["grants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|grant| grant["target"].as_str().map(str::to_owned))
        .collect();
    let Plan {
        mut steps,
        brief,
        clarification_questions,
        ..
    } = Plan::from_output(output, limits, tools, "", PlanResultRequirements::default())
        .map_err(|_| PlanPublishError::Unsupported)?;
    if !clarification_questions.is_empty() {
        return Err(PlanPublishError::Unsupported);
    }
    // Restrict each group to its own requirements before ordering the leaves.
    PlanScope {
        known_requirements: &known_requirements,
        granted_targets: &granted_targets,
    }
    .validate(&steps, None)
    .map_err(|_| PlanPublishError::Unsupported)?;

    // Preserve the published format for a single leading collection.
    // Other positions and nested collections keep their order via the series cursor.
    let leading = steps.first().is_some_and(|s| s.collection.is_some())
        && steps
            .iter()
            .skip(1)
            .all(|s| s.steps.is_empty() && s.collection.is_none());
    let collection = if leading {
        super::collection::prepare(&mut steps)?
    } else {
        None
    };
    let mut paths = Vec::new();
    let mut ordered = Vec::new();
    order_text_steps(&mut steps, &mut Vec::new(), &mut paths, &mut ordered)?;
    let mut plan = json!({"cursor":0});
    if let Some(item) = collection {
        plan["collection"] = json!(item);
        if ordered.len() > 1 {
            plan["collection_followups"] = json!(ordered.split_off(1));
        }
    }
    plan["steps"] = json!(ordered);
    if paths.iter().any(|path| path.len() > 1) {
        plan["step_tree"] = json!(steps);
        plan["leaf_paths"] = json!(paths);
    }
    let series = ordered.iter().any(|step| step.collection.is_some());
    let mut leaves = ordered;
    for leaf in &mut leaves {
        leaf.objective = canonical_objective(&leaf.objective)?;
        // Keep the full label in the plan. Only work.label is varchar(400).
        leaf.label = leaf.label.chars().take(400).collect();
    }
    if let Some(brief) = brief {
        if !brief.objective.trim().is_empty() {
            canonical_objective(&brief.objective)?;
        }
        if [&brief.context, &brief.strategy, &brief.rationale]
            .into_iter()
            .chain(&brief.constraints)
            .chain(&brief.success_criteria)
            .chain(&brief.deliverables)
            .any(|text| text.contains('\0'))
        {
            return Err(PlanPublishError::Unsupported);
        }
        plan["brief"] = json!(brief);
    }
    let mut prepared = PreparedPlan { plan, leaves };
    if series {
        super::collection::series::initialize(&mut prepared, root_id)?;
    }
    Ok(prepared)
}

/// Group nodes carry context, not an extra Work or inference. The cursor and
/// receipt ordinal remain indexes into the same depth-first sequence.
fn order_text_steps(
    steps: &mut [PlanStep],
    path: &mut Vec<usize>,
    paths: &mut Vec<Vec<usize>>,
    ordered: &mut Vec<PlanStep>,
) -> Result<(), PlanPublishError> {
    for (index, step) in steps.iter_mut().enumerate() {
        if step.label.contains('\0') {
            return Err(PlanPublishError::Unsupported);
        }
        let label = step.label.trim();
        step.label = if label.is_empty() {
            let html = canonical_objective(&step.objective)?;
            plain_objective(&html, "text/html").ok_or(PlanPublishError::Unsupported)?
        } else {
            label.to_owned()
        };
        path.push(index);
        if step.steps.is_empty() {
            ordered.push(step.clone());
            paths.push(path.clone());
        } else {
            canonical_objective(&step.objective)?;
            order_text_steps(&mut step.steps, path, paths, ordered)?;
        }
        path.pop();
    }
    Ok(())
}

pub(super) fn validate_scope(
    root_id: Uuid,
    scope: &Value,
) -> Result<BTreeSet<String>, PlanPublishError> {
    if scope
        .get("grants")
        .is_some_and(|grants| grants != &json!([]))
    {
        super::super::native_create::inherited(scope).map_err(|_| PlanPublishError::Unsupported)?;
    }
    let scope = RootScope::deserialize(scope).map_err(|_| PlanPublishError::Unsupported)?;
    if scope.schema_version != "galaris.execution-scope/v1"
        || scope.revision == 0
        || root_id.is_nil()
        || scope.source_work_id != root_id
        || scope.delivery_owner_work_id != root_id
        || scope.requirements.is_empty()
    {
        return Err(PlanPublishError::Unsupported);
    }
    let mut keys = BTreeSet::new();
    for requirement in scope.requirements {
        if requirement.key.trim().is_empty()
            || requirement.instruction.trim().is_empty()
            || requirement.source_reference.trim().is_empty()
            || !keys.insert(requirement.key)
        {
            return Err(PlanPublishError::Unsupported);
        }
    }
    Ok(keys)
}

pub(super) fn canonical_objective(value: &str) -> Result<String, PlanPublishError> {
    generated_objective(value)
        .filter(|html| {
            plain_objective(html, "text/html").is_some()
        })
        .ok_or(PlanPublishError::Unsupported)
}

pub(super) fn policy_matches(data: &Value, expected: &PlanStep) -> bool {
    data["artifact_policy"] == json!(expected.artifact_policy)
        && data["delivery_policy"] == json!(expected.delivery_policy)
        && data
            .get("target_refs")
            .cloned()
            .unwrap_or_else(|| json!([]))
            == json!(expected.target_refs)
}

#[cfg(test)]
#[path = "../../tests/work/native_plan/validate/mod.rs"]
mod tests;
