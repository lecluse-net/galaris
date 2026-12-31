use super::*;

#[test]
fn lab_requests_do_not_override_model_or_call_budgets() {
    for phase in ["synthetic", "candidate", "analysis", "judgment"] {
        let run = RunClaim {
            phase: phase.into(),
            mechanism: "dispatcher".into(),
            ..RunClaim::default()
        };
        let request = request(&run, "system", "prompt", Output::Text);
        assert_eq!(request.parameters.max_output_tokens, None);
        assert_eq!(request.deadline_seconds, None);
    }
}

#[test]
fn thinking_is_not_a_tool_proposal() {
    use crate::app::inference::contracts::AIMessage;
    let request = request(&RunClaim::default(), "system", "prompt", Output::Text);
    let mut result = AIResult::new(&request);
    result
        .messages
        .push(AIMessage::thinking("Synthetic thought".into(), "trace"));
    result.result = "Final response".into();
    assert_eq!(
        output(result.clone(), &Output::Text, true).unwrap(),
        "Final response"
    );
    let mut proposal = AIMessage::text(String::new(), "trace2");
    proposal.tool_name = Some("lookup".into());
    proposal.tool_call_external_id = Some("one".into());
    proposal.tool_arguments = Some(Default::default());
    result.messages.push(proposal);
    assert_eq!(
        output(result, &Output::Text, true).unwrap(),
        json!({"tool_calls":[{"id":"one","name":"lookup","arguments":{}}]})
    );
}

#[test]
fn retries_keep_failed_charges_without_double_billing_calls() {
    let billed = |status: &str, amount: f64| cost::Call {
        call_id: Uuid::new_v4(),
        purpose: Some("lab.mechanism_judge".into()),
        status: status.into(),
        cost: Some(amount),
        inference_cost: Some(amount),
        quality: "exact".into(),
        inference_quality: "exact".into(),
        source: "provider".into(),
    };
    let rejected = billed("failed", 0.125);
    let accepted = billed("completed", 0.25);
    let merged = merge_accounting(&[
        empty_accounting(),
        cost::summary(&[&rejected]),
        cost::summary(&[&rejected, &accepted]),
    ]);
    assert_eq!(merged["calls"], 2);
    assert_eq!(merged["failed_calls"], 1);
    assert_eq!(merged["total_cost"], 0.375);
    assert!(empty_accounting()["total_cost"].is_null());
}

#[test]
fn structured_outputs_reject_embedded_nuls_before_publication() {
    assert!(!storable(&json!({"summary":["bad\0value"]})));
    assert!(!storable(&json!({"bad\0key":null})));
    assert!(storable(&json!({"summary":["literal \\u0000",null]})));
}
