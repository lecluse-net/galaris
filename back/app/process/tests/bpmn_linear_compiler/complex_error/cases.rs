#[test]
fn sequential_error_replays_at_the_committed_iteration_only() {
    use super::super::execution_plan::{Plan, Transition};
    let xml = format!(r#"<definitions xmlns="{BPMN}" targetNamespace="urn:batch">
        <error id="Review" errorCode="STOP"/>
        <errorEventDefinition id="Rejected" errorRef="Review"/>
        <process id="ReviewItems" isExecutable="true">
        <startEvent id="begin"/><subProcess id="items">
        <multiInstanceLoopCharacteristics isSequential="true" behavior="Complex">
        <loopCardinality>3</loopCardinality><complexBehaviorDefinition id="halt">
        <condition>false()</condition><event id="raise"><eventDefinitionRef>Rejected</eventDefinitionRef></event>
        </complexBehaviorDefinition></multiInstanceLoopCharacteristics>
        <startEvent id="check"/><endEvent id="verified"/>
        <sequenceFlow id="review" sourceRef="check" targetRef="verified"/></subProcess>
        <boundaryEvent id="handler" attachedToRef="items"><errorEventDefinition errorRef="Review"/></boundaryEvent>
        <endEvent id="complete"/><endEvent id="paused"/>
        <sequenceFlow id="enter" sourceRef="begin" targetRef="items"/>
        <sequenceFlow id="exit" sourceRef="items" targetRef="complete"/>
        <sequenceFlow id="stop" sourceRef="handler" targetRef="paused"/>
        </process></definitions>"#);
    let mut graph = compile(&xml).unwrap();
    let next = |graph: &Value, ordinal| {
        let mut context = json!({});
        let Some(Transition::Follow { target, .. }) =
            transition(graph,"verified",ordinal,&mut context) else { panic!("expected successor") };
        target.to_owned()
    };
    assert_eq!(next(&graph, 8), "complete");
    for count in [0, 129, u64::MAX] {
        let (_, batch) = Plan::compile(&xml.replace(">3<", &format!(">{count}<"))).unwrap();
        if count == 0 {
            assert!(matches!(
                transition(&batch, "items", 2, &mut json!({})),
                Some(Transition::Follow {
                    target: "complete",
                    ..
                })
            ));
        } else {
            assert_eq!(next(&batch, 258), "check");
        }
    }
    graph["nodes"][1]["multi_instance"]["notification"]["rules"][0]["condition"]["expression"] =
        json!("$numberOfCompletedInstances = 2");
    let edited = write("ReviewItems",&graph,Some("urn:batch")).unwrap();
    let (_, frozen) = Plan::compile(&edited).unwrap();
    assert_eq!(next(&frozen,4), "check");
    assert_eq!(next(&frozen,6), "handler");
    assert!(transition(&frozen,"verified",8,&mut json!({})).is_none());
    // Reload the edited definition at each completion, including the last
    // iteration where the boundary must take precedence over normal exit.
    for (condition, stop) in [
        ("true()", Some(1)),
        ("$numberOfCompletedInstances = 2", Some(2)),
        ("$numberOfCompletedInstances = 3", Some(3)),
        ("$numberOfCompletedInstances = 4", None),
        ("false()", None),
    ] {
        let definition = xml.replace("false()", condition);
        for iteration in 1..=stop.unwrap_or(3) {
            let (_, restored) = Plan::compile(&definition).unwrap();
            let ordinal = 2 + iteration * 2;
            let mut context = json!({});
            let result = transition(&restored, "verified", ordinal, &mut context);
            assert_eq!(context["loop"]["index"], iteration - 1);
            if stop == Some(iteration) {
                assert!(matches!(result, Some(Transition::Follow { target: "handler", .. })));
                assert_eq!(context["error_code"], "STOP");
                assert!(matches!(
                    transition(&restored, "handler", ordinal + 1, &mut json!({})),
                    Some(Transition::Follow { target: "paused", flow: "stop", .. })
                ));
                assert!(matches!(
                    transition(&restored, "paused", ordinal + 2, &mut json!({})),
                    Some(Transition::Finish { .. })
                ));
                assert!(transition(&restored, "complete", ordinal + 1, &mut json!({})).is_none());
            } else {
                assert!(context.get("error_code").is_none());
                let expected = if iteration == 3 { "complete" } else { "check" };
                assert!(matches!(result, Some(Transition::Follow { target, .. }) if target == expected));
                if iteration == 3 {
                    assert!(matches!(
                        transition(&restored, "complete", ordinal + 1, &mut json!({})),
                        Some(Transition::Finish { .. })
                    ));
                }
            }
        }
    }
    assert!(compile(&edited.replace("errorRef=\"Review\"","errorRef=\"Missing\"")).is_none());
    graph["nodes"][1]["body"]["nodes"][0]["kind"] = json!("task");
    assert!(write("ReviewItems",&graph,None).is_none());
}
