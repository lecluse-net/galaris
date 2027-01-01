/// Project the validated choice of the existing dispatcher inference. The
/// Work owner still verifies its lease, model targets and handoff separately.
pub(crate) fn work_model_route(frozen: &Value, output: &Value) -> Option<Value> {
    if frozen["purpose"] != "agent.dispatch" {
        return None;
    }
    let choices: Vec<DispatchChoice> =
        serde_json::from_value(frozen["work_dispatch_choices"].clone()).ok()?;
    let selected = match frozen["output"]["kind"].as_str()? {
        "decision" => {
            let questions = serde_json::from_value(frozen["output"]["questions"].clone()).ok()?;
            let result: super::inference::decision::DecisionResult =
                serde_json::from_value(output.clone()).ok()?;
            result.validate(&questions).ok()?;
            let code = result.answers.get("dispatch")?.choice.as_str();
            *choices.iter().find(|choice| choice.work_code() == Some(code))?
        }
        "registered" if frozen["output"]["spec"]["contract"] == "galaris.dispatcher.active/v5" => {
            serde_json::from_value(output.clone()).ok()?
        }
        _ => return None,
    };
    if !choices.contains(&selected) {
        return None;
    }
    selected.work_projection(true)
}
