#[cfg(test)]
#[test]
fn saved_default_process_is_executable_by_the_local_worker() {
    use crate::app::process::execution_plan::Plan;
    let graph = json!({"nodes":[{"id":"s","kind":"start","title":"A & B","x":20.0},{"id":"e","kind":"end"}],"flows":[{"id":"link","source":"s","target":"e"}]});
    let xml = prepare("synthetic", &json!({"graph":graph})).unwrap();
    let (plan, mut frozen) = Plan::compile(&xml).expect("editor default runnable locally");
    assert!(plan.is_local());
    assert_eq!(plan.start, "s");
    frozen["nodes"][1]["kind"] = json!("python");
    assert!(Plan::from_frozen(&frozen).is_none());
}

#[cfg(test)]
#[test]
fn saved_calls_preserve_the_target_without_interpreting_a_mapping() {
    let mut args = json!({"graph":{
        "schema_version":"galaris.bpmn/v2", "variables":[],
        "nodes":[{"id":"s","kind":"start"},{"id":"call","kind":"call"},{"id":"e","kind":"end"}],
        "flows":[{"id":"a","source":"s","target":"call"},{"id":"b","source":"call","target":"e"}]
    }});
    for config in [
        json!({"process_code":"child","direct_call":true}),
    ] {
        args["graph"]["nodes"][1]["config"] = config.clone();
        let xml = prepare("parent", &args).unwrap();
        let saved = inspect(&xml).unwrap();
        assert_eq!(saved["graph"]["nodes"][1]["config"], config);
        assert_eq!(
            prepare("parent", &json!({"graph":saved["graph"]})),
            Some(xml)
        );
    }
    for config in [
        json!({"process_code":"child","input_mapping":{"$expr":"data"}}),
        json!({"process_code":"child","input_mapping":{"$expr":"data.amount"}}),
        json!({"process_code":"child","direct_call":true,"input_mapping":{"$expr":"data"}}),
        json!({"process_code":"child","direct_call":true,"actor":"other_agent"}),
        json!({"process_code":"","direct_call":true}),
    ] {
        args["graph"]["nodes"][1]["config"] = config;
        assert!(prepare("parent", &args).is_none());
    }
}

#[cfg(test)]
#[test]
fn saved_cases_use_port_order_and_default_without_a_model() {
    use crate::app::process::execution_plan::{Plan, Transition};
    let mut args = json!({"graph":{
        "schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
        "nodes":[{"id":"s","kind":"start"},
            {"id":"choice","kind":"if","config":{"case_when":["blue","red","free"],"actor":"_launching_agent"},
             "exclusive_gateway":{"default_flow":"fallback"}},
            {"id":"one","kind":"end"},{"id":"two","kind":"end"},{"id":"three","kind":"end"}],
        "flows":[{"id":"entry","source":"s","target":"choice"},
            {"id":"fallback","source":"choice","target":"one"},
            {"id":"red","source":"choice","target":"two","condition":"true()"},
            {"id":"blue","source":"choice","target":"three","condition":"true()"}]
    }});
    for (condition, expected) in [("true()", "three"), ("false()", "one")] {
        args["graph"]["flows"][2]["condition"] = json!(condition);
        args["graph"]["flows"][3]["condition"] = json!(condition);
        let xml = prepare("routing", &args).unwrap();
        let (plan, _) = Plan::compile(&xml).unwrap();
        assert!(matches!(plan.transition("choice", &json!({})),
            Some(Transition::Follow {target, ..}) if target == expected));
    }
    args["graph"]["flows"][3]["condition"] = json!("unknown()");
    assert!(prepare("routing", &args).is_none());
}

