use serde::Deserialize;
use serde_json::Value;

use crate::app::dispatch::plan::{ArtifactPolicy, DeliveryPolicy, Plan, PlanBrief, PlanStep};

use super::workflow::closing::Report;
use super::{PlanPublishError, advance::TerminalLeaf};

const STEP_CONTRACT: &str = concat!(
    "<execution_contract>\n",
    "You are executing one step of a larger plan. The mission above is your compass, not a license to broaden your step. ",
    "Use <plan> and <current_step> to identify your exact position in the overall plan. ",
    "Do only your current step: do not redo work already done by previous steps, and do not do the work of other steps of the plan. ",
    "Conversation history and recalled memory are background evidence only: never continue, quote, or answer an older request unless <current_step> explicitly requires it. ",
    "Never message the requester or post a final text answer in the requesting conversation — delivery of the final text result is automatic after the plan completes, and anything you send would reach the user twice. ",
    "Send a text message only if your step objective explicitly targets a third-party recipient. ",
    "Obey the server-owned artifact_policy and delivery_policy in <current_step>: intermediate artifacts must remain at their exact canonical provider URI and a forbidden delivery must never be attempted; a required delivery must finish with the declared delivery tool and its durable receipt. ",
    "Build on the previous step results when provided. ",
    "Try a safe alternative within this step when a recoverable error occurs. Respect denials and check earlier receipts to avoid duplicate effects. ",
    "If the step remains impossible or inconsistent with the mission, reply with a single line starting with \"BLOCKED:\" followed by the reason and any decision needed.\n",
    "</execution_contract>",
);

const MAX_STEP_RESULT_CHARS: usize = 4_000;
const MAX_RESULTS_CHARS: usize = 12_000;

pub(super) struct LeafContext {
    pub mission: String,
    pub plan_context: String,
    pub results: String,
}

