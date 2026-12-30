use super::*;
fn catalog() -> Value {
    let mut data = json!({"available_tools":["file_read","file_edit"],"tool_responses":{
        "file_edit":[{"uri":"document://synthetic","revision":2}],
        "file_read":[{"success":false,"error":"permission_denied"},{"content":"Other"}]},
        "tool_response_arguments":{
            "file_edit":[{"revision":1}],
            "file_read":[{"uri":"document://synthetic","verify":true},{"uri":"document://other"}]}});
    data["tool_catalog"]=json!(["file_read","file_edit"].map(|name|json!({
        "name":name,"parameters":{"type":"object","properties":{"uri":{"type":"string"}},"required":["uri"]}
    })));
    data
}

#[test]
fn executor_catalog_guards_replay_receipts_and_expire_written_content() {
    let mut sim = Simulation::new("work", &catalog()).unwrap();
    let uri = "document://synthetic";
    assert_eq!(
        sim.take(
            "file_edit",
            &json!({"uri":uri,"revision":true,"content":"bad"})
        )
        .unwrap()["success"],
        false
    );
    assert_eq!(
        sim.take("file_edit", &json!({"revision":1})).unwrap()["error"],
        "invalid_tool_arguments"
    );
    assert_eq!(
        sim.take(
            "file_edit",
            &json!({"uri":uri,"revision":1,"content":"saved"})
        )
        .unwrap()["revision"],
        2
    );
    assert_eq!(
        sim.take("file_read", &json!({"uri":"document://other"}))
            .unwrap()["content"],
        "Other"
    );
    assert_eq!(
        sim.take("file_read", &json!({"uri":uri})).unwrap(),
        json!({"uri":uri,"content":"saved","revision":2,"complete":true})
    );
    assert_eq!(
        sim.take("file_read", &json!({"uri":uri,"verify":true}))
            .unwrap()["error"],
        "permission_denied"
    );
    assert_eq!(
        sim.take("file_read", &json!({"uri":uri})).unwrap()["error"],
        "simulation_fixture_unavailable"
    );
    let mut invalid = catalog();
    invalid["tool_response_arguments"]["file_read"] = json!([]);
    assert!(Simulation::new("work", &invalid).is_err());
}

#[test]
fn executor_proposals_are_bounded_and_never_receive_the_case_oracle() {
    let run = RunClaim {
        mechanism: "conversation_executor".into(),
        case_snapshot: Some(json!({
            "prompts":{"system_markdown":"Frozen instructions"},
            "expected_output":{"response":"Private answer"},
            "resolved_input":{"message":"Request","language":"en","tool_calls_limit":2,
                "available_tools":["work_run","work_get"],
                "tool_responses":{"work_get":[{"status":"Fixture status"}]}}
        })),
        ..Default::default()
    };
    let (system, prompt, mut sim) = frozen(&run).unwrap();
    assert_eq!(system, "Frozen instructions");
    assert!(!prompt.contains("Private answer"));
    assert!(!prompt.contains("Fixture status"));
    assert!(!sim.functions.to_string().contains("Fixture status"));
    assert!(
        sim.record(&json!({"id":"blocked","name":"file_read","arguments":{}}))
            .is_err()
    );
    let query = json!({"id":"status","name":"work_get","arguments":{"work_id":"sample"}});
    sim.record(&query).unwrap();
    assert!(sim.functions.to_string().contains("Fixture status"));
    assert_eq!(
        sim.take("work_get", &query["arguments"]).unwrap_err(),
        "The tool response fixture is exhausted"
    );
    sim.record(
        &json!({"id":"run","name":"work_run","arguments":{"objective":"Synthetic request"}}),
    )
    .unwrap();
    assert_eq!(sim.record(&query).unwrap_err(), LIMIT);
    let output = sim.finish("Done");
    assert_eq!(output["action"], "start_work");
    assert_eq!(output["tool_results"][1]["result"]["benchmark"], true);
    assert_eq!(
        output["tool_calls"][1]["arguments"],
        json!({"objective":"Synthetic request"})
    );
}

#[test]
fn executor_work_recorder_selects_declared_tool_fixtures_only() {
    let mut sim = Simulation::new(
        "work",
        &json!({"available_tools":["send_report"],
        "tool_responses":{"send_report":[{"success":false}]}}),
    )
    .unwrap();
    let args = json!({"tool_name":"send_report","arguments":{"id":1}});
    assert_eq!(
        sim.take("executor_tool_call", &args).unwrap(),
        json!({"success":false})
    );
    assert!(
        sim.take("executor_tool_call", &json!({"tool_name":"send_other"}))
            .is_err()
    );
    assert_eq!(defaults("voice", &Value::Null)["memory_search"]["limit"], 5);
    assert_eq!(sim.finish("No action")["action"], "reply");
}
