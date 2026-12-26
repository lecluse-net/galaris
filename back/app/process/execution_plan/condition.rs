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
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compares_fresh_values_and_rejects_unselected_names_and_calls() {
        let selected = vec!["approved".into(), "day".into(), "limit".into()];
        let data =
            json!({"approved":{"value":false},"day":{"value":"2024-02-29"},"limit":{"value":2}});
        let test = |s| Condition::parse(s, &selected, true);
        assert!(
            test("not data.approved.value")
                .unwrap()
                .decide(&data, 0)
                .unwrap()
        );
        assert!(
            test("input.day >= '2024-02-01'")
                .unwrap()
                .decide(&data, 0)
                .unwrap()
        );
        assert!(
            !test("index < input.limit")
                .unwrap()
                .decide(&data, 2)
                .unwrap()
        );
        assert_eq!(test("index < limit").unwrap().decide(&json!({}), 0), None);
        for bad in [
            "missing",
            "data.missing.value",
            "input.limit()",
            "index < log(3)",
            "false || true",
            "1",
        ] {
            assert!(test(bad).is_none());
        }
    }
}
