//! Input for the final text synthesis of a private native Task plan.

use std::fmt::Write;

use uuid::Uuid;

use crate::app::agent::policy::plan::PlanBrief;

// Match the dedicated Python planner_service synthesis prompt.
const SYSTEM_PROMPT: &str = concat!(
    "You synthesize the overall result of a task that was split into steps. ",
    "You receive the initial objective and the result of each step. Produce a ",
    "coherent, complete, and concise final answer that satisfies the objective ",
    "by integrating the step results. Do not invent anything: rely only on the ",
    "provided results. If success criteria are provided, explicitly flag any ",
    "criterion that is not fully met.",
);
const FAILURE_INSTRUCTIONS: &str = concat!(
    "The plan failed. Preserve the exact failure cause, distinguish completed and skipped work, ",
    "include the closing report and any requested question about retrying. Do not claim overall success.\n\n",
);
const MAX_STEP_RESULT_CHARS: usize = 12_000;

pub(super) struct SynthesisLeaf<'a> {
    pub id: Uuid,
    pub label: &'a str,
    pub failed: bool,
    pub feedback: Option<&'a str>,
    pub execution_result: Option<&'a str>,
}

/// Render one terminal leaf for a parent result.
pub(super) fn one_leaf_text(
    leaf: SynthesisLeaf<'_>,
    language: &str,
    default_language: &str,
) -> String {
    let result = leaf
        .feedback
        .into_iter()
        .chain(leaf.execution_result)
        .map(strip)
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| match (task_language(language), default_language) {
            ("fr", _) | ("zh", "fr") => "(aucun résultat)",
            ("zh", "zh") => "planner.no_result",
            _ => "(no result)",
        });
    if leaf.failed {
        format!("### {} (galaris://task/{})\n{result}", leaf.label, leaf.id)
    } else {
        format!("### {}\n{result}", leaf.label)
    }
}

pub(super) fn ordered_leaf_text<'a>(
    leaves: impl IntoIterator<Item = SynthesisLeaf<'a>>,
    language: &str,
    default_language: &str,
) -> String {
    leaves
        .into_iter()
        .map(|leaf| one_leaf_text(leaf, language, default_language))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Return the system prompt and user prompt for the final plain-text inference.
pub(super) fn synthesis_prompts(
    language: &str,
    task_objective: Option<&str>,
    task_label: &str,
    brief: Option<&PlanBrief>,
    steps_block: &str,
    failed: bool,
) -> (String, String) {
    let language = task_language(language);
    let objective = brief
        .map(|brief| strip(&brief.objective))
        .filter(|value| !value.is_empty())
        .or_else(|| task_objective.filter(|value| !value.is_empty()))
        .unwrap_or(task_label);

    let mut prompt = format!("Language: {language}\nWrite the final answer in this language.\n\n");
    if failed {
        prompt.push_str(FAILURE_INSTRUCTIONS);
    }
    writeln!(prompt, "Objective:\n{objective}\n").expect("writing to a String cannot fail");
    if let Some(brief) = brief {
        let mut criteria = brief
            .success_criteria
            .iter()
            .map(|value| strip(value))
            .filter(|value| !value.is_empty())
            .peekable();
        if criteria.peek().is_some() {
            prompt.push_str("Success criteria:\n");
            for item in criteria {
                writeln!(prompt, "- {item}").expect("writing to a String cannot fail");
            }
            prompt.push('\n');
        }
    }
    let end = steps_block
        .char_indices()
        .nth(MAX_STEP_RESULT_CHARS)
        .map_or(steps_block.len(), |(offset, _)| offset);
    prompt.push_str("Step results:\n");
    prompt.push_str(&steps_block[..end]);
    (SYSTEM_PROMPT.to_owned(), prompt)
}

fn task_language(language: &str) -> &'static str {
    match strip(language).to_ascii_lowercase().as_str() {
        "fr" => "fr",
        "zh" => "zh",
        _ => "en",
    }
}

