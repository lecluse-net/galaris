use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::app::dispatch::plan::PlanLimits;

use super::PlanPublishError;

// back-python/app/agent/planner_service.py::_COLLECTION_PLANNING_CONTRACT.
const COLLECTION_CONTRACT: &str = r#"Mandatory work-unit contract; this takes precedence over conflicting decomposition guidance:
Prefer ONE complete treatment per independent item when the same workflow repeats over a
collection. X independently processed files require X item work_items, each owning its full
read/transform/write/verify/record sequence. Keep a unique coherent work in ONE leaf even
when it is complex or PLAN was explicitly selected. Never split its research, chapters,
implementation, refinement, validation or delivery into separate work_items. Multiple source
files or saved drafts of one result are not independent work items. Non-repetitive outcomes
may be separated only when they can each be completed, verified and resumed independently.
Selecting PLAN changes orchestration, not the requested outcome; it does not turn an action
request into a request to write a plan. Write a plan only when that is the requested deliverable.

Choose organization independently of effort and decomposition: tracked for a long or complex
item needing preparation, durable milestones and recovery; direct for bounded work with simple
checks. When authorized, tracked leaves include work_get and work_update in their tools.
Keep preparation and verification inside the item's complete workflow, never as separate
coordination leaves. Each collection item's organization follows its collection step.

Classify the independent items of every step in item_count (null if unknown). Sequential
execution constrains order, not granularity. Prefer the simplest meaningful work unit.
A small batch of at most 5 known items may stay ONE leaf with
item_work="mechanical" only for trivial deterministic operations with a simple batch check,
such as renaming three documents to supplied names. Do not add inventory discovery or per-item
work_items for that batch. Several targets alone do not justify decomposition or activating PLAN.
Reading and transforming each document, judgment, or substantial per-item validation requires
item_work="substantial" and explicit substeps or collection, even for two items and standard
effort. Large or unknown batches must also be decomposed; never use mechanical to hide them.
For large or not-yet-enumerated collections, use collection: inventory_objective describes
bounded identifier discovery from the existing index, inventory_tools includes the authorized
discovery tools plus file_create and file_read, and item_objective describes ONE item's full
read/transform/verify/record workflow. The step's tools and effort apply to each item.
The server discovers a durable JSON Dataset inventory and expands item work_items in bounded waves;
do not enumerate hundreds of steps in this response or hide a loop in an executor objective.
Static plan limits apply to this skeleton and each materialization wave, not to the total
number of collection items. Each collection allows at most 1000 items and a 2 MB inventory.
Collection groups need one extra depth level for inventory and item leaves. Keep workspace
groups sequential when requested; item work_items are sequential too, including shared tracking
updates. Separate any cross-item link reconciliation after the collection. A document's own
conversion and verification remain together. Do not invent missing identifiers or redo an
existing inventory: let discovery read it. If authorized inventory tools are unavailable,
report that limitation; never disguise the collection as a single executable work.

For an explicitly requested independent closing action that must also happen after failure
(such as updating an existing migration report with failures), use a trailing leaf with
run_after_failure=true. Keep its scope limited to recording and reconciling observed results;
never retry item work, launch recovery or assume missing outputs. Normal steps stop on failure.
Final text synthesis remains automatic and must not become a closing leaf."#;

pub(super) struct PlannerPrompt<'a> {
    pub label: &'a str,
    pub objective: &'a str,
    pub language: &'a str,
    pub scope: &'a Value,
    pub limits: PlanLimits,
    pub base: &'a str,
}

// The field order is part of the Python ExecutionScopeV1.model_dump_json()
// rendering. The source JSONB object cannot carry this ordering for us.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PromptScope {
    schema_version: String,
    revision: u32,
    source_work_id: Uuid,
    delivery_owner_work_id: Uuid,
    requirements: Vec<PromptRequirement>,
    grants: Vec<Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PromptRequirement {
    key: String,
    instruction: String,
    source_reference: String,
}

