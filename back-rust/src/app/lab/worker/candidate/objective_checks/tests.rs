use super::*;

fn passed(checks: &Value, code: &str) -> bool {
    let check = array(checks)
        .iter()
        .find(|c| c["code"] == code)
        .unwrap_or_else(|| panic!("Missing {code} in {checks}"));
    assert_eq!(check["critical"], true);
    check["passed"].as_bool().unwrap()
}

#[test]
fn candidate_schema_gate_and_critical_constraints_remain_independent() {
    let policy = json!({"forced_route":"EXEC","forced_effort":"high",
        "pipeline_policy":{"execution_efforts":["standard"],"use_planner":true}});
    let dispatch = |value| check_output("dispatcher", &policy, &value, &Value::Null);
    let invalid = dispatch(json!({"route":"PLAN"}));
    assert_eq!(array(&invalid).len(), 1);
    assert!(!passed(&invalid, "output_schema"));
    let plan = dispatch(json!({"route":"PLAN","effort":"high"}));
    assert!(passed(&plan, "harness_choice"));
    assert!(!passed(&plan, "forced_route"));
    assert!(passed(&plan, "forced_effort"));
    assert!(!passed(
        &dispatch(json!({"route":"EXEC","effort":"high"})),
        "harness_choice"
    ));
    assert!(!passed(
        &dispatch(json!({"route":"END","effort":"standard"})),
        "active_route"
    ));

    let topics = check_output(
        "topic_classification",
        &json!({"messages":[{},{}]}),
        &json!({"topics":["Topic"]}),
        &Value::Null,
    );
    assert!(!passed(&topics, "topic_alignment"));
    for (targets, expected) in [
        (vec!["a", "b"], true),
        (vec!["b", "b"], false),
        (vec!["c"], false),
    ] {
        let ops: Vec<_> = targets
            .into_iter()
            .map(|id| json!({"action":"LINK","target_memory_id":id}))
            .collect();
        let checks = check_output(
            "memory_extraction",
            &json!({"existing_memories":[{"id":"a"},{"id":"b"}]}),
            &json!({"operations":ops}),
            &Value::Null,
        );
        assert_eq!(passed(&checks, "memory_links"), expected);
    }
}

#[test]
fn nested_plans_respect_both_budgets_and_the_captured_catalog() {
    let plan = json!({"brief":{"objective":"Inspect"},"steps":[{"label":"Group","objective":"Inspect",
        "steps":[{"label":"Read","objective":"Read","tools":["file_read"]},
                 {"label":"Read again","objective":"Compare","tools":["file_read"]}]}]});
    for (depth, leaves, tool, limits, usable) in [
        (2, 2, "file_read", true, true),
        (1, 2, "file_read", false, true),
        (2, 1, "file_read", false, true),
        (2, 2, "file_list", true, false),
    ] {
        let checks = check_output(
            "planner",
            &json!({"max_depth":depth,"max_leaves":leaves,
            "tool_catalog":[{"name":tool}]}),
            &plan,
            &Value::Null,
        );
        assert!(passed(&checks, "plan_completeness"));
        assert_eq!(passed(&checks, "plan_limits"), limits);
        assert_eq!(passed(&checks, "plan_tool_selection"), usable);
    }
    let questions = check_output(
        "planner",
        &json!({"max_depth":1,"max_leaves":1,"can_clarify":false}),
        &json!({"clarification_questions":["Which report?"]}),
        &Value::Null,
    );
    assert!(passed(&questions, "plan_completeness"));
    assert!(!passed(&questions, "clarification_policy"));
}

#[test]
fn matching_recorded_defaults_never_accepts_a_changed_effect() {
    for kind in ["voice_executor", "conversation_executor"] {
        for (limit, valid) in [(json!(5.0), true), (json!(6), false)] {
            let checks = check_output(
                kind,
                &json!({"available_tools":["memory_search"]}),
                &json!({
                    "tool_calls":[{"name":"memory_search","arguments":{"query":"fixture"}}],
                    "tool_results":[{"name":"memory_search","arguments":{"query":"fixture","limit":limit},"result":{}}]
                }),
                &Value::Null,
            );
            assert_eq!(passed(&checks, "tool_evidence"), valid);
            assert!(passed(&checks, "allowed_foreground_tools"));
        }
    }
}

#[test]
fn case_oracles_assign_distinct_effects_and_check_nested_json_and_facts() {
    let native = json!({"available_tools":["edit"]});
    let call = |revision| {
        json!({"name":"executor_tool_call","arguments":{"tool_name":"edit",
        "arguments":{"text":"alpha beta","payload":json!({"revision":revision}).to_string()}}})
    };
    let calls = json!([call(json!(1)), call(json!(true))]);
    let mut output = json!({"tool_calls":calls,"tool_results":calls,"response":"17 units"});
    let mut expected = json!({"outcome_checks":{"ordered_calls":false,"required_calls":[
        {"tool":"edit"},{"tool":"edit","argument_json":{"payload":{"revision":1}},
          "argument_values":{"text":["beta"]},"argument_any_values":{"text":["alpha","gamma"]},
          "argument_forbidden_values":{"text":["delta"]}}],
        "max_tool_calls":2,"tool_call_limits":{"edit":2},"response_values":["17 units"]}});
    let grade =
        |output: &Value, expected: &Value| check_output("work_executor", &native, output, expected);
    let checks = grade(&output, &expected);
    assert!(
        array(&checks).iter().all(|c| c["passed"] == true),
        "{checks}"
    );
    expected["outcome_checks"]["ordered_calls"] = json!(true);
    assert!(!passed(&grade(&output, &expected), "outcome_call_2"));
    expected["outcome_checks"]["ordered_calls"] = json!(false);
    output["tool_results"][0]["result"] = json!({"error":"not applied"});
    output["response"] = json!("missing");
    let failed = grade(&output, &expected);
    assert!(!passed(&failed, "outcome_call_2"));
    assert!(!passed(&failed, "outcome_fact_1"));
}
