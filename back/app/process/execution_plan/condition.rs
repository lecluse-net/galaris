//! Conditions and collection references share the selected input contract.
pub(super) use crate::app::process::simulation::expressions::Condition;

pub(in crate::app::process) fn valid_case(text: &str, inputs: &[String]) -> bool {
    super::xpath_boolean(text).is_some() || Condition::parse(text, inputs, false).is_some()
}

pub(super) fn field<'s>(raw: &'s str, selected: &[String]) -> Option<&'s str> {
    let name = raw
        .strip_prefix("input.")
        .or_else(|| raw.strip_prefix("data.")?.strip_suffix(".value"))
        .or_else(|| raw.strip_prefix("data."))
        .or_else(|| raw.strip_prefix('$'))
        .unwrap_or(raw);
    selected.iter().any(|key| key == name).then_some(name)
}

#[cfg(test)]
#[path = "../tests/execution_plan/condition/mod.rs"]
mod tests;
