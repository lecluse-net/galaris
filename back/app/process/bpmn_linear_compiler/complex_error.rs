//! Closed, sequential multi-instance subprocess with no body side effects.
//! Only a single matching interrupting Error boundary is executable here.
use super::{BPMN, COORDINATES, DIAGRAM, Element, Value, exact_integer, number, tree, valid_id};
use serde_json::json;

fn element(e: &Element, tag: &str, attrs: &[&str]) -> Option<()> {
    (e.is(BPMN, tag) && e.only(attrs) && e.quiet()).then_some(())
}

fn text<'a>(e: &'a Element, tag: &str) -> Option<&'a str> {
    (e.is(BPMN, tag) && e.only(&[]) && e.leaf()).then_some(e.text.trim())
}

fn flow(e: &Element, source: &Element, target: &Element) -> Option<Value> {
    element(e, "sequenceFlow", &["id", "sourceRef", "targetRef"])?;
    (e.leaf() && e.attr("sourceRef")? == source.id()? && e.attr("targetRef")? == target.id()?)
        .then_some(json!({"id":e.id()?,"source":source.id()?,"target":target.id()?,"condition":null}))
}

fn graph(nodes: Vec<Value>, flows: Vec<Value>) -> Value {
    json!({"schema_version":"galaris.bpmn/v2", "token_semantics":"bpmn", "actors":[],
        "variables":[], "execution_agent_id":null, "nodes":nodes, "flows":flows})
}

// For this profile the predicate depends only on the count after each
// successful completion. It is deterministic even when a run resumes.
pub(in crate::app::process) fn interrupt_at(expression: &str) -> Option<u64> {
    if super::boolean_function(expression, "false") {
        return Some(0);
    }
    if super::boolean_function(expression, "true") {
        return Some(1);
    }
    let rhs = expression.strip_prefix("$numberOfCompletedInstances")?.trim_start().strip_prefix('=')?;
    exact_integer(rhs.trim())
}

pub(super) fn compile(xml: &str) -> Option<Value> {
    let root = tree(xml)?;
    element(&root, "definitions", &["id", "targetNamespace"])?;
    let ns = root.attr("targetNamespace").filter(|s| !s.is_empty())?;
    let [error, declaration, process, diagrams @ ..] = root.items.as_slice() else { return None };
    element(error, "error", &["id", "name", "errorCode"])?;
    let code = error.attr("errorCode").filter(|s| !s.trim().is_empty())?;
    element(declaration, "errorEventDefinition", &["id","errorRef"])?;
    element(process, "process", &["id","isExecutable"])?;
    if !matches!(process.attr("isExecutable"),Some("true"|"1")) || !error.leaf()
        || !declaration.leaf() || declaration.attr("errorRef")? != error.id()? { return None; }
    let [start, activity, boundary, normal, recovered, before, after, handler] = process.items.as_slice() else { return None };
    let [marker, inner, finish, body_flow] = activity.items.as_slice() else { return None };
    let [count, rule] = marker.items.as_slice() else { return None };
    let [condition, event] = rule.items.as_slice() else { return None };
    let [reference] = event.items.as_slice() else { return None };
    let [catch] = boundary.items.as_slice() else { return None };
    element(marker,"multiInstanceLoopCharacteristics",&["isSequential","behavior"])?;
    element(rule,"complexBehaviorDefinition",&["id"])?;
    element(event,"event",&["id"])?;
    element(catch,"errorEventDefinition",&["errorRef"])?;
    if marker.attr("behavior")? != "Complex" || !matches!(marker.attr("isSequential"),Some("true"|"1"))
        || text(reference,"eventDefinitionRef")? != declaration.id()?
        || !catch.leaf() || catch.attr("errorRef")? != error.id()?
        || boundary.attr("attachedToRef")? != activity.id()? { return None; }
    let cardinality = exact_integer(text(count,"loopCardinality")?)?;
    let expression = text(condition,"condition")?;
    interrupt_at(expression)?;
    let mut positions = std::collections::BTreeMap::new();
    if let [diagram] = diagrams {
        let [plane] = diagram.items.as_slice() else { return None };
        if !diagram.is(DIAGRAM,"BPMNDiagram") || !plane.is(DIAGRAM,"BPMNPlane")
            || plane.attr("bpmnElement")? != process.id()? { return None; }
        for shape in &plane.items {
            let [bounds] = shape.items.as_slice() else { return None };
            if !shape.is(DIAGRAM,"BPMNShape") || !bounds.is(COORDINATES,"Bounds")
                || positions.insert(shape.attr("bpmnElement")?, (number(bounds,"x")?, number(bounds,"y")?)).is_some() { return None; }
        }
    } else if !diagrams.is_empty() { return None; }
    let mut node = |item:&Element, tag:&str, kind:&str| {
        let id = item.id()?;
        let attrs: &[&str] = if kind == "error_boundary" { &["id","name","attachedToRef"] } else { &["id","name"] };
        element(item, tag, attrs)?;
        if matches!(kind,"start"|"end") && !item.leaf() { return None; }
        let (x,y) = positions.remove(id).unwrap_or_default();
        Some(json!({"id":id,"kind":kind,"title":item.attr("name").unwrap_or(id),
            "inputs":[],"outputs":[],"body":null,"x":x,"y":y,"config":{}}))
    };
    let mut batch = node(activity,"subProcess","subprocess")?;
    batch["body"] = graph(vec![node(inner,"startEvent","start")?,node(finish,"endEvent","end")?],
        vec![flow(body_flow,inner,finish)?]);
    batch["multi_instance"] = json!({"cardinality":cardinality,"is_sequential":true,
        "notification":{"behavior":"Complex","rules":[{"id":rule.id()?,
        "condition":{"expression":expression},"event_id":event.id()?,
        "definition_ref":{"namespace":ns,"id":declaration.id()?},
        "error":{"reference":{"namespace":ns,"id":error.id()?},"name":error.attr("name"),"code":code}}]}});
    let mut catch = node(boundary,"boundaryEvent","error_boundary")?;
    catch["config"]["error_code"] = json!(code);
    let nodes = vec![node(start,"startEvent","start")?, batch, catch,
        node(normal,"endEvent","end")?,node(recovered,"endEvent","end")?];
    if !positions.is_empty() { return None; }
    let attachment = format!("_attach_{}",boundary.id()?);
    let flows = vec![flow(before,start,activity)?, flow(after,activity,normal)?,
        flow(handler,boundary,recovered)?];
    if flows.iter().any(|f| f["id"] == attachment) { return None; }
    let mut result = graph(nodes, flows);
    result["flows"].as_array_mut()?.push(json!({"id":attachment,"source":activity.id()?,
        "target":boundary.id()?,"condition":null}));
    Some(result)
}

