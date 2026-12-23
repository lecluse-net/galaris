use super::*;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

fn state(pool: PgPool) -> AppState {
    AppState {
        pool,
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    }
}

#[tokio::test]
async fn lab_candidate_fixed_dispatch_respects_frozen_policy_without_model_calls() {
    let state = state(PgPool::connect_lazy("postgres://localhost/rust_test").unwrap());
    let run = RunClaim {
        mechanism: "dispatcher".into(),
        configuration_snapshot: json!({"system_prompt":"Synthetic"}),
        case_snapshot: Some(json!({"id":Uuid::new_v4(),"resolved_input":{
            "objective":"Synthetic assignment","forced_route":"PLAN","data":{"language":"fr"},
            "pipeline_policy":{"execution_efforts":["standard","high"],"uses_llm_calls":true,"use_planner":true}
        },"expected_output":{"route":"PLAN","effort":"high"}})),
        ..Default::default()
    };
    let (system, prompt) = prompts(&run).unwrap();
    assert!(system.is_empty() && prompt.is_empty());
    let snapshot = run.case_snapshot.as_ref().unwrap();
    let attempt = decisions::dispatcher(
        &state,
        &run,
        &snapshot["resolved_input"],
        &system,
        &prompt,
        false,
    )
    .await
    .unwrap();
    let mut result = CaseEvaluation {
        case_snapshot: snapshot.clone(),
        score_details: json!({}),
        ..Default::default()
    };
    record(&mut result, &run.mechanism, attempt).unwrap();
    let actual = result.actual_output.unwrap();
    assert_eq!(actual["route"], "PLAN");
    assert_eq!(actual["effort"], "high");
    assert_eq!(actual["language"], "fr");
    assert_eq!(result.score_details["candidate_status"], "completed");
    assert_eq!(
        result.score_details["candidate_cost_accounting"]["calls"],
        0
    );
    assert_eq!(result.score_details["judge_status"], "pending");
    assert_eq!(result.structured_score_percent, 100.0);
    assert_eq!(result.score_percent, None);
    assert_eq!(result.judge_output, None);
}

#[test]
fn lab_candidate_uses_the_captured_prompt_and_preserves_paid_attempts_on_error() {
    let run = RunClaim {
        mechanism: "planner".into(),
        configuration_snapshot: json!({"system_prompt":"Ignored","planner_configuration":{"system_prompt":"Frozen"}}),
        case_snapshot: Some(
            json!({"id":Uuid::new_v4(),"input_data":{"variable_value":"Unused"},
            "resolved_input":{"objective":"Frozen request","max_depth":2,"max_leaves":7,"can_clarify":false,
                "label":"","language":"en","shared_context":"","origin":"","tool_catalog":[],"tool_catalog_version":"",
                "delivery_owner":"","result_contract":{},"history":[],"clarifications":[]}}),
        ),
        ..Default::default()
    };
    let (system, candidate) = prompts(&run).unwrap();
    assert!(system.starts_with("Frozen"));
    for setting in ["max_depth: 2", "max_leaves: 7", "allow_clarification: false"] {
        assert!(system.lines().any(|line| line == setting), "{setting}");
    }
    let request: Value = serde_json::from_str(&candidate).unwrap();
    assert_eq!(request["objective"], "Frozen request");
    let mut result = CaseEvaluation {
        score_details: json!({}),
        ..Default::default()
    };
    let failed = Outcome {
        output: Err("Invalid final response".into()),
        cost: 0.5,
        accounting: json!({"calls":2,"failed_calls":1,"entries":[{"cost":0.2},{"cost":0.3}]}),
    };
    assert_eq!(
        record(&mut result, &run.mechanism, failed).unwrap_err(),
        "Invalid final response"
    );
    assert_eq!(result.cost, 0.5);
    assert_eq!(
        result.score_details["candidate_cost_accounting"]["recorded_cost"],
        0.5
    );
    assert_eq!(
        result.score_details["candidate_cost_accounting"]["calls"],
        2
    );
    assert!(result.actual_output.is_none() && result.score_percent.is_none());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_candidate_removed_model_cannot_be_substituted_even_for_fixed_choices() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPool::connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let id = Uuid::new_v4();
    let run = RunClaim {
        mechanism: "dispatcher".into(),
        run_id: Uuid::new_v4(),
        token: Uuid::new_v4(),
        phase: "execution".into(),
        llm_id: Some(i32::MAX),
        llm_snapshot: Some(json!({"id":i32::MAX,"binding":"missing"})),
        case_snapshot: Some(
            json!({"id":id,"resolved_input":{"objective":"Synthetic","forced_route":"PLAN"}}),
        ),
        ..Default::default()
    };
    let result = evaluate_claim(&state(pool), &run).await;
    assert_eq!(result.case_id, id);
    assert_eq!(result.case_snapshot, run.case_snapshot.unwrap());
    assert_eq!(result.score_details["candidate_status"], "failed");
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|e| e.contains("no longer available")),
        "{:?}",
        result.error
    );
    assert!(result.actual_output.is_none() && result.score_percent.is_none());
    assert_eq!(result.cost, 0.0);
}
