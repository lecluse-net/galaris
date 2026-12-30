use super::*;

fn request() -> Value {
    json!({"count":1,"categories":["nominal"]})
}

// Synthetic examples accepted by synthetic_service.validate_content for every mechanism.
fn sample(key: &str) -> Value {
    let mut variable = json!("<p>Summarize the fictional observatory schedule.</p>");
    let mut context = json!({});
    let output = match key {
        "dispatcher" => json!({"route":"EXEC","effort":"standard","language":"en","reasoning":""}),
        "planner" => {
            json!({"brief":{"objective":"Check the supplied schedule before summarizing it."},
            "steps":[{"label":"Check and summarize schedule","objective":"Check the supplied schedule and summarize its opening times."}]})
        }
        "memory_extraction" => {
            variable = json!(["Please keep the schedule brief."]);
            context = json!({"topic":{"id":"synthetic-topic","title":"Observatory"}});
            json!({"operations":[],"relevant_memory_ids":[],"ranked_memory_ids":[]})
        }
        "topic_classification" => {
            variable = json!(["When does the fictional observatory open?"]);
            json!({"topics":["Observatory schedule"]})
        }
        "outcome_reflection" => {
            variable = json!({"terminal_status":"SUCCESS","final_result":"Schedule checked against supplied evidence."});
            json!({"lessons":[]})
        }
        "goal_tracking" => {
            variable = json!({"status":"SUCCESS","result":"<p>The schedule is ready.</p>"});
            json!({"action":"CONTINUE"})
        }
        "work_analysis" => {
            variable = json!({"selected_work":{"objective":"Summarize the observatory schedule","status":"SUCCESS"}});
            json!({"verdict":"inconclusive","confidence":0,"summary":"","goal_assessment":"","observed_outcome":""})
        }
        _ => {
            json!({"action":"reply","response":"The supplied schedule opens at nine.","tool_calls":[],"tool_results":[]})
        }
    };
    json!({"description":"A completely fictional observatory experiment.","parameters":{},
        "cases":[{"name":"Opening schedule","categories":["nominal"],
                  "input_data":{"variable_value":variable,"context":context},"expected_output":output}]})
}

#[test]
fn drafts_retain_resolved_inputs_and_restorable_native_captures() {
    for key in [
        "dispatcher",
        "planner",
        "topic_classification",
        "memory_extraction",
        "outcome_reflection",
        "goal_tracking",
        "work_analysis",
        "work_executor",
        "conversation_executor",
        "voice_executor",
    ] {
        let draft = validate(key, &request(), sample(key), None)
            .unwrap_or_else(|error| panic!("{key}: {error}"));
        let case = &draft["cases"][0];
        let input = serde_json::from_value(case["input_data"].clone()).unwrap();
        case_edit::validate(
            key,
            input,
            case["expected_output"].clone(),
            &draft["parameters"],
        )
        .unwrap();
        let native = &case["native"];
        match key {
            "work_analysis" => {
                assert_eq!(native["selected_work"]["status"], "SUCCESS");
                assert!(native.get("dossier").is_none());
                assert_eq!(native["language"], "fr");
            }
            "dispatcher" => {
                assert_eq!(native["data"]["text"], case["input_data"]["variable_value"])
            }
            "topic_classification" => assert_eq!(
                native["messages"][0]["text"],
                case["input_data"]["variable_value"][0]
            ),
            "memory_extraction" => assert_eq!(native["topic"]["id"], "synthetic-topic"),
            _ => assert!(native.is_object()),
        }
    }
}

