use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::dispatch::plan::{
    Plan, PlanLimits, PlanResultRequirements, PlanScope, PlanStep,
};

use super::{PlanPublishError, PreparedPlan};
use crate::app::work::{native_create::generated_objective, native_text::plain_objective};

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
mod tests {
    use super::*;

    const LIMITS: PlanLimits = PlanLimits {
        max_depth: 2,
        max_leaves: 3,
        parent_depth: 0,
    };

    fn scope(root: Uuid) -> Value {
        json!({
            "schema_version": "galaris.execution-scope/v1",
            "revision": 1,
            "source_work_id": root,
            "delivery_owner_work_id": root,
            "requirements":[
                {"key":"answer","instruction":"Answer the synthetic question.", "source_reference":format!("galaris://work/{root}")},
                {"key":"review","instruction":"Review the synthetic answer.", "source_reference":format!("galaris://work/{root}")},
            ],
            "grants":[],
        })
    }

    fn output() -> Value {
        json!({
            "brief":{"objective":"Answer and review.", "context":"Synthetic fixture."},
            "tool_catalog_version":"",
            "steps":[
                {"label":"  Answer  ","objective":"o1","requirement_ids":["answer"]},
                {"label":"Review","objective":"<P>R&amp;D<br />Suite</P>","requirement_ids":["review"]},
            ]
        })
    }

    #[test]
    fn inventory_and_item_tools_are_bound_separately_to_live_accounts() {
        let root = Uuid::new_v4();
        let mut plan = json!({"steps":[{"requirement_ids":["answer","review"],"label":"Inventory","objective":"<p>Review items.</p>",
                "tools":[],"steps":[],"effort":"standard","item_count":null,"item_work":"substantial",
                "collection":{"inventory_objective":"<p>Enumerate the two synthetic items.</p>",
                    "inventory_tools":["file_read","file_create"],"item_objective":"<p>Summarize this item.</p>"}}]});
        let mut catalogue: BTreeSet<String> = ["file_read".into()].into();
        assert!(
            prepare_with_catalogue(plan.clone(), root, &scope(root), LIMITS, &catalogue).is_err()
        );
        catalogue.insert("file_create".into());
        let prepared =
            prepare_with_catalogue(plan.clone(), root, &scope(root), LIMITS, &catalogue).unwrap();
        assert_eq!(prepared.leaves[0].tools, ["file_read", "file_create"]);
        assert_eq!(prepared.plan["collection"]["tools"], json!([]));
        plan["steps"][0]["tools"] = json!(["file_create"]);
        let prepared =
            prepare_with_catalogue(plan, root, &scope(root), LIMITS, &catalogue).unwrap();
        assert_eq!(prepared.plan["collection"]["tools"], json!(["file_create"]));
        assert_eq!(
            prepared.plan["collection"]["artifact_policy"],
            "intermediate"
        );
    }

    #[test]
    fn native_plan_preserves_the_plan_snapshot_and_normalizes_child_objectives() {
        let root = Uuid::new_v4();
        let mut mixed = output();
        mixed["steps"][0]["item_count"] = json!(5);
        mixed["steps"][0]["item_work"] = json!("mechanical");
        mixed["steps"][1]["organization"] = json!("tracked");
        mixed["steps"][1]["effort"] = json!("high");
        let prepared = prepare_plan(mixed, root, &scope(root), LIMITS)
            .ok()
            .expect("valid text plan");
        assert_eq!(prepared.plan["cursor"], 0);
        assert_eq!(prepared.plan["steps"][0]["objective"], "o1");
        assert_eq!(
            prepared.plan["steps"][1]["objective"],
            "<P>R&amp;D<br />Suite</P>"
        );
        assert_eq!(prepared.leaves[0].label, "Answer");
        assert_eq!(prepared.leaves.len(), 2);
        assert_eq!(prepared.leaves[0].item_count, Some(5));
        assert_eq!(json!(prepared.leaves[0].effort), "standard");
        assert_eq!(json!(prepared.leaves[1].effort), "high");
        assert_eq!(json!(prepared.leaves[1].organization), "tracked");
        assert_eq!(prepared.leaves[0].objective, "<p>o1</p>");
        assert_eq!(prepared.leaves[1].objective, "<p>R&amp;D<br>Suite</p>");
        assert_eq!(prepared.plan["brief"]["objective"], "Answer and review.");
        assert_eq!(prepared.plan["brief"]["context"], "Synthetic fixture.");
        assert!(prepared.plan.get("tool_catalog_version").is_none());
    }

