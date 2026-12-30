use super::{Plan, Transition, scalar_reply};
use serde_json::json;
use uuid::Uuid;

#[test]
fn typed_conditions_can_compare_current_values_and_select_multiple_arms() {
    let graph = json!({
        "schema_version":"galaris.bpmn/v2", "token_semantics":"galaris",
        "variables":[{"name":"amount","type":"int","nullable":true},{"name":"valid","type":"bool","nullable":false}],
        "nodes":[{"id":"start","kind":"start","config":{},"title":"Start","x":0,"y":0},
            {"id":"gate","kind":"if","config":{},"title":"Gate","x":50,"y":0},
            {"id":"end","kind":"end","config":{},"title":"End","x":100,"y":0}],
        "flows":[{"id":"entry","source":"start","target":"gate","loop_return":false},
            {"id":"a","source":"gate","target":"end","condition":"data.amount.value >= 10 and data.valid.value","loop_return":false},
            {"id":"b","source":"gate","target":"end","condition":"not data.valid.value","loop_return":false},
            {"id":"fallback","source":"gate","target":"end","loop_return":false}]
    });
    let plan = Plan::from_frozen(&graph).unwrap();
    for (amount, valid, wanted) in [(12, true, "a"), (12, false, "b"), (9, true, "fallback")] {
        let data = json!({"amount":{"type":"int","value":amount},"valid":{"type":"bool","value":valid}});
        assert!(
            matches!(plan.transition("gate",&data),Some(Transition::Follow{flow,..}) if flow==wanted)
        );
    }
    assert!(plan.transition("gate", &json!({})).is_none());
}

#[test]
fn human_file_replies_and_declared_inputs_require_separate_authority() {
    let field = json!({"name":"report","type":"File","nullable":false,"mime_type":"text/*"});
    let mut graph = json!({
        "schema_version":"galaris.bpmn/v2", "token_semantics":"galaris",
        "variables":[field], "actors":[{"id":"reviewer","name":"Reviewer","kind":"human","user_id":7}],
        "nodes":[{"id":"start","kind":"start","config":{},"title":"Start","x":0,"y":0},
            {"id":"review","kind":"human_task","outputs":["report"],"title":"Review","x":120,"y":0,
             "config":{"actor":"reviewer","prompt":"Attach a report."}},
            {"id":"end","kind":"end","outputs":["report"],"config":{},"title":"End","x":250,"y":0}],
        "flows":[{"id":"a","source":"start","target":"review","loop_return":false},
                 {"id":"b","source":"review","target":"end","loop_return":false}]
    });
    let plan = Plan::from_frozen(&graph).unwrap();
    assert!(!plan.has_file_inputs());
    let raw = json!("synthetic://untrusted");
    assert!(scalar_reply(&field, &raw, false).is_none());
    assert!(super::human_reply(&field, &json!(null), false).is_none());
    assert!(super::human_reply(&field, &json!({"type":"string","value":raw}), true).is_none());
    let typed = super::human_reply(&field, &raw, false).unwrap();
    assert!(
        plan.input(json!({"report":typed}).as_object().unwrap())
            .is_err()
    );
    graph["variables"][0]["default"] = typed;
    assert!(Plan::from_frozen(&graph).is_none());
    graph["variables"][0] = field;
    graph["nodes"][0]["inputs"] = json!(["report"]);
    let plan = Plan::from_frozen_with_files(&graph, Uuid::new_v4()).unwrap();
    assert!(plan.has_file_inputs());
    assert!(plan.input(&Default::default()).is_err());
}