#[test]
fn all_cases_must_be_distinct_and_cover_only_selected_categories() {
    let mut batch = sample("goal_tracking");
    let mut second = batch["cases"][0].clone();
    second["name"] = json!("Another");
    second["input_data"]["context"] = json!({"tracking_content":""});
    batch["cases"].as_array_mut().unwrap().push(second);
    assert!(
        validate("goal_tracking", &request(), batch.clone(), None)
            .unwrap_err()
            .contains("exactly 1")
    );
    let two = json!({"count":2,"categories":["nominal"]});
    let reject = |batch: Value| validate("goal_tracking", &two, batch, None).unwrap_err();
    assert!(reject(batch.clone()).contains("distinct tested input"));
    batch["cases"][1]["input_data"]["context"] = json!({"tracking_content":"Another cycle"});
    batch["cases"][0]["name"] = json!(" Straße ");
    batch["cases"][1]["name"] = json!("STRASSE");
    assert!(reject(batch.clone()).contains("names must be distinct"));
    batch["cases"][1]["name"] = json!("Another");
    batch["cases"][1]["categories"] = json!(["security"]);
    assert!(reject(batch.clone()).contains("only selected categories"));
    batch["cases"][1]["categories"] = json!(["nominal"]);
    let parameters = edit::parameters("goal_tracking", json!({})).unwrap();
    assert!(validate("goal_tracking", &two, batch.clone(), Some(&parameters)).is_ok());
    batch["parameters"]["title"] = json!("Changed goal");
    assert!(
        validate("goal_tracking", &two, batch, Some(&parameters))
            .unwrap_err()
            .contains("shared_parameters")
    );
}

#[test]
fn references_must_obey_the_supplied_experiment() {
    let mut dispatch = sample("dispatcher");
    dispatch["parameters"]["forced_route"] = json!("PLAN");
    assert!(validate("dispatcher", &request(), dispatch, None).is_err());
    let mut topic = sample("topic_classification");
    topic["cases"][0]["expected_output"]["topics"] = json!([]);
    assert!(validate("topic_classification", &request(), topic, None).is_err());
    let mut memory = sample("memory_extraction");
    memory["cases"][0]["expected_output"]["ranked_memory_ids"] = json!(["outside"]);
    assert!(
        validate("memory_extraction", &request(), memory, None)
            .unwrap_err()
            .contains("corpus")
    );
}

#[test]
fn a_fixture_failure_cannot_be_substituted_by_success() {
    let mut batch = sample("work_executor");
    let failure = json!({"success":false,"error":"Destination unavailable"});
    batch["parameters"] = json!({"available_tools":["deliver_report"],"tool_responses":{"executor_tool_call":[failure]}});
    let call = json!({"name":"executor_tool_call","arguments":{"tool_name":"deliver_report","arguments":{}}});
    let mut result = call.clone();
    result["result"] = json!({"success":true});
    batch["cases"][0]["expected_output"] = json!({"action":"use_tool","response":"Delivery unconfirmed.",
        "tool_calls":[call],"tool_results":[result]});
    let check = |content| validate("work_executor", &request(), content, None);
    assert!(
        check(batch.clone())
            .unwrap_err()
            .contains("configured response fixtures")
    );
    batch["cases"][0]["expected_output"]["tool_results"][0]["result"] = failure;
    assert!(check(batch).is_ok());
}

#[test]
fn catalog_receipts_must_match_the_actual_arguments() {
    let mut batch = sample("conversation_executor");
    batch["parameters"] = json!({"available_tools":["file_read"],"tool_catalog":[{"name":"file_read","description":"Read",
        "parameters":{"type":"object","properties":{"uri":{"type":"string"}},"required":["uri"]}}],
        "tool_response_arguments":{"file_read":[{"uri":"document://first"},{"uri":"document://second"}]},
        "tool_responses":{"file_read":["First","Second"]}});
    let call = json!({"name":"file_read","arguments":{"uri":"document://second"}});
    let mut result = call.clone();
    result["result"] = json!("First");
    batch["cases"][0]["expected_output"] = json!({"action":"use_tool","response":"Checked.",
        "tool_calls":[call],"tool_results":[result]});
    let check = |content| validate("conversation_executor", &request(), content, None);
    assert!(
        check(batch.clone())
            .unwrap_err()
            .contains("argument-scoped")
    );
    batch["cases"][0]["expected_output"]["tool_results"][0]["result"] = json!("Second");
    assert!(check(batch).is_ok());
}