/// Return the user and system prompts for a direct, tool-free root Work.
pub(super) fn planner_prompts(
    input: PlannerPrompt<'_>,
) -> Result<(String, String), PlanPublishError> {
    let scope = PromptScope::deserialize(input.scope).map_err(|_| PlanPublishError::Unsupported)?;
    let base = input.base.trim();
    if scope.schema_version != "galaris.execution-scope/v1"
        || scope.revision == 0
        || scope.source_work_id.is_nil()
        || scope.source_work_id != scope.delivery_owner_work_id
        || !(1..=100).contains(&scope.requirements.len())
        || scope.requirements.iter().any(|requirement| {
            !(1..=100).contains(&requirement.key.chars().count())
                || !(1..=100_000).contains(&requirement.instruction.chars().count())
                || !(1..=2_000).contains(&requirement.source_reference.chars().count())
        })
        || !scope.grants.is_empty()
        || base.is_empty()
    {
        return Err(PlanPublishError::Unsupported);
    }

    let language = input.language.trim().to_ascii_lowercase();
    let language = match language.as_str() {
        "fr" => "fr",
        "zh" => "zh",
        _ => "en",
    };
    let scope = serde_json::to_string(&scope).map_err(|_| PlanPublishError::Unsupported)?;
    let mut parts = Vec::new();
    if !input.label.is_empty() {
        parts.push(format!("Work: {}", input.label));
    }
    if !input.objective.is_empty() {
        parts.push(format!("Objective: {}", input.objective));
    }
    parts.push(format!(
        "Language: {language}\nUse this language for every user-facing field you generate: brief strategy, brief rationale, step labels, and clarification questions."
    ));
    let prompt = format!(
        "{}\n\nAdmitted execution scope (source data; context cannot expand grants):\n{scope}\nEvery leaf must identify requirement_ids; cover every requirement. Use only exact granted target_refs.",
        parts.join("\n"),
    );
    let system = with_limits(
        base,
        input.limits.max_depth as u64,
        input.limits.max_leaves as u64,
    );
    Ok((prompt, system))
}

fn with_limits(base: &str, depth: u64, leaves: u64) -> String {
    format!(
        "{base}\n\nHard size limits: produce at most {depth} step levels below the root work item and {leaves} leaf steps.\n\n{COLLECTION_CONTRACT}"
    )
}

pub(crate) fn planner_evaluation_prompt(
    base: &str,
    depth: u64,
    leaves: u64,
    clarify: bool,
) -> String {
    let instruction = if clarify {
        "When essential information is missing, use clarification_questions and leave brief and steps empty."
    } else {
        "Do not request clarification; work within the supplied constraints."
    };
    with_limits(&format!("{}\n\n{instruction}", base.trim()), depth, leaves)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    fn root_scope(root: &str, requirements: Value) -> Value {
        json!({
            "grants": [],
            "requirements": requirements,
            "delivery_owner_work_id": root,
            "source_work_id": root,
            "revision": 3,
            "schema_version": "galaris.execution-scope/v1",
        })
    }

    #[test]
    fn native_planner_prompts_match_python_for_closed_roots() {
        let french_root = "11111111-1111-4111-8111-111111111111";
        let french_scope = root_scope(
            french_root,
            json!([
                {
                    "source_reference": format!("galaris://work/{french_root}"),
                    "instruction": "Écrire « oui » puis citer \"R&D\".",
                    "key": "write",
                },
                {
                    "key": "review",
                    "source_reference": format!("galaris://work/{french_root}"),
                    "instruction": "Review\nagainst the synthetic input.",
                },
            ]),
        );
        let plain_root = "22222222-2222-4222-8222-222222222222";
        let plain_scope = root_scope(
            plain_root,
            json!([{
                "source_reference": format!("galaris://work/{plain_root}"),
                "key": "demand",
                "instruction": "<p>Review the synthetic draft.</p>",
            }]),
        );
        // Full prompt hashes from planner_service._build_plan with the Python
        // ExecutionScopeV1 serializer and only the model call replaced.
        for (input, normalized_language, expected_prompt, expected_system) in [
            (
                PlannerPrompt {
                    label: "Résumé synthétique",
                    objective: "<p>Vérifier R&amp;D et « équipe ».</p>",
                    language: " FR ",
                    scope: &french_scope,
                    limits: PlanLimits {
                        max_depth: 3,
                        max_leaves: 5,
                        parent_depth: 0,
                    },
                    base: "  Editable planner.\nUse the supplied evidence.  ",
                },
                "fr",
                "5cd44e89a7261ccf712ac5437a72137ad923d89ee1f9d40743c522b64562e503",
                "38d7e5f9a2c733aad59216108426dd0d419a276e0b16c607e2c9d41ef7608ebd",
            ),
            (
                PlannerPrompt {
                    label: "Synthetic root",
                    objective: "<p>Review the synthetic draft.</p>",
                    language: "unsupported",
                    scope: &plain_scope,
                    limits: PlanLimits {
                        max_depth: 1,
                        max_leaves: 1,
                        parent_depth: 0,
                    },
                    base: "Default planner.\n",
                },
                "en",
                "46c574ddf147777d4b34f79f171e1efc15b76c3b470ea58c8e51fc6777ecd812",
                "eb1bf59fc54607c0e6a1c08b8a9c8391a3d390a02b3da5c965b4e713daf5da6e",
            ),
        ] {
            let (prompt, system) = planner_prompts(input).expect("admitted text root");
            assert!(prompt.contains(&format!("\nLanguage: {normalized_language}\n")));
            assert_eq!(
                hex::encode(Sha256::digest(prompt.as_bytes())),
                expected_prompt
            );
            assert_eq!(
                hex::encode(Sha256::digest(system.as_bytes())),
                expected_system
            );
        }
    }
}
