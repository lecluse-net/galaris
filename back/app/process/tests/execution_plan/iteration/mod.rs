use super::*;
use crate::app::process::bpmn_linear_compiler::validation::authoring::{inspect, prepare};

fn inline(kind: &str, config: Value) -> Value {
    json!({"graph":{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
        "variables":[
            {"name":"lines","type":"array","nullable":false,"default":{"type":"array","value":[]}},
            {"name":"item","type":"int","nullable":false},
            {"name":"index","type":"int","nullable":false},
            {"name":"counter","type":"int","nullable":false,"default":{"type":"int","value":0}}],
        "nodes":[{"id":"start","kind":"start","inputs":["lines","counter"]},
        {"id":"cycle","kind":kind,"inputs":["lines","counter"],"config":config,
            "body":{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
                "nodes":[{"id":"enter","kind":"start","x":22.0},
                    {"id":"inc","kind":"code","inputs":["counter","index"],"outputs":["counter"],
                     "config":{"code":"return {'counter': counter + 1}","dataset_code":true}},
                    {"id":"leave","kind":"end","outputs":["counter"]}],
                "flows":[{"id":"tick","source":"enter","target":"inc",
                    "waypoints":[{"x":6.0,"y":1.0},{"x":21.0,"y":1.0}]},
                    {"id":"tock","source":"inc","target":"leave"}]}},
        {"id":"done","kind":"end","outputs":["counter"]}],
        "flows":[{"id":"begin","source":"start","target":"cycle"},
            {"id":"exit","source":"cycle","target":"done"}]}})
}

fn next<'a>(step: Transition<'a>) -> &'a str {
    let Transition::Follow { target, .. } = step else {
        panic!("expected a successor")
    };
    target
}

fn compile(graph: &Value) -> (Plan, Value) {
    let xml = prepare("synthetic", graph).expect("editor saves the process");
    let stored = inspect(&xml).unwrap();
    if let Some(body) = stored["graph"]["nodes"][1]["body"].as_object() {
        assert_eq!(body["nodes"][0]["x"], 22.0);
        assert_eq!(body["flows"][0]["waypoints"][1]["x"], 21.0);
    }
    Plan::compile(&xml).expect("stored process is executable")
}

#[test]
fn for_freezes_the_original_list_restores_the_item_and_recovers_between_steps() {
    let mut args = inline("for", json!({"items":"data.lines.value"}));
    args["graph"]["nodes"][1]["body"]["nodes"][1]["inputs"] = json!(["counter", "index", "item"]);
    let (plan, graph) = compile(&args);
    let mut state = json!({});
    let mut data = json!({"counter":{"type":"int","value":0},"lines":{"type":"array","value":[
        {"type":"int","value":0},{"type":"int","value":7}]}});
    let (step, out) = plan.step_iteration("cycle", &data, &mut state).unwrap();
    assert_eq!(next(step), "enter");
    assert_eq!(out, json!({"index":0}));
    assert_eq!(state["iteration_inputs"]["item"]["value"], 0);
    assert_eq!(next(plan.transition("enter", &data).unwrap()), "inc");
    assert_eq!(next(plan.transition("leave", &data).unwrap()), "cycle");
    data["lines"]["value"] = json!([]);
    let resumed = Plan::from_frozen(&graph).unwrap();
    let mut state: Value = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    let (step, out) = resumed.step_iteration("cycle", &data, &mut state).unwrap();
    assert_eq!(out, json!({"index":1}));
    assert_eq!(state["iteration_inputs"]["item"]["value"], 7);
    assert_eq!(next(step), "enter");
    let (step, out) = resumed.step_iteration("cycle", &data, &mut state).unwrap();
    assert_eq!(next(step), "done");
    assert_eq!(out, json!({"iterations":2}));
    assert_eq!(state, json!({}));
    let (step, out) = resumed.step_iteration("cycle", &data, &mut state).unwrap();
    assert_eq!((next(step), out), ("done", json!({"iterations":0})));
}

#[test]
fn while_tests_the_latest_data_before_every_pass_and_rejects_an_unknown_reference() {
    let mut args = inline(
        "while",
        json!({"condition":"index < 10 and data.counter.value < 2"}),
    );
    let (plan, _) = compile(&args);
    let mut state = json!({});
    let mut data = json!(plan.input(&Map::new()).unwrap());
    for i in [0, 1] {
        let (step, out) = plan.step_iteration("cycle", &data, &mut state).unwrap();
        assert_eq!(next(step), "enter");
        assert_eq!(out, json!({"index":i}));
        data["counter"]["value"] = json!(i + 1);
    }
    let (step, out) = plan.step_iteration("cycle", &data, &mut state).unwrap();
    assert_eq!((next(step), out), ("done", json!({"iterations":2})));
    assert_eq!(state, json!({}));
    for text in [
        "input.not_selected",
        "missing()",
        "data.counter.value < call()",
    ] {
        args["graph"]["nodes"][1]["config"]["condition"] = json!(text);
        assert!(prepare("invalid", &args).is_none());
    }
}

