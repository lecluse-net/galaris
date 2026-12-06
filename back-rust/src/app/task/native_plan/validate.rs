use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::agent::policy::{
    Effort,
    plan::{
        ArtifactPolicy, DeliveryPolicy, Plan, PlanLimits, PlanResultRequirements, PlanScope,
        StepOrganization,
    },
};

use super::{PlanPublishError, PreparedPlan};
use crate::app::task::{native_create::editorial_html, native_text::plain_objective};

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
    source_task_id: Uuid,
    delivery_owner_task_id: Uuid,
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

pub(super) fn prepare_plan(
    output: Value,
    root_id: Uuid,
    scope: &Value,
    limits: PlanLimits,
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
    if raw_steps.is_empty()
        || raw_steps.iter().any(|step| {
            step.as_object().is_none_or(|fields| {
                fields
                    .keys()
                    .any(|key| !LEAF_FIELDS.contains(&key.as_str()))
            })
        })
    {
        return Err(PlanPublishError::Unsupported);
    }

    let empty = BTreeSet::new();
    let Plan {
        mut steps,
        brief,
        clarification_questions,
        ..
    } = Plan::from_output(
        output,
        limits,
        &empty,
        "",
        PlanResultRequirements::default(),
    )
    .map_err(|_| PlanPublishError::Unsupported)?;
    if !clarification_questions.is_empty() {
        return Err(PlanPublishError::Unsupported);
    }
    let mut leaves = Vec::with_capacity(steps.len());
    for step in &mut steps {
        if !step.steps.is_empty()
            || step.collection.is_some()
            || !step.tools.is_empty()
            || !step.target_refs.is_empty()
            || step.run_after_failure
            || step.organization != StepOrganization::Direct
            || step.effort != Effort::Standard
            || step.artifact_policy != ArtifactPolicy::None
            || step.delivery_policy != DeliveryPolicy::Forbidden
            || step.item_count != Some(1)
        {
            return Err(PlanPublishError::Unsupported);
        }
        let label = step.label.trim();
        if !bounded(label, 400) {
            return Err(PlanPublishError::Unsupported);
        }
        step.label = label.to_owned();
        let mut leaf = step.clone();
        leaf.objective = canonical_objective(&step.objective)?;
        leaves.push(leaf);
    }
    PlanScope {
        known_requirements: &known_requirements,
        granted_targets: &empty,
    }
    .validate(&leaves, None)
    .map_err(|_| PlanPublishError::Unsupported)?;

    let mut plan = json!({"steps":steps,"cursor":0});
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

pub(super) fn validate_scope(
    root_id: Uuid,
    scope: &Value,
) -> Result<BTreeSet<String>, PlanPublishError> {
    let scope = RootScope::deserialize(scope).map_err(|_| PlanPublishError::Unsupported)?;
    if scope.schema_version != "galaris.execution-scope/v1"
        || scope.revision == 0
        || root_id.is_nil()
        || scope.source_task_id != root_id
        || scope.delivery_owner_task_id != root_id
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

fn canonical_objective(value: &str) -> Result<String, PlanPublishError> {
    editorial_html(value.trim())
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
            "source_task_id": root,
            "delivery_owner_task_id": root,
            "requirements":[
                {"key":"answer","instruction":"Answer the synthetic question.", "source_reference":format!("galaris://task/{root}")},
                {"key":"review","instruction":"Review the synthetic answer.", "source_reference":format!("galaris://task/{root}")},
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
    fn native_plan_preserves_the_plan_snapshot_and_normalizes_child_objectives() {
        let root = Uuid::new_v4();
        let prepared = prepare_plan(output(), root, &scope(root), LIMITS)
            .ok()
            .expect("valid text plan");
        assert_eq!(prepared.plan["cursor"], 0);
        assert_eq!(prepared.plan["steps"][0]["objective"], "o1");
        assert_eq!(
            prepared.plan["steps"][1]["objective"],
            "<P>R&amp;D<br />Suite</P>"
        );
        assert_eq!(prepared.leaves[0].label, "Answer");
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
                json!([{"label":"Nested","objective":"o3","requirement_ids":["answer"]}]),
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
            ("organization", json!("tracked")),
            ("effort", json!("high")),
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
        let mut batch = output();
        batch["steps"][0]["item_work"] = json!("mechanical");
        batch["steps"][0]["item_count"] = json!(2);
        assert!(matches!(
            prepare_plan(batch, root, &scope(root), LIMITS),
            Err(PlanPublishError::Unsupported)
        ));
        for (field, value) in [
            ("schema_version", json!("galaris.execution-scope/v2")),
            ("source_task_id", json!(Uuid::new_v4())),
            ("delivery_owner_task_id", json!(Uuid::new_v4())),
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
