use super::*;

fn claim() -> RunClaim {
    RunClaim {
        run_id: Uuid::new_v4(),
        phase: "judgment".into(),
        mechanism: "planner".into(),
        case_snapshot: Some(
            json!({"id":Uuid::new_v4(),"name":"private case title","input_data":{"variable_value":"Assemble a report","context":{"history":["Earlier question"]}},"expected_output":{"result":"Example"}}),
        ),
        result_id: Some(Uuid::new_v4()),
        campaign_id: Some(Uuid::new_v4()),
        judge_llm_id: Some(42),
        configuration_snapshot: json!({"parameters":{"language":"fr"},"rubric":{"version":"stale"},"judge_reasoning_effort":"low","system_prompt":"Frozen"}),
        judgment_configuration: Some(json!({"model":{"id":42},"rubric":{
            "version":"synthetic/v1","critical_failure_cap_percent":40.0,
            "dimensions":[
                {"code":"quality","weight_percent":75,"label":"Quality","criteria":"Use the evidence"},
                {"code":"style","weight_percent":25,"label":"Style","criteria":"Write clearly"}
            ]
        }})),
        candidate_checks: Some(json!([{"critical":true,"passed":true}])),
        actual_output: Some(json!({"result":"Another valid approach"})),
        ..Default::default()
    }
}

#[test]
fn lab_judge_honors_frozen_dimensions_and_critical_checks() {
    let mut work = claim();
    let rubric = frozen_rubric(work.judgment_configuration.as_ref().unwrap()).unwrap();
    let payload: Value = serde_json::from_str(&prompt(&work, &rubric).unwrap()).unwrap();
    assert_eq!(
        payload["objective_and_input"],
        json!({"variable_value":"Assemble a report","context":{"history":["Earlier question"]},"parameters":{"language":"fr"}})
    );
    assert_eq!(
        payload["resolved_parameters"],
        json!({"checks":[{"critical":true,"passed":true}],"configuration":{"parameters":{"language":"fr"},"system_prompt":"Frozen"}})
    );
    assert_eq!(payload["reference_example"]["result"], "Example");
    assert_eq!(
        payload["candidate_output"],
        *work.actual_output.as_ref().unwrap()
    );
    assert_eq!(payload["rubric"], rubric);
    assert!(!payload.to_string().contains("private case title"));
    let answer = json!({"dimensions":[
        {"code":"style","score_percent":60,"assessment":"Concise"},
        {"code":"quality","score_percent":80,"assessment":"Grounded"}],
        "confidence_percent":94,"explanation":"Supports the claims","unrecognized":"discard"});
    let validator = jsonschema::validator_for(&SCHEMA).unwrap();
    assert!(validator.is_valid(&answer));
    let mut invalid = answer.clone();
    invalid["dimensions"][0]["score_percent"] = json!(101);
    assert!(!validator.is_valid(&invalid));
    for wrong in ["quality", "unknown"] {
        let mut duplicate = answer.clone();
        duplicate["dimensions"][0]["code"] = json!(wrong);
        let feedback = validate(&rubric, duplicate).unwrap_err();
        assert!(feedback.contains("quality, style"));
    }
    let valid = validate(&rubric, answer).unwrap();
    assert!(valid.get("unrecognized").is_none());
    assert_eq!(valid["weaknesses"], json!([]));
    let mut result = CaseEvaluation::default();
    completed(&mut result, &work, &rubric, valid.clone()).unwrap();
    assert_eq!(result.score_percent, Some(75.0));
    assert_eq!(result.score_details["verdict"], "pass");
    assert_eq!(
        result.judge_output.unwrap()["rubric_version"],
        "synthetic/v1"
    );

    for (threshold, checks, failures, score) in [
        (76, json!([]), json!([]), 75.0),
        (
            75,
            json!([{"critical":true,"passed":false}]),
            json!([]),
            75.0,
        ),
        (20, json!([]), json!(["Missing evidence"]), 40.0),
    ] {
        let mut output = valid.clone();
        output["critical_failures"] = failures;
        work.judgment_configuration.as_mut().unwrap()["pass_threshold"] = json!(threshold);
        work.candidate_checks = Some(checks);
        let mut result = CaseEvaluation::default();
        completed(&mut result, &work, &rubric, output).unwrap();
        assert_eq!(result.score_percent, Some(score));
        assert_eq!(result.score_details["verdict"], "fail");
    }
}

#[tokio::test]
async fn lab_judge_skips_unusable_outputs_and_rejects_invalid_campaigns_without_calling_model() {
    let state = AppState {
        pool: sqlx::PgPool::connect_lazy("postgres://localhost/unused").unwrap(),
        encryption: None,
        secure_cookies: false,
        shutdown: Default::default(),
    };
    state.pool.close().await;
    for mut work in [
        RunClaim {
            actual_output: None,
            ..claim()
        },
        RunClaim {
            candidate_error: Some("Failed".into()),
            ..claim()
        },
    ] {
        work.judge_llm_id = None;
        let result = evaluate_judgment(&state, &work).await;
        assert_eq!(result.score_details["judge_status"], "skipped");
        assert_eq!(result.actual_output, work.actual_output);
        assert!(result.judge_output.is_none() && result.score_percent.is_none());
        assert_eq!(result.cost, 0.);
        assert_eq!(result.score_details["judge_cost_accounting"]["calls"], 0);
    }
    let mut broken = claim();
    broken.judgment_configuration.as_mut().unwrap()["rubric"]["dimensions"][1]["weight_percent"] =
        json!(20);
    for (work, reason) in [
        (
            RunClaim {
                result_id: None,
                ..claim()
            },
            UNPERSISTED,
        ),
        (
            RunClaim {
                judge_llm_id: None,
                ..claim()
            },
            "Judge model is not configured",
        ),
        (broken, INVALID_RUBRIC),
    ] {
        let result = evaluate_judgment(&state, &work).await;
        assert_eq!(result.error.as_deref(), Some(reason));
        assert_eq!(result.score_details["judge_status"], "failed");
        assert_eq!(result.actual_output, work.actual_output);
        assert_eq!(result.judge_output.unwrap()["error"], reason);
        assert!(result.score_percent.is_none());
        assert_eq!(result.cost, 0.);
    }
}