/// Render the selected leaf, its ancestor objectives and preceding verified reports.
pub(super) fn leaf_context(
    plan: &Value,
    cursor: usize,
    previous: &[TerminalLeaf],
    closing: &[Report],
    language: &str,
    default_language: &str,
) -> Result<LeafContext, PlanPublishError> {
    if plan["cursor"] != cursor || previous.len() + closing.len() != cursor {
        return Err(PlanPublishError::Unsupported);
    }
    // The Work reconciler already reconstructed the admitted collection.
    // Preserve only the current item in an executor's instructions.
    let collection = plan.get("collection").is_some();
    let early = collection
        && !closing.is_empty()
        && plan["steps"][cursor]["run_after_failure"] == true
        && plan["early_reports_start"]
            .as_u64()
            .is_some_and(|start| start <= cursor as u64);
    let followup = early
        || collection
            && plan["inventory"]["items"].as_array().is_some_and(|items| {
                cursor.checked_sub(items.len() + 1).is_some_and(|i| {
                    plan["collection_followups"].get(i) == plan["steps"].get(cursor)
                        && plan["steps"].get(cursor).is_some()
                })
            });
    if collection
        && (plan["steps"][0]["tools"].as_array().is_none_or(|tools| {
            !tools.iter().any(|name| name == "file_create")
                || !tools.iter().any(|name| name == "file_read")
        }) || cursor > 0 && !followup && !plan["steps"][cursor]["collection_key"].is_string())
    {
        return Err(PlanPublishError::Unsupported);
    }
    let groups = group_context(plan, cursor)?;
    let plan = Plan::deserialize(plan).map_err(|_| PlanPublishError::Unsupported)?;
    let Some(step) = plan.steps.get(cursor) else {
        return Err(PlanPublishError::Unsupported);
    };
    if plan.steps.iter().any(|step| {
        step.label.trim().is_empty()
            || step.objective.trim().is_empty()
            || !step.steps.is_empty()
            || step.collection.is_some()
            || step.artifact_policy != ArtifactPolicy::None
            || step.delivery_policy != DeliveryPolicy::Forbidden
    }) {
        return Err(PlanPublishError::Unsupported);
    }

    let mission = plan.brief.as_ref().map(render_mission).unwrap_or_default();
    let position = if collection {
        String::new()
    } else {
        render_position(&plan.steps, cursor)
    };
    let current = format!(
        "<current_step>\nNumber: {}\nLabel: {}\nObjective: {}\nArtifact policy: none\nDelivery policy: forbidden\n</current_step>",
        cursor + 1,
        if collection && cursor > 0 && !followup {
            "Collection item"
        } else {
            step.label.trim()
        },
        step.objective.trim(),
    );
    let results = if followup {
        // The discovery report is an internal receipt. Only the ordered
        // item results and prior reconciliation steps belong in the prompt.
        render_results(
            if early && previous.is_empty() {
                &[]
            } else {
                previous.get(1..).ok_or(PlanPublishError::Conflict)?
            },
            closing,
            language,
            default_language,
        )
        .replace('<', "&lt;")
        .replace('>', "&gt;")
    } else if collection {
        String::new()
    } else {
        render_results(previous, closing, language, default_language)
    };
    let closing_rule = if closing.is_empty() {
        ""
    } else {
        "A previous step failed. Report only observed results within this closing step. Never retry a failed or skipped step, assume its output, or claim overall success."
    };
    let previous_section = if results.is_empty() {
        String::new()
    } else {
        format!("<previous_steps_results>\n{results}\n</previous_steps_results>")
    };
    let plan_context = [
        mission.as_str(),
        position.as_str(),
        groups.as_str(),
        previous_section.as_str(),
        STEP_CONTRACT,
        closing_rule,
        current.as_str(),
    ]
    .into_iter()
    .filter(|section| !section.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    Ok(LeafContext {
        mission,
        plan_context,
        results,
    })
}

fn group_context(plan: &Value, cursor: usize) -> Result<String, PlanPublishError> {
    let Some(tree) = plan.get("step_tree") else {
        return Ok(String::new());
    };
    let path = plan["leaf_paths"][cursor]
        .as_array()
        .ok_or(PlanPublishError::Conflict)?;
    let mut steps = tree;
    let mut groups = Vec::new();
    for (depth, index) in path.iter().enumerate() {
        let index = index
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(PlanPublishError::Conflict)?;
        let step = steps.get(index).ok_or(PlanPublishError::Conflict)?;
        if depth + 1 == path.len() {
            if step != &plan["steps"][cursor] {
                return Err(PlanPublishError::Conflict);
            }
            return Ok(groups.join("\n"));
        }
        let label = step["label"].as_str().ok_or(PlanPublishError::Conflict)?;
        let objective = step["objective"]
            .as_str()
            .ok_or(PlanPublishError::Conflict)?;
        groups.push(format!(
            "<step_group>\nLabel: {label}\nObjective: {objective}\n</step_group>"
        ));
        steps = &step["steps"];
    }
    Err(PlanPublishError::Conflict)
}

#[cfg(test)]
fn first_leaf_context(plan: &Value) -> Result<LeafContext, PlanPublishError> {
    leaf_context(plan, 0, &[], &[], "en", "en")
}

fn render_mission(brief: &PlanBrief) -> String {
    let mut lines = Vec::new();
    for (heading, field) in [
        ("Objective", &brief.objective),
        ("Context", &brief.context),
        ("Strategy", &brief.strategy),
        ("Plan rationale", &brief.rationale),
    ] {
        let value = field.trim();
        if !value.is_empty() {
            lines.push(format!("{heading}: {value}"));
        }
    }
    for (heading, fields) in [
        ("Constraints", &brief.constraints),
        ("Success criteria", &brief.success_criteria),
        ("Deliverables", &brief.deliverables),
    ] {
        let mut items = fields
            .iter()
            .map(|field| field.trim())
            .filter(|item| !item.is_empty())
            .peekable();
        if items.peek().is_some() {
            lines.push(format!("{heading}:"));
            lines.extend(items.map(|item| format!("- {item}")));
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("<mission>\n{}\n</mission>", lines.join("\n"))
    }
}

fn render_position(steps: &[PlanStep], cursor: usize) -> String {
    if steps.len() < 2 {
        return String::new();
    }
    let lines = steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let marker = if index == cursor {
                "   <- you are executing this step"
            } else {
                ""
            };
            format!("{}. {}{marker}", index + 1, step.label.trim())
        })
        .collect::<Vec<_>>();
    format!("<plan>\n{}\n</plan>", lines.join("\n"))
}

