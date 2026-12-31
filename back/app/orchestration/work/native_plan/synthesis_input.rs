//! Input for the final text synthesis of a private native Work plan.

use std::fmt::Write;

use uuid::Uuid;

use crate::app::dispatch::plan::PlanBrief;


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
        .unwrap_or_else(|| match (work_language(language), default_language) {
            ("fr", _) | ("zh", "fr") => "(aucun résultat)",
            ("zh", "zh") => "planner.no_result",
            _ => "(no result)",
        });
    if leaf.failed {
        format!("### {} (galaris://work/{})\n{result}", leaf.label, leaf.id)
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
    instructions: &str,
    language: &str,
    work_objective: Option<&str>,
    work_label: &str,
    brief: Option<&PlanBrief>,
    steps_block: &str,
    failed: bool,
) -> (String, String) {
    let language = work_language(language);
    let objective = brief
        .map(|brief| strip(&brief.objective))
        .filter(|value| !value.is_empty())
        .or_else(|| work_objective.filter(|value| !value.is_empty()))
        .unwrap_or(work_label);

    let mut prompt = format!("Language: {language}\n\n");
    if failed {
        prompt.push_str("Plan status: failed\n\n");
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
    prompt.push_str("Step results:\n");
    prompt.push_str(steps_block);
    (instructions.to_owned(), prompt)
}

fn work_language(language: &str) -> &'static str {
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
#[path = "../../tests/work/native_plan/synthesis_input/mod.rs"]
mod tests;
