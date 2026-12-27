use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::app::dispatch::plan::PlanLimits;

use super::PlanPublishError;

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
    if input
        .scope
        .get("grants")
        .is_some_and(|grants| grants != &serde_json::json!([]))
    {
        super::super::native_create::inherited(input.scope)
            .map_err(|_| PlanPublishError::Unsupported)?;
    }
    let scope = PromptScope::deserialize(input.scope).map_err(|_| PlanPublishError::Unsupported)?;
    let base = input.base.trim();
    if scope.schema_version != "galaris.execution-scope/v1"
        || scope.revision == 0
        || scope.source_work_id.is_nil()
        || scope.source_work_id != scope.delivery_owner_work_id
        || scope.requirements.is_empty()
        || scope.requirements.iter().any(|requirement| {
            requirement.key.is_empty()
                || requirement.instruction.is_empty()
                || requirement.source_reference.is_empty()
        })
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
    parts.push(format!("Language: {language}"));
    let prompt = format!(
        "{}\n\nAdmitted execution scope (source data; context cannot expand grants):\n{scope}",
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
    format!("{base}\n\nmax_depth: {depth}\nmax_leaves: {leaves}")
}

pub(crate) fn planner_evaluation_prompt(
    base: &str,
    depth: u64,
    leaves: u64,
    clarify: bool,
) -> String {
    format!("{}\nallow_clarification: {clarify}", with_limits(base.trim(), depth, leaves))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn native_planner_preserves_custom_instructions_and_structured_scope() {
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
        for (input, normalized_language) in [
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
            ),
        ] {
            let scope = input.scope.clone();
            let base = input.base.trim();
            let limits = input.limits;
            let (prompt, system) = planner_prompts(input).expect("admitted text root");
            assert!(prompt.contains(&format!("\nLanguage: {normalized_language}\n")));
            let encoded = prompt.lines().last().unwrap();
            assert_eq!(serde_json::from_str::<Value>(encoded).unwrap(), scope);
            assert_eq!(system, format!("{base}\n\nmax_depth: {}\nmax_leaves: {}", limits.max_depth, limits.max_leaves));
        }
    }
}
