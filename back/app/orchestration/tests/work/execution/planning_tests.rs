use super::*;
use crate::app::inference::contracts::ModelParameters;

#[test]
fn correction_eligibility_requires_the_exact_frozen_planning_operation() {
    let claim = WorkClaim {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        agent_id: 1,
        model_id: 2,
        model_code: "synthetic-planner".into(),
        reasoning_effort: None,
        executor_profile_effort: Some("high".into()),
        request_limit: Some(17),
        driver: WorkDriver::Internal,
    };
    let request = InferenceRequest {
        run_id: claim.run_id,
        origin: claim.origin(),
        llm_id: claim.model_id,
        prompt: "Plan the synthetic work.".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: Some(0.0),
            ..Default::default()
        },
        output: crate::app::orchestration::work::native_plan::planning_output(),
        purpose: "agent.planning".into(),
        deadline_seconds: None,
    };
    let mut frozen = json!(request);
    frozen["agent_id"] = json!(claim.agent_id);
    frozen["api_request"] = planning_retry_limits(Some(17));
    let inference_id = Uuid::new_v4();
    let mut authority = InferenceAuthority {
        requester_user_id: Some(3),
        source_kind: Some(SOURCE_KIND.into()),
        source_id: Some(claim.work_id.to_string()),
        origin_claim: Some(json!(WorkInferenceProof {
            inference_id,
            lease_token: Uuid::new_v4(),
            claim,
            step: WorkStep::Planning,
        })),
        ..Default::default()
    };
    assert!(is_planning_operation(inference_id, &frozen, &authority));
    assert!(!is_planning_operation(Uuid::new_v4(), &frozen, &authority));
    authority.messenger_origin = true;
    assert!(!is_planning_operation(inference_id, &frozen, &authority));
    authority.messenger_origin = false;
    frozen["api_request"]["output_retries"] = json!(3);
    assert!(!is_planning_operation(inference_id, &frozen, &authority));
    frozen["api_request"] = planning_retry_limits(Some(17));
    frozen["history"] =
        json!([{"role":"output_retry_feedback","content":"Unverified correction."}]);
    assert!(!is_planning_operation(inference_id, &frozen, &authority));
}