#[cfg(test)]
#[test]
fn saved_code_loop_retests_fresh_input_and_rejects_unmarked_cycles() {
    use crate::app::process::execution_plan::{Plan, Transition};
    let mut args = json!({"graph":{
        "schema_version":"galaris.bpmn/v2",
        "variables":[{"name":"amount","type":"int","nullable":false,"default":{"type":"int","value":0}}],
        "nodes":[{"id":"s","kind":"start","inputs":["amount"]},
            {"id":"check","kind":"if","inputs":["amount"],"config":{"mode":"code","code":"return amount < 1"}},
            {"id":"increment","kind":"code","inputs":["amount"],"outputs":["amount"],
             "config":{"dataset_code":true,"code":"return {'amount': amount + 1}"}},
            {"id":"finished","kind":"end","outputs":["amount"]}],
        "flows":[{"id":"entry","source":"s","target":"check"},
            {"id":"yes","source":"check","target":"increment","condition":"decision"},
            {"id":"no","source":"check","target":"finished"},
            {"id":"again","source":"increment","target":"check","loop_return":{"unit":"months","amount":1}}]
    }});
    let xml = prepare("repeat", &args).unwrap();
    let (plan, _) = Plan::compile(&xml).unwrap();
    let now = "2024-01-31T12:00:00Z".parse().unwrap();
    let due = plan.return_pause("increment").unwrap().deadline(now).unwrap();
    assert_eq!(due.to_rfc3339(), "2024-02-29T12:00:00+00:00");
    let (patch, next) = plan.python_output("increment", &json!({"output":{"amount":1}}), &json!({})).unwrap();
    assert!(matches!(next, Transition::Follow {target:"check", ..}));
    let (_, next) = plan.python_output("check", &json!({"output":false}), &json!(patch)).unwrap();
    assert!(matches!(next, Transition::Follow {target:"finished", ..}));
    args["graph"]["flows"][3]["loop_return"] = Value::Null;
    assert!(prepare("repeat", &args).is_none());
}

#[test]
fn editor_tasks_preserve_routing_and_recheck_the_launcher_on_recovery() {
    use crate::app::process::{bpmn_linear_compiler::compile_for_execution, execution_plan::Plan};
    let mut args = json!({"graph":{
        "schema_version":"galaris.bpmn/v2",
        "actors":[{"id":"writer","name":"Writer","kind":"agent","agent_id":7}],
        "nodes":[{"id":"begin","kind":"start"},
            {"id":"draft","kind":"task","diagram_width":218,"config":{
                "actor":"writer","prompt":"<p>Draft a note</p>","prompt_media_type":"text/html"}},
            {"id":"finish","kind":"end"}],
        "flows":[{"id":"enter","source":"begin","target":"draft",
            "waypoints":[{"x":5,"y":1},{"x":21,"y":1},{"x":21,"y":42}]},
            {"id":"leave","source":"draft","target":"finish"}]
    }});
    let xml = prepare("drafting", &args).unwrap();
    let saved = inspect(&xml).unwrap();
    assert_eq!(saved["graph"]["nodes"][1]["diagram_width"].as_f64(), Some(218.0));
    assert_eq!(saved["graph"]["flows"][0]["waypoints"][1]["x"].as_f64(), Some(21.0));
    let graph = json!(compile_for_execution(&xml).unwrap());
    let plan = Plan::launcher_tasks(&graph, 7).unwrap();
    let (_, instruction, selected) = plan.agent_task("draft", &json!({})).unwrap();
    assert!(instruction.starts_with("Draft a note\n"));
    assert_eq!(selected, json!({}));
    assert!(Plan::launcher_tasks(&graph, 8).is_none());
    args["graph"]["nodes"][1]["config"]["prompt_media_type"] = json!("application/json");
    assert!(prepare("drafting", &args).is_none());
    args["graph"]["schema_version"] = json!("galaris.bpmn/v1");
    args["graph"]["actors"] = json!([{"id":"writer","name":"Writer","kind":"human","user_id":9}]);
    args["graph"]["nodes"][1]["kind"] = json!("human_task");
    args["graph"]["nodes"][1]["config"]["prompt_media_type"] = json!("text/html");
    assert!(prepare("review", &args).is_none());
    args["graph"]["schema_version"] = json!("galaris.bpmn/v2");
    let xml = prepare("review", &args).unwrap();
    let (plan, _) = Plan::compile(&xml).unwrap();
    assert_eq!(plan.human_assignee("draft"), Some(9));
}