#[test]
fn foreach_skips_empty_lists_and_checks_every_item_before_the_first_activity() {
    let mut graph = json!({"graph":{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
        "variables":[{"name":"lines","type":"array","nullable":false},{"name":"current","type":"int","nullable":false}],
        "nodes":[{"id":"start","kind":"start","inputs":["lines"]},
            {"id":"repeat","kind":"foreach","config":{"array_variable":"lines","item_variable":"current"}},
            {"id":"act","kind":"task","inputs":["current"],"config":{"prompt":"Record the current item"}},
            {"id":"done","kind":"end"}],
        "flows":[{"id":"a","source":"start","target":"repeat"},
            {"id":"each","source":"repeat","target":"act","foreach_branch":"each"},
            {"id":"exit","source":"repeat","target":"done","foreach_branch":"done"}]}});
    let mut with_default = graph.clone();
    with_default["graph"]["nodes"][2]["kind"] = json!("work");
    with_default["graph"]["variables"][0]["default"] = json!({"type":"array","value":[]});
    let (default_plan, _) = compile(&with_default);
    assert_eq!(
        default_plan.input(&Map::new()).unwrap()["lines"]["value"],
        json!([])
    );
    let (plan, _) = compile(&graph);
    let mut state = json!({});
    let input = |items: Value| json!({"lines":{"type":"array","value":items}});
    let invalid = input(json!([{"type":"int","value":5},{"type":"string","value":"bad"}]));
    assert!(
        plan.step_iteration("repeat", &invalid, &mut state)
            .is_none()
    );
    assert_eq!(state, json!({}));
    let (step, out) = plan
        .step_iteration("repeat", &input(json!([])), &mut state)
        .unwrap();
    assert_eq!((next(step), out), ("done", json!({"iterations":0})));
    let (step, _) = plan
        .step_iteration(
            "repeat",
            &input(json!([{"type":"int","value":42}])),
            &mut state,
        )
        .unwrap();
    assert_eq!(next(step), "act");
    assert_eq!(
        plan.agent_task("act", &state["iteration_inputs"])
            .unwrap()
            .2["current"]["value"],
        42
    );
    assert_eq!(next(plan.task_continuation("act").unwrap()), "repeat");
    graph["graph"]["nodes"][2]["outputs"] = json!(["current"]);
    assert!(prepare("bad", &graph).is_none());
    graph["graph"]["nodes"][2]["outputs"] = json!([]);
    graph["graph"]["flows"][2]["target"] = json!("act");
    assert!(prepare("bad", &graph).is_none());
}

#[test]
fn nested_roles_keep_their_verified_origin_and_resolve_the_assigned_executor() {
    let mut args = inline("for", json!({"items":"input.lines"}));
    args["graph"]["actors"] = json!([{"id":"writer","name":"Writer","kind":"agent","agent_id":7}]);
    for role in ["_conversation_participant", "_agent_manager"] {
        args["graph"]["nodes"][1]["body"]["nodes"][1] = json!({
            "id":"inc","kind":"human_task","config":{"actor":role,"prompt":"Confirm the item"}});
        let xml = prepare("review", &args).unwrap();
        let graph = crate::app::process::bpmn_linear_compiler::compile_for_execution(&xml).unwrap();
        assert!(Plan::from_frozen(&graph).is_none());
        assert!(Plan::launcher_tasks(&graph, 7).is_none());
        assert!(Plan::for_conversation(&graph, 7, 0).is_none());
        let plan = Plan::for_conversation(&graph, 7, 42).unwrap();
        assert_eq!(plan.human_assignee("inc"), Some(42));
        let http = Plan::for_requester(&graph, 7, 43);
        if role == "_conversation_participant" {
            assert!(http.is_none());
        } else {
            assert_eq!(http.unwrap().human_assignee("inc"), Some(43));
        }
    }
    args["graph"]["nodes"][1]["body"]["nodes"][1] = json!({
        "id":"inc","kind":"task","config":{"actor":"writer","prompt":"Work on the item"}});
    let xml = prepare("write", &args).unwrap();
    let graph = crate::app::process::bpmn_linear_compiler::compile_for_execution(&xml).unwrap();
    assert!(
        Plan::for_requester(&graph, 7, 42)
            .unwrap()
            .has_agent_tasks()
    );
    // An authenticated launch can resolve a distinct executor. Both
    // managers' rights are checked by check_requester before admission.
    assert_eq!(
        Plan::for_requester(&graph, 8, 42)
            .unwrap()
            .executor("inc", 8),
        7
    );
    assert!(Plan::launcher_tasks(&graph, 8).is_none());
}
