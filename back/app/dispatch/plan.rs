pub(crate) mod collection;
use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::Effort;

const MAX_MECHANICAL_BATCH_ITEMS: u32 = 5;
const FILE_PRODUCTION: &[&str] = &[
    "file_create",
    "file_write",
    "file_append",
    "file_edit",
    "file_copy",
    "file_move",
];
const FILE_DELIVERY: &[&str] = &[
    "file_copy",
    "messenger_room_send_file",
    "messenger_send_file_to_user",
];
const MESSAGE_DELIVERY: &[&str] = &[
    "messenger_room_send_message",
    "messenger_send_message_to_user",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PlanBrief {
    pub objective: String,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub strategy: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub success_criteria: Vec<String>,
    #[serde(default)]
    pub deliverables: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PlanCollection {
    pub inventory_objective: String,
    pub inventory_tools: Vec<String>,
    pub item_objective: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StepOrganization {
    #[default]
    Direct,
    Tracked,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ArtifactPolicy {
    #[default]
    None,
    Intermediate,
    Final,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DeliveryPolicy {
    #[default]
    Forbidden,
    Required,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ItemWork {
    #[default]
    Substantial,
    Mechanical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PlanStep {
    #[serde(default)]
    pub requirement_ids: Vec<String>,
    #[serde(default)]
    pub target_refs: Vec<String>,
    pub objective: String,
    pub label: String,
    #[serde(default)]
    pub run_after_failure: bool,
    #[serde(default)]
    pub organization: StepOrganization,
    #[serde(default)]
    pub effort: Effort,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub artifact_policy: ArtifactPolicy,
    #[serde(default)]
    pub delivery_policy: DeliveryPolicy,
    #[serde(default)]
    pub steps: Vec<PlanStep>,
    #[serde(default = "one_item")]
    pub item_count: Option<u32>,
    #[serde(default)]
    pub item_work: ItemWork,
    pub collection: Option<PlanCollection>,
}

fn one_item() -> Option<u32> {
    Some(1)
}

pub(crate) fn repeated_work_requires_structure(
    has_structure: bool,
    item_count: Option<u64>,
    mechanical: bool,
) -> bool {
    let small_mechanical_batch = mechanical
        && item_count.is_some_and(|count| count <= u64::from(MAX_MECHANICAL_BATCH_ITEMS));
    !has_structure && item_count != Some(1) && !small_mechanical_batch
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Plan {
    #[serde(default)]
    pub clarification_questions: Vec<String>,
    #[serde(default, deserialize_with = "decode_brief")]
    pub brief: Option<PlanBrief>,
    #[serde(default)]
    pub steps: Vec<PlanStep>,
    #[serde(default)]
    pub tool_catalog_version: String,
}

fn decode_brief<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<PlanBrief>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let value = match value {
        Value::String(value) => serde_json::from_str(&value).map_err(serde::de::Error::custom)?,
        value => value,
    };
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub(crate) enum RecoveryOutcome {
    Replan,
    Fail,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Recovery {
    pub outcome: RecoveryOutcome,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub steps: Vec<PlanStep>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PlanLimits {
    pub max_depth: usize,
    pub max_leaves: usize,
    /// Distance from a planned root when planning under an existing plan.
    pub parent_depth: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PlanResultRequirements {
    pub requires_file: bool,
    pub requires_delivery: bool,
    pub conversation_owns_delivery: bool,
}

/// Requirements and canonical targets come from the caller's frozen Work scope.
/// A checked plan does not grant tool effects. Every effect still requires the
/// live domain authorization for its arguments.
pub(crate) struct PlanScope<'a> {
    pub known_requirements: &'a BTreeSet<String>,
    pub granted_targets: &'a BTreeSet<String>,
}

impl PlanScope<'_> {
    pub fn validate(
        &self,
        steps: &[PlanStep],
        required: Option<&BTreeSet<String>>,
    ) -> Result<(), PlanError> {
        let allowed = self.known_requirements.iter().map(String::as_str).collect();
        let covered = self.covered(steps, &allowed)?;
        if required
            .unwrap_or(self.known_requirements)
            .iter()
            .any(|key| !covered.contains(key.as_str()))
        {
            return Err(PlanError::OmittedRequirement);
        }
        Ok(())
    }

    fn covered<'plan>(
        &self,
        steps: &'plan [PlanStep],
        allowed: &BTreeSet<&str>,
    ) -> Result<BTreeSet<&'plan str>, PlanError> {
        let mut covered = BTreeSet::new();
        for step in steps {
            let references = step
                .requirement_ids
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>();
            if !references.is_subset(allowed) {
                return Err(PlanError::UnknownRequirement);
            }
            if step
                .target_refs
                .iter()
                .any(|target| !self.granted_targets.contains(target))
            {
                return Err(PlanError::UnadmittedTarget);
            }
            if step.steps.is_empty() {
                if references.is_empty() {
                    return Err(PlanError::LeafWithoutRequirement);
                }
                covered.extend(references);
            } else {
                let descendants = self.covered(
                    &step.steps,
                    if references.is_empty() {
                        allowed
                    } else {
                        &references
                    },
                )?;
                if !references.is_subset(&descendants) {
                    return Err(PlanError::UncoveredGroupRequirement);
                }
                covered.extend(descendants);
            }
        }
        Ok(covered)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanError {
    InvalidOutput,
    RecoveryShape,
    ExcessDepth,
    ExcessLeaves,
    InvalidItemCount,
    RepeatedWork,
    InvalidCollection,
    CollectionAndChildren,
    NonTrailingClosingAction,
    ClosingActionHasChildren,
    UnmountedTool,
    DeliveryPolicy,
    ArtifactPolicy,
    FileProductionRequired,
    FileDeliveryRequired,
    UnknownRequirement,
    UnadmittedTarget,
    LeafWithoutRequirement,
    UncoveredGroupRequirement,
    OmittedRequirement,
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::InvalidOutput => "Invalid planner model output",
            Self::RecoveryShape => {
                "REPLAN requires recovery steps and FAIL requires an empty recovery plan"
            }
            Self::ExcessDepth => "Plan exceeds the maximum depth",
            Self::ExcessLeaves => "Plan exceeds the maximum number of leaves",
            Self::InvalidItemCount => "Plan item count must be positive or unknown",
            Self::RepeatedWork => "Repeated or unbounded work needs substeps or a collection",
            Self::InvalidCollection => {
                "Collection inventory requires objectives, file_create and file_read"
            }
            Self::CollectionAndChildren => "A collection cannot also contain static substeps",
            Self::NonTrailingClosingAction => {
                "Actions that run after failure must be trailing steps"
            }
            Self::ClosingActionHasChildren => "An action that runs after failure must be a leaf",
            Self::UnmountedTool => "Planner selected a tool outside the effective catalog",
            Self::DeliveryPolicy => "Required delivery needs an exact delivery tool",
            Self::ArtifactPolicy => "The artifact policy does not match the selected file tools",
            Self::FileProductionRequired => "The plan omits required file production",
            Self::FileDeliveryRequired => "The plan omits required file delivery",
            Self::UnknownRequirement => "The plan names an unknown or out-of-group requirement",
            Self::UnadmittedTarget => "The plan introduces an unsourced target",
            Self::LeafWithoutRequirement => "The plan leaf omits its sourced requirements",
            Self::UncoveredGroupRequirement => {
                "The plan group claims a requirement omitted by its leaves"
            }
            Self::OmittedRequirement => "The plan omits an admitted requirement",
        })
    }
}

impl std::error::Error for PlanError {}

impl Plan {
    /// Validate new model output before any work is materialized. Historic snapshots
    /// can deserialize as DTOs before the current execution scope is revalidated.
    pub fn from_output(
        value: Value,
        limits: PlanLimits,
        catalog: &BTreeSet<String>,
        catalog_version: &str,
        requirements: PlanResultRequirements,
    ) -> Result<Self, PlanError> {
        let mut plan: Self = serde_json::from_value(value).map_err(|_| PlanError::InvalidOutput)?;
        let clarifying = !plan.clarification_questions.is_empty();
        let mut validation = Validation::new(limits, catalog);
        validation.steps(
            &mut plan.steps,
            limits.parent_depth.saturating_add(1),
            !clarifying,
            !clarifying,
        )?;
        if !clarifying {
            if requirements.requires_file && !validation.produces_file {
                return Err(PlanError::FileProductionRequired);
            }
            if requirements.requires_delivery
                && !requirements.conversation_owns_delivery
                && !validation.delivers_file
            {
                return Err(PlanError::FileDeliveryRequired);
            }
        }
        plan.tool_catalog_version = catalog_version.to_owned();
        Ok(plan)
    }
}

impl Recovery {
    pub fn from_output(
        value: Value,
        limits: PlanLimits,
        catalog: &BTreeSet<String>,
    ) -> Result<Self, PlanError> {
        let mut recovery: Self =
            serde_json::from_value(value).map_err(|_| PlanError::InvalidOutput)?;
        if recovery.steps.is_empty() == (recovery.outcome == RecoveryOutcome::Replan) {
            return Err(PlanError::RecoveryShape);
        }
        Validation::new(limits, catalog).steps(
            &mut recovery.steps,
            limits.parent_depth.saturating_add(1),
            true,
            true,
        )?;
        Ok(recovery)
    }
}

struct Validation<'a> {
    limits: PlanLimits,
    catalog: &'a BTreeSet<String>,
    leaves: usize,
    produces_file: bool,
    delivers_file: bool,
}

impl<'a> Validation<'a> {
    fn new(limits: PlanLimits, catalog: &'a BTreeSet<String>) -> Self {
        Self {
            limits,
            catalog,
            leaves: 0,
            produces_file: false,
            delivers_file: false,
        }
    }

    fn steps(
        &mut self,
        steps: &mut [PlanStep],
        depth: usize,
        enforce_trailing: bool,
        enforce_leaves: bool,
    ) -> Result<(), PlanError> {
        let mut closing_seen = false;
        for step in steps {
            if closing_seen && !step.run_after_failure && enforce_trailing {
                return Err(PlanError::NonTrailingClosingAction);
            }
            closing_seen |= step.run_after_failure;
            self.step_shape(step)?;
            let required_depth = depth.saturating_add(usize::from(step.collection.is_some()));
            if required_depth > self.limits.max_depth {
                return Err(PlanError::ExcessDepth);
            }
            if step.steps.is_empty() {
                self.leaves += 1;
                if enforce_leaves && self.leaves > self.limits.max_leaves {
                    return Err(PlanError::ExcessLeaves);
                }
            } else {
                self.steps(
                    &mut step.steps,
                    depth.saturating_add(1),
                    true,
                    enforce_leaves,
                )?;
            }
        }
        Ok(())
    }

    fn step_shape(&mut self, step: &mut PlanStep) -> Result<(), PlanError> {
        let leaf = step.steps.is_empty();
        if let Some(collection) = &step.collection {
            if !leaf {
                return Err(PlanError::CollectionAndChildren);
            }
            if collection.inventory_objective.is_empty()
                || collection.item_objective.is_empty()
                || !has_tool(&collection.inventory_tools, &["file_create"])
                || !has_tool(&collection.inventory_tools, &["file_read"])
            {
                return Err(PlanError::InvalidCollection);
            }
            self.require_tools(&collection.inventory_tools)?;
        }
        if step.run_after_failure && (!leaf || step.collection.is_some()) {
            return Err(PlanError::ClosingActionHasChildren);
        }
        if step.item_count == Some(0) {
            return Err(PlanError::InvalidItemCount);
        }
        if repeated_work_requires_structure(
            !leaf || step.collection.is_some(),
            step.item_count.map(u64::from),
            step.item_work == ItemWork::Mechanical,
        ) {
            return Err(PlanError::RepeatedWork);
        }
        self.require_tools(&step.tools)?;
        let produces_file = has_tool(&step.tools, FILE_PRODUCTION);
        let delivers_file = has_tool(&step.tools, FILE_DELIVERY);
        let delivers_message = has_tool(&step.tools, MESSAGE_DELIVERY);
        step.delivery_policy = if delivers_file || delivers_message {
            DeliveryPolicy::Required
        } else if step.delivery_policy == DeliveryPolicy::Required {
            return Err(PlanError::DeliveryPolicy);
        } else {
            DeliveryPolicy::Forbidden
        };
        step.artifact_policy = if delivers_file {
            ArtifactPolicy::Final
        } else if produces_file && step.artifact_policy != ArtifactPolicy::Final {
            ArtifactPolicy::Intermediate
        } else if !produces_file && step.artifact_policy == ArtifactPolicy::None {
            ArtifactPolicy::None
        } else {
            return Err(PlanError::ArtifactPolicy);
        };
        self.produces_file |= produces_file;
        self.delivers_file |= delivers_file;
        Ok(())
    }

    fn require_tools(&self, names: &[String]) -> Result<(), PlanError> {
        if names.iter().any(|name| !self.catalog.contains(name)) {
            return Err(PlanError::UnmountedTool);
        }
        Ok(())
    }
}

fn has_tool(names: &[String], known_tools: &[&str]) -> bool {
    names
        .iter()
        .any(|name| known_tools.contains(&name.as_str()))
}