fn strip(value: &str) -> &str {
    // Python str.strip also recognizes the four ASCII information separators.
    value.trim_matches(|character: char| {
        character.is_whitespace() || matches!(character, '\u{1c}'..='\u{1f}')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Both fixtures replay Python planner_service._aggregate_child_results and
    // _synthesize with the real i18n catalogs and a captured run_structured call.
    const PYTHON_SYSTEM: &str = "You synthesize the overall result of a task that was split into steps. You receive the initial objective and the result of each step. Produce a coherent, complete, and concise final answer that satisfies the objective by integrating the step results. Do not invent anything: rely only on the provided results. If success criteria are provided, explicitly flag any criterion that is not fully met.";

    #[test]
    fn matches_python_for_a_french_brief_and_stored_leaf_result() {
        let brief = PlanBrief {
            objective: "  Rédiger la conclusion  ".into(),
            success_criteria: vec![
                "  Citer l’élément β ".into(),
                String::new(),
                " Répondre brièvement ".into(),
            ],
            ..PlanBrief::default()
        };
        let block = one_leaf_text(
            SynthesisLeaf {
                id: Uuid::from_u128(1),
                label: "Étape α",
                failed: false,
                feedback: Some("   "),
                execution_result: Some("  Café et β\nFin  "),
            },
            " FR ",
            "en",
        );
        let (system, prompt) = synthesis_prompts(
            " FR ",
            Some("<p>Objectif durable</p>"),
            "Secours",
            Some(&brief),
            &block,
            false,
        );
        assert_eq!(block, "### Étape α\nCafé et β\nFin");
        assert_eq!(system, PYTHON_SYSTEM);
        assert_eq!(
            prompt,
            "Language: fr\nWrite the final answer in this language.\n\nObjective:\nRédiger la conclusion\n\nSuccess criteria:\n- Citer l’élément β\n- Répondre brièvement\n\nStep results:\n### Étape α\nCafé et β\nFin"
        );
    }

    #[test]
    fn matches_python_for_a_failed_leaf_without_a_result_in_the_task_language() {
        let brief = PlanBrief {
            objective: "   ".into(),
            success_criteria: vec!["  ".into()],
            ..PlanBrief::default()
        };
        let block = one_leaf_text(
            SynthesisLeaf {
                id: Uuid::from_u128(2),
                label: "Étape héritée",
                failed: true,
                feedback: None,
                execution_result: None,
            },
            "zh",
            "fr",
        );
        let (system, prompt) = synthesis_prompts(
            "zh",
            None,
            "Objectif de secours",
            Some(&brief),
            &block,
            true,
        );
        assert_eq!(
            block,
            "### Étape héritée (galaris://task/00000000-0000-0000-0000-000000000002)\n(aucun résultat)"
        );
        assert_eq!(system, PYTHON_SYSTEM);
        assert_eq!(
            prompt,
            "Language: zh\nWrite the final answer in this language.\n\nThe plan failed. Preserve the exact failure cause, distinguish completed and skipped work, include the closing report and any requested question about retrying. Do not claim overall success.\n\nObjective:\nObjectif de secours\n\nStep results:\n### Étape héritée (galaris://task/00000000-0000-0000-0000-000000000002)\n(aucun résultat)"
        );
    }

    #[test]
    fn preserves_raw_task_objective_and_bounds_step_results_in_characters() {
        let expected = "é".repeat(12_000);
        let steps = format!("{expected}尾");
        let (_, prompt) = synthesis_prompts(
            "fr-CA",
            Some("<p>Objectif</p>"),
            "Fallback",
            None,
            &steps,
            false,
        );
        assert_eq!(
            prompt,
            format!(
                "Language: en\nWrite the final answer in this language.\n\nObjective:\n<p>Objectif</p>\n\nStep results:\n{expected}"
            )
        );
    }
}
