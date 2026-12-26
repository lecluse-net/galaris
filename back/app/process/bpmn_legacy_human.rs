//! Admission of a local Global User Task as a human wait, never an effect.
//!
//! The migration does not evaluate arbitrary XPath, bind a person, or accept
//! a reply. This profile preserves a single constant human role and a
//! confirmation without data associations for the owning Process engine.

use serde::Serialize;
use serde_json::Value;

use super::{BPMN, Element, XPATH, trim_legacy, valid_id};

pub(in crate::app::process::bpmn_linear_compiler) fn binary_config(
    config: &std::collections::BTreeMap<String, Value>,
    inputs: &[String],
) -> Option<()> {
    if config.keys().any(|key| {
        !(key == "prompt_media_type" && config[key] == "text/html") && !matches!(
            key.as_str(),
            "mode" | "actor" | "prompt" | "human_prompt_variable"
        )
    }) {
        return None;
    }
    if let Some(input) = config.get("human_prompt_variable") {
        let name = input.as_str()?;
        return inputs.iter().any(|input| input == name).then_some(());
    }
    let prompt = config.get("prompt")?.as_str()?;
    (!trim_legacy(prompt).is_empty() && prompt.chars().count() <= 100_000).then_some(())
}

#[derive(Clone, Serialize)]
pub(super) struct HumanPerformer {
    id: Option<String>,
    name: Option<String>,
    assignment_id: Option<String>,
    expression: FormalExpression,
    #[serde(skip)]
    pub(super) actor: String,
}

#[derive(Clone, Serialize)]
struct FormalExpression {
    expression: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    expression_ref: Option<String>,
}

pub(super) fn performer(element: &Element) -> Option<HumanPerformer> {
    if !element.is(BPMN, "humanPerformer") || !element.only(&["id", "name"]) || !element.quiet() {
        return None;
    }
    let [assignment] = element.items.as_slice() else {
        return None;
    };
    if !assignment.is(BPMN, "resourceAssignmentExpression")
        || !assignment.only(&["id"])
        || !assignment.quiet()
    {
        return None;
    }
    let [formal] = assignment.items.as_slice() else {
        return None;
    };
    if !formal.is(BPMN, "expression")
        || !formal.only(&["id", "language", "xsi:type"])
        || formal
            .attr("language")
            .is_some_and(|language| language != XPATH)
        || !formal.leaf()
        || [element, assignment, formal]
            .iter()
            .any(|part| part.attr("id").is_some() && part.id().is_none())
    {
        return None;
    }
    let expression = trim_legacy(&formal.text);
    let quote = expression
        .chars()
        .next()
        .filter(|ch| matches!(*ch, '\'' | '"'))?;
    let actor = trim_legacy(expression.strip_prefix(quote)?.strip_suffix(quote)?);
    if !valid_id(actor) {
        return None;
    }
    Some(HumanPerformer {
        id: element.id().map(str::to_owned),
        name: element.attr("name").map(str::to_owned),
        assignment_id: assignment.id().map(str::to_owned),
        expression: FormalExpression {
            expression: expression.into(),
            expression_ref: formal.id().map(str::to_owned),
        },
        actor: actor.into(),
    })
}