    #[test]
    fn nested_closing_and_artifact_targets_keep_their_grants_and_full_titles() {
        let root = Uuid::new_v4();
        let mut granted = scope(root);
        granted["grants"] = json!([{"target":"document://synthetic","capability":"*",
            "requirement_key":"answer","source_reference":format!("galaris://work/{root}")}]);
        let tools = BTreeSet::from(["file_create".to_owned()]);
        let label = "é".repeat(405);
        let mut nested = output();
        nested["steps"][0]["label"] = json!(label);
        nested["steps"][0]["tools"] = json!(["file_create", "file_create"]);
        nested["steps"][0]["target_refs"] = json!(["document://synthetic"]);
        nested["steps"][1]["run_after_failure"] = json!(true);
        let plan = json!({"steps":[{"label":label,"tools":["file_create"],
            "objective":"Review items","steps":nested["steps"]}]});
        let prepared = prepare_with_catalogue(plan, root, &granted, LIMITS, &tools).unwrap();
        assert_eq!(prepared.plan["step_tree"][0]["label"], label);
        assert_eq!(prepared.plan["steps"][0]["label"], label);
        assert_eq!(prepared.leaves[0].label.chars().count(), 400);
        assert_eq!(prepared.leaves[0].tools, ["file_create"]);
        assert!(prepared.leaves[1].run_after_failure);
        assert_eq!(prepared.leaves[0].target_refs, ["document://synthetic"]);
    }

    #[test]
    fn native_plan_rejects_work_outside_its_closed_text_scope() {
        let root = Uuid::new_v4();
        for (field, value) in [
            (
                "steps",
                json!([{"label":"Nested","objective":"o3","requirement_ids":["review"]}]),
            ),
            (
                "collection",
                json!({"inventory_objective":"A","item_objective":"B","inventory_tools":["file_read","file_create"]}),
            ),
            ("tools", json!(["file_create"])),
            ("target_refs", json!(["document://synthetic"])),
            ("artifact_policy", json!("final")),
            ("delivery_policy", json!("required")),
            ("run_after_failure", json!(true)),
            ("requirement_ids", json!(["review"])),
            ("external_workflow", json!("synthetic")),
        ] {
            let mut input = output();
            input["steps"][0][field] = value;
            assert!(
                matches!(
                    prepare_plan(input, root, &scope(root), LIMITS),
                    Err(PlanPublishError::Unsupported)
                ),
                "{field}"
            );
        }
        for (field, value) in [
            ("steps", json!([])),
            ("clarification_questions", json!(["What scope?"])),
        ] {
            let mut input = output();
            input[field] = value;
            assert!(
                matches!(
                    prepare_plan(input, root, &scope(root), LIMITS),
                    Err(PlanPublishError::Unsupported)
                ),
                "{field}"
            );
        }
        let mut malformed = output();
        malformed["steps"][0]["item_count"] = json!(-1);
        assert!(prepare_plan(malformed, root, &scope(root), LIMITS).is_err());
        let count_schema = |schema: &Value| {
            schema["$defs"]["PlanStep"]["properties"]["item_count"]["anyOf"][0]["minimum"].as_u64()
        };
        assert_eq!(count_schema(super::super::plan_schema()), Some(0));
        assert_eq!(count_schema(super::super::legacy_plan_schema()), Some(1));
        for count in [
            json!(0),
            json!(2),
            json!(6),
            json!(1001),
            json!(u64::from(u32::MAX) + 1),
            Value::Null,
        ] {
            let mut batch = output();
            batch["steps"][0]["item_work"] = json!("mechanical");
            batch["steps"][0]["item_count"] = count.clone();
            batch["steps"][0]["label"] = json!("  ");
            batch["steps"][0]["objective"] =
                json!("<p><a href='https://example.invalid'>link</a></p>");
            batch["tool_catalog_version"] = json!("supplied");
            let plan = prepare_plan(batch, root, &scope(root), LIMITS).unwrap();
            assert_eq!(json!(plan.leaves[0].item_count), count);
            assert!(plan.plan.get("tool_catalog_version").is_none());
            assert!(plan.leaves[0].label.contains("https://example.invalid"));
        }
        for (field, value) in [
            ("schema_version", json!("galaris.execution-scope/v2")),
            ("source_work_id", json!(Uuid::new_v4())),
            ("delivery_owner_work_id", json!(Uuid::new_v4())),
            ("grants", json!([{"target":"document://synthetic"}])),
            ("requirements", json!([])),
        ] {
            let mut admission = scope(root);
            admission[field] = value;
            assert!(
                matches!(
                    prepare_plan(output(), root, &admission, LIMITS),
                    Err(PlanPublishError::Unsupported)
                ),
                "{field}"
            );
        }
    }
}