fn render_results(
    previous: &[TerminalLeaf],
    closing: &[Report],
    language: &str,
    default_language: &str,
) -> String {
    let body = previous
        .iter()
        .filter_map(|leaf| {
            let result = leaf
                .feedback
                .as_deref()
                .into_iter()
                .chain([leaf.result.as_str()])
                .map(|report| report.trim_matches(python_whitespace))
                .find(|report| !report.is_empty())?;
            Some((leaf.label.as_str(), leaf.work_id, "SUCCESS", result))
        })
        .chain(closing.iter().map(Report::context))
        .map(|(label, id, status, result)| {
            let result = match result.char_indices().nth(MAX_STEP_RESULT_CHARS) {
                Some((cut, _)) => {
                    let kept = result[..cut].trim_end_matches(python_whitespace);
                    let marker =
                        truncation_marker(language, default_language, result.chars().count());
                    format!("{kept}\n{marker}")
                }
                None => result.to_owned(),
            };
            format!("### {label} (galaris://work/{id}; {status})\n{result}")
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let start = body
        .char_indices()
        .rev()
        .nth(MAX_RESULTS_CHARS - 1)
        .map_or(0, |(start, _)| start);
    if start == 0 {
        body
    } else {
        body[start..].to_owned()
    }
}

fn truncation_marker(language: &str, default_language: &str, total: usize) -> String {
    let translation = if language == "zh" {
        default_language
    } else {
        language
    };
    match translation {
        "fr" => format!(
            "[compte-rendu d'étape tronqué : {MAX_STEP_RESULT_CHARS} premiers caractères sur {total}]",
        ),
        "zh" => "planner.step_result_truncated".into(),
        _ => {
            format!("[step report truncated: first {MAX_STEP_RESULT_CHARS} of {total} characters]")
        }
    }
}

fn python_whitespace(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{1c}'..='\u{1f}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    fn two_step_plan(cursor: usize) -> Value {
        json!({
            "cursor": cursor,
            "brief":{
                "objective":" <p>Answer.</p> ", "context":" Known input. ",
                "strategy":" First answer, then review. ", "rationale":" Independent review. ",
                "constraints":[" Keep it brief. ",""], "success_criteria":[" Correct answer. "],
                "deliverables":[" Text only. "],
            },
            "steps":[
                {"label":"Answer","objective":"o1"},
                {"label":"Review","objective":"<p>Verify.</p>"},
            ],
        })
    }

    fn report(id: u128, label: &str, feedback: Option<&str>, result: &str) -> TerminalLeaf {
        TerminalLeaf {
            work_id: Uuid::from_u128(id),
            attempt_id: Uuid::nil(),
            run_id: Uuid::nil(),
            inference_id: Uuid::nil(),
            lease_token: Uuid::nil(),
            label: label.into(),
            feedback: feedback.map(str::to_owned),
            result: result.into(),
            cost: 0.0,
        }
    }

    // The executor needs one bounded step and the block marker consumed by
    // advance. Instructions about recovery can evolve without changing either.
    fn assert_step(context: &LeafContext, number: usize, label: &str, objective: &str) {
        let text = &context.plan_context;
        // The instructions refer to the tag in prose. Only a standalone
        // opening tag starts a step for the executor.
        let (before, current) = text.split_once("\n<current_step>\n").unwrap();
        let (_, contract) = before.split_once("<execution_contract>").unwrap();
        let contract = contract
            .trim_end()
            .strip_suffix("</execution_contract>")
            .unwrap();
        assert!(contract.contains("BLOCKED:"));
        let fields = current.strip_suffix("</current_step>").unwrap().trim();
        assert_eq!(
            fields,
            format!(
                "Number: {number}\nLabel: {label}\nObjective: {objective}\nArtifact policy: none\nDelivery policy: forbidden"
            )
        );
    }

    #[test]
    fn first_leaf_gets_the_mission_and_position_without_prior_results() {
        let plan = two_step_plan(0);
        let result = first_leaf_context(&plan).expect("published flat plan");
        assert_eq!(
            result.mission,
            concat!(
                "<mission>\nObjective: <p>Answer.</p>\nContext: Known input.\n",
                "Strategy: First answer, then review.\nPlan rationale: Independent review.\n",
                "Constraints:\n- Keep it brief.\nSuccess criteria:\n- Correct answer.\n",
                "Deliverables:\n- Text only.\n</mission>",
            )
        );
        assert!(result.plan_context.contains(
            "<plan>\n1. Answer   <- you are executing this step\n2. Review\n</plan>",
        ));
        assert!(result.plan_context.starts_with(&result.mission));
        assert!(result.results.is_empty());
        assert!(!result.plan_context.contains("<previous_steps_results>"));
        assert_step(&result, 1, "Answer", "o1");
    }

    #[test]
    fn second_leaf_gets_verified_feedback_and_its_own_objective() {
        let plan = two_step_plan(1);
        let previous = [report(
            0x00000000_0000_4000_8000_000000000101,
            "Answer",
            Some("  Résumé vérifié 🧪\n第二行  "),
            "Unused model result",
        )];
        let context =
            leaf_context(&plan, 1, &previous, &[], "fr", "en").expect("published second leaf");
        assert_eq!(
            context.results,
            "### Answer (galaris://work/00000000-0000-4000-8000-000000000101; SUCCESS)\nRésumé vérifié 🧪\n第二行",
        );
        assert!(context.plan_context.starts_with("<mission>"));
        assert!(context.plan_context.contains(
            "<plan>\n1. Answer\n2. Review   <- you are executing this step\n</plan>",
        ));
        assert!(context.plan_context.contains(&format!(
            "<previous_steps_results>\n{}\n</previous_steps_results>",
            context.results
        )));
        assert!(!context.plan_context.contains("Unused model result"));
        assert_step(&context, 2, "Review", "<p>Verify.</p>");
        assert!(leaf_context(&plan, 1, &[], &[], "fr", "en").is_err());
    }

    #[test]
    fn previous_results_trim_by_characters_and_keep_the_latest_tail() {
        let long = format!("{}  🧪界", "é".repeat(3998));
        let previous = [
            report(1, "First", Some(" \u{1c} "), &long),
            report(2, "Second", None, &long),
            report(3, "Third", Some(&long), "Unused"),
        ];
        let context = render_results(&previous, &[], "zh", "fr");
        assert_eq!(context.chars().count(), MAX_RESULTS_CHARS);
        assert!(!context.contains("### First"));
        assert!(context.contains("### Third"));
        assert_eq!(context.matches("é\n[compte-rendu").count(), 3);
        assert!(
            context
                .ends_with("[compte-rendu d'étape tronqué : 4000 premiers caractères sur 4002]",)
        );
    }

    #[test]
    fn single_first_leaf_without_a_brief_has_no_mission_or_position() {
        let plan = json!({
            "cursor":0,
            "steps":[{"label":"Réponse", "objective":"<p>Écrire.</p>"}],
        });
        let result = first_leaf_context(&plan).expect("published flat plan");
        assert!(result.mission.is_empty());
        assert!(result.plan_context.starts_with("<execution_contract>\n"));
        assert!(!result.plan_context.contains("\n<plan>\n"));
        assert!(!result.plan_context.contains("\n<previous_steps_results>\n"));
        assert_step(&result, 1, "Réponse", "<p>Écrire.</p>");
        let mut advanced = plan;
        advanced["cursor"] = json!(1);
        assert!(matches!(
            first_leaf_context(&advanced),
            Err(PlanPublishError::Unsupported)
        ));
    }
}