#[test]
fn process_plan_file_inputs_bind_only_frozen_run_attachments() {
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
        xmlns:g="https://galaris.ai/bpmn/v1"><process id="Process" isExecutable="true">
        <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
          "variables":[{"name":"report","type":"File","nullable":false,"mime_type":"text/*"}]}
        </g:workflow></extensionElements>
        <startEvent id="Start"><extensionElements><g:variables>{"inputs":["report"],"outputs":[]}</g:variables>
          <g:config>{}</g:config></extensionElements></startEvent>
        <endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["report"]}</g:variables>
          <g:config>{}</g:config></extensionElements></endEvent>
        <sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
        </process></definitions>"#;
    let run = Uuid::new_v4();
    let file = Uuid::new_v4();
    let prefix = format!("galaris://processes/runs/{run}/attachments/");
    let uri = format!("{prefix}{file}");
    let supplied = json!({"report":{"type":"File","value":uri}});
    let (_, mut graph) = Plan::compile_with_files(xml, run).expect("reserved run");
    assert_eq!(graph["variables"][0]["mime_type"], "text/*");
    assert!(Plan::compile(xml).is_none());
    assert!(Plan::from_frozen(&graph).is_none());
    assert!(Plan::compile_with_files(&xml.replace("text/*", "bad"), run).is_none());
    let plan = Plan::from_frozen_with_files(&graph, run).unwrap();
    let data = json!(plan.input(supplied.as_object().unwrap()).unwrap());
    assert!(plan.files_unchanged(&supplied, &data));
    let Some(Transition::Finish { values, .. }) = plan.transition("End", &data) else {
        panic!("expected attachment in result")
    };
    assert_eq!(json!(values), supplied);
    let swapped =
        json!({"report":{"type":"File","value":format!("{prefix}{}",Uuid::new_v4())}});
    assert!(!plan.files_unchanged(&supplied, &swapped));
    assert!(plan.input(&Default::default()).is_err());
    for invalid in [
        json!({"type":"string","value":uri}),
        json!({"type":"File","value":null}),
        json!({"type":"File","value":format!("{uri}?copy")}),
        json!({"type":"File","value":format!("{prefix}{}",file.simple())}),
        json!({"type":"File","value":uri.replace(&run.to_string(), &Uuid::new_v4().to_string())}),
    ] {
        assert!(
            plan.input(json!({"report":invalid}).as_object().unwrap())
                .is_err()
        );
    }
    graph["variables"][0]["nullable"] = json!(true);
    let nullable = Plan::from_frozen_with_files(&graph, run).unwrap();
    let empty = json!({"report":{"type":"File","value":null}});
    assert!(nullable.input(empty.as_object().unwrap()).is_ok());
    assert!(nullable.input(&Default::default()).is_err());
    assert!(scalar_reply(&graph["variables"][0], &empty["report"], true).is_none());
    graph["variables"][0]["default"] = supplied["report"].clone();
    let plan = Plan::from_frozen_with_files(&graph, Uuid::new_v4()).unwrap();
    assert!(plan.has_file_inputs());
    assert!(plan.input(&Default::default()).is_err());
    graph["variables"][0]["default"] = empty["report"].clone();
    assert!(Plan::from_frozen_with_files(&graph, run).is_some());
    graph["token_semantics"] = json!("galaris");
    graph["flows"][0]["target"] = json!("Review");
    graph["flows"].as_array_mut().unwrap().push(json!({
        "id":"Reviewed","source":"Review","target":"End","loop_return":false
    }));
    graph["nodes"].as_array_mut().unwrap().push(json!({
        "id":"Review","kind":"task","config":{"prompt":"Review"},"inputs":["report"],
        "title":"Review","x":10,"y":20
    }));
    let review = Plan::from_frozen_with_files(&graph, run).unwrap();
    let (_, prompt, selected) = review.agent_task("Review", &supplied).unwrap();
    assert_eq!(selected, supplied);
    assert!(prompt.contains(&uri));
    let other_run = Plan::from_frozen_with_files(&graph, Uuid::new_v4()).unwrap();
    assert!(other_run.agent_task("Review", &supplied).is_none());
}

#[test]
fn calendar_starts_an_executable_standard_model_and_preserves_a_typed_default() {
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
        xmlns:g="https://galaris.ai/bpmn/v1"><process id="Process" isExecutable="true">
        <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
          "variables":[{"name":"amount","type":"int","nullable":false,"default":{"type":"int","value":12}}]}
        </g:workflow></extensionElements>
        <startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables>
          <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></startEvent>
        <endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["amount"]}</g:variables>
          <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></endEvent>
        <sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
        </process></definitions>"#;
    let (plan, _) = Plan::compile(xml).expect("executable BPMN");
    let data = json!(plan.input(&Default::default()).unwrap());
    let ordinary = plan
        .launch_input(serde_json::from_value(json!({"amount":7})).unwrap(), false)
        .unwrap();
    assert_eq!(ordinary["amount"], json!({"type":"int","value":7}));
    assert!(
        plan.launch_input(serde_json::from_value(json!({"amount":7})).unwrap(), true)
            .is_err()
    );
    assert!(plan.is_local());
    assert!(matches!(
        plan.transition("Start", &data),
        Some(Transition::Follow {
            target: "End",
            flow: "Next",
            decision: None
        })
    ));
    let Some(Transition::Finish { values, .. }) = plan.transition("End", &data) else {
        panic!("end result")
    };
    assert_eq!(json!(values), data);
    assert!(
        Plan::compile(&xml.replace("isExecutable=\"true\"", "isExecutable=\"false\""))
            .is_none()
    );
    assert!(Plan::compile(&xml.replace("_launching_agent", "another_actor")).is_none());
}
