use super::*;
use crate::app::inference::contracts::{ModelParameters, Output, UsageQuality};

fn result() -> AIResult {
    AIResult::new(&InferenceRequest {
        run_id: Uuid::new_v4(),
        llm_id: 17,
        origin: InferenceOrigin::Standalone,
        prompt: "Synthetic answer".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "agent.exec".into(),
        deadline_seconds: None,
    })
}

#[test]
fn terminal_result_uses_physical_cost_and_keeps_all_exact_call_ids() {
    let mut result = result();
    let failed = Uuid::new_v4();
    let successful = Uuid::new_v4();
    let rows = [
        (failed, "failed".into(), None),
        (successful, "completed".into(), None),
    ];
    result.usage.input_tokens = 999;
    result.usage.tool_calls = 2;
    project(
        &mut result,
        &rows,
        vec![failed, successful],
        Some((
            0.125,
            Usage {
                input_tokens: 41,
                requests: 2,
                cost: 0.125,
                cost_quality: UsageQuality::Estimated,
                ..Usage::default()
            },
        )),
    )
    .unwrap();
    assert_eq!(result.usage.input_tokens, 41);
    assert_eq!(result.usage.requests, 2);
    assert_eq!(result.usage.tool_calls, 2);
    assert_eq!(result.cost, 0.125);
    assert_eq!(result.metadata["llm_call_ids"], json!([failed, successful]));
}

#[test]
fn work_keeps_settled_tools_when_the_final_model_request_fails() {
    let mut result = result();
    result.fail(InferenceError::Provider("Synthetic refusal"));
    let rows = [
        (Uuid::new_v4(), "completed".into(), Some("work_get".into())),
        (
            Uuid::new_v4(),
            "completed".into(),
            Some("work_update".into()),
        ),
        (Uuid::new_v4(), "completed".into(), Some("work_get".into())),
        (Uuid::new_v4(), "failed".into(), None),
    ];
    let ids = rows.iter().map(|(id, ..)| *id).collect();
    project(&mut result, &rows, ids, Some((0.0, Usage::default()))).unwrap();
    assert_eq!(result.tools_used, ["work_get", "work_update"]);
    assert_eq!(result.usage.tool_calls, 3);
    assert!(result.messages.is_empty());
    assert!(!result.success);
}

#[test]
fn a_success_cannot_hide_missing_or_still_running_provider_calls() {
    let mut result = result();
    assert!(project(&mut result, &[], Vec::new(), None).is_err());
    let rows = [
        (Uuid::new_v4(), "completed".into(), None),
        (Uuid::new_v4(), "running".into(), None),
    ];
    assert!(project(&mut result, &rows, Vec::new(), None).is_err());
    result.fail(InferenceError::Cancelled);
    assert!(project(&mut result, &rows, Vec::new(), None).is_ok());
    assert_eq!(
        result.metadata["error"],
        InferenceError::Cancelled.to_string()
    );
}
