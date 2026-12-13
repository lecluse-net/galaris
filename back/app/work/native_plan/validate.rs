use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::dispatch::plan::{
    ArtifactPolicy, DeliveryPolicy, Plan, PlanLimits, PlanResultRequirements, PlanScope, PlanStep,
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
    grants: Vec<Value>,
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
        || output_fields
            .get("tool_catalog_version")
            .is_some_and(|version| version.as_str() != Some(""))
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

    let empty = BTreeSet::new();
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
        granted_targets: &empty,
    }
    .validate(&steps, None)
    .map_err(|_| PlanPublishError::Unsupported)?;

    let collection = super::collection::prepare(&mut steps)?;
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
    let mut leaves = ordered;
    for leaf in &mut leaves {
        leaf.objective = canonical_objective(&leaf.objective)?;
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
    Ok(PreparedPlan { plan, leaves })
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
        if step.collection.is_some()
            || (!step.steps.is_empty() && !step.tools.is_empty())
            || step.tools.iter().collect::<BTreeSet<_>>().len() != step.tools.len()
            || !step.target_refs.is_empty()
            || (step.run_after_failure && !path.is_empty())
            || step.artifact_policy != ArtifactPolicy::None
            || step.delivery_policy != DeliveryPolicy::Forbidden
            || !bounded(step.label.trim(), 400)
        {
            return Err(PlanPublishError::Unsupported);
        }
        step.label = step.label.trim().to_owned();
        path.push(index);
        if step.steps.is_empty() {
            // Plan::from_output already bounded known mechanical batches and
            // rejected repeated substantial work without an explicit tree.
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
    let scope = RootScope::deserialize(scope).map_err(|_| PlanPublishError::Unsupported)?;
    if scope.schema_version != "galaris.execution-scope/v1"
        || scope.revision == 0
        || root_id.is_nil()
        || scope.source_work_id != root_id
        || scope.delivery_owner_work_id != root_id
        || !scope.grants.is_empty()
        || !(1..=100).contains(&scope.requirements.len())
    {
        return Err(PlanPublishError::Unsupported);
    }
    let mut keys = BTreeSet::new();
    for requirement in scope.requirements {
        if !bounded(&requirement.key, 100)
            || !bounded(&requirement.instruction, 100_000)
            || !bounded(&requirement.source_reference, 2_000)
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
            html.chars().count() <= 100_000 && plain_objective(html, "text/html").is_some()
        })
        .ok_or(PlanPublishError::Unsupported)
}

fn bounded(text: &str, max_chars: usize) -> bool {
    !text.trim().is_empty() && !text.contains('\0') && text.chars().count() <= max_chars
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
    fn inventory_admission_requires_both_accounts_without_granting_creation_to_items() {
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
        assert!(prepare_with_catalogue(plan, root, &scope(root), LIMITS, &catalogue).is_err());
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
            ("item_count", json!(2)),
            (
                "objective",
                json!("<p><a href='https://example.invalid'>link</a></p>"),
            ),
            ("label", json!("  ")),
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
            ("tool_catalog_version", json!("supplied")),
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
        for count in [json!(0), json!(6), Value::Null] {
            let mut batch = output();
            batch["steps"][0]["item_work"] = json!("mechanical");
            batch["steps"][0]["item_count"] = count;
            assert!(matches!(
                prepare_plan(batch, root, &scope(root), LIMITS),
                Err(PlanPublishError::Unsupported)
            ));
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