fn escape(value: &Value) -> Option<String> {
    Some(value.as_str()?.replace('&', "&amp;").replace('<', "&lt;")
        .replace('>', "&gt;").replace('"', "&quot;").replace('\n', "&#10;")
        .replace('\r', "&#13;").replace('\t', "&#9;"))
}

// Recompile the serialized definition and compare every semantic field. This
// also rejects extra instructions, bindings or flows that would be lost.
pub(in crate::app::process) fn write(code: &str, graph: &Value, namespace: Option<&str>) -> Option<String> {
    let [start, activity, boundary, normal, recovered] = graph["nodes"].as_array()?.as_slice() else { return None };
    let [inner, finish] = activity["body"]["nodes"].as_array()?.as_slice() else { return None };
    let [before, after, handler, _] = graph["flows"].as_array()?.as_slice() else { return None };
    let body_flow = &activity["body"]["flows"][0];
    let marker = &activity["multi_instance"];
    let rule = &marker["notification"]["rules"][0];
    let error = &rule["error"];
    let ns = error["reference"]["namespace"].as_str()?;
    if namespace.is_some_and(|s| s != ns) || !valid_id(code) { return None; }
    let id = |item: &Value| item["id"].as_str().filter(|id| valid_id(id)).map(str::to_owned);
    let tag = |item: &Value| Some(format!(r#"id="{}" name="{}""#,id(item)?,escape(&item["title"])?));
    let sequence = |item:&Value| Some(format!(r#"<sequenceFlow id="{}" sourceRef="{}" targetRef="{}"/>"#,
        id(item)?, escape(&item["source"])?,escape(&item["target"])?));
    let name = if error["name"].is_null() { String::new() } else { format!(r#" name="{}""#,escape(&error["name"])?) };
    let error_id = id(&error["reference"])?;
    let declaration = id(&rule["definition_ref"])?;
    let mut xml = format!(r#"<definitions xmlns="{BPMN}" xmlns:di="{DIAGRAM}" xmlns:dc="{COORDINATES}" targetNamespace="{}">
        <error id="{error_id}"{name} errorCode="{}"/>
        <errorEventDefinition id="{declaration}" errorRef="{error_id}"/>
        <process id="{code}" isExecutable="true"><startEvent {}/>
        <subProcess {}><multiInstanceLoopCharacteristics isSequential="true" behavior="Complex">
        <loopCardinality>{}</loopCardinality><complexBehaviorDefinition id="{}">
        <condition>{}</condition><event id="{}"><eventDefinitionRef>{declaration}</eventDefinitionRef></event>
        </complexBehaviorDefinition></multiInstanceLoopCharacteristics>
        <startEvent {}/><endEvent {}/>{}</subProcess>
        <boundaryEvent {} attachedToRef="{}"><errorEventDefinition errorRef="{error_id}"/></boundaryEvent>
        <endEvent {}/><endEvent {}/>{}{}{}</process>"#,
        escape(&error["reference"]["namespace"])?,escape(&error["code"])?,tag(start)?,tag(activity)?,
        marker["cardinality"].as_u64()?,id(rule)?,escape(&rule["condition"]["expression"])?,
        escape(&rule["event_id"])?,tag(inner)?,tag(finish)?,sequence(body_flow)?,tag(boundary)?,id(activity)?,
        tag(normal)?,tag(recovered)?,sequence(before)?,sequence(after)?,sequence(handler)?);
    let mut normalized = graph.clone();
    let mut shapes = String::new();
    for (i,key) in ["/nodes/0","/nodes/1","/nodes/2","/nodes/3","/nodes/4",
        "/nodes/1/body/nodes/0","/nodes/1/body/nodes/1"].iter().enumerate() {
        let n = normalized.pointer_mut(key)?;
        let (x,y) = (n["x"].as_f64()?, n["y"].as_f64()?);
        n["x"] = json!(x);
        n["y"] = json!(y);
        shapes.push_str(&format!(r#"<di:BPMNShape id="_shape{i}" bpmnElement="{}"><dc:Bounds x="{x}" y="{y}" width="160" height="70"/></di:BPMNShape>"#,id(n)?));
    }
    xml.push_str(&format!(r#"<di:BPMNDiagram id="_diagram"><di:BPMNPlane id="_plane" bpmnElement="{code}">{shapes}</di:BPMNPlane></di:BPMNDiagram></definitions>"#));
    (compile(&xml)? == normalized).then_some(xml)
}

// The worker holds the run lock and advances a single durable frontier.
// Work out the next step from the persisted ordinal, including after a
// restart. A body can contain only a start, an unconditional flow and an end.
pub(in crate::app::process) fn transition<'a>(
    graph: &'a Value,
    current: &str,
    order: i64,
    context: &mut Value,
) -> Option<super::super::execution_plan::Transition<'a>> {
    use super::super::execution_plan::Transition;
    let [start, activity, boundary, normal, recovered] = graph["nodes"].as_array()?.as_slice() else { return None };
    let [inner, finish] = activity["body"]["nodes"].as_array()?.as_slice() else { return None };
    let [before, after, handler, attachment] = graph["flows"].as_array()?.as_slice() else { return None };
    let body_flow = &activity["body"]["flows"][0];
    let marker = &activity["multi_instance"];
    let rule = &marker["notification"]["rules"][0];
    let count = marker["cardinality"].as_u64()?;
    let limit = interrupt_at(rule["condition"]["expression"].as_str()?)?;
    let interrupted = (1..=count).contains(&limit);
    let completed = if interrupted { limit } else { count };
    // The cardinality can be larger than half of u64::MAX. Compute only
    // the requested transition, without expanding the whole sequence.
    let order = u128::try_from(order).ok()?;
    let last = 2 + u128::from(completed) * 2;
    let (expected, target, link) = if order == 1 {
        (start, activity, before)
    } else if order == 2 && count == 0 {
        (activity, normal, after)
    } else if order == 2 {
        (activity, inner, activity)
    } else if (3..=last).contains(&order) {
        context["body_path"] = json!([activity["id"]]);
        context["multi_instance_child"] = json!(true);
        context["loop"] = json!({"index":(order - 3) / 2});
        if order % 2 == 1 {
            (inner, finish, body_flow)
        } else if order < last {
            (finish, inner, activity)
        } else if interrupted {
            context["error_code"] = rule["error"]["code"].clone();
            (finish, boundary, attachment)
        } else {
            (finish, normal, after)
        }
    } else if interrupted && order == last + 1 {
        (boundary, recovered, handler)
    } else {
        let end = if interrupted { recovered } else { normal };
        return (order == last + 1 + u128::from(interrupted) && end["id"] == current)
            .then_some(Transition::Finish { values: Default::default(), names: &[] });
    };
    (expected["id"] == current).then_some(Transition::Follow {
        target:target["id"].as_str()?, flow:link["id"].as_str()?, decision:None,
    })
}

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
