//! Closed, standalone XML only. Graph submissions are compiled twice,
//! once as typed input and once from the exact bytes that will be saved.
use super::*;

pub(in crate::app::process) fn valid_code(code: &str) -> bool {
    valid_id(code)
}
pub(in crate::app::process) fn inspect(xml: &str) -> Option<Value> {
    let root = tree(xml)?;
    let namespace = root.attr("targetNamespace").filter(|s| !s.is_empty())?;
    let mut processes = root.items.iter().filter(|e| e.is(BPMN, "process"));
    let process = processes.next()?;
    if processes.next().is_some() || !matches!(process.attr("isExecutable"), Some("true" | "1")) {
        return None;
    }
    let mut read = validate(&json!({"xml":xml}))?;
    if read["graph"]["execution_agent_id"] != Value::Null
        || read["graph"]["nodes"].as_array()?.iter().any(|node| {
            !matches!(
                node["kind"].as_str(),
                Some(
                    "start"
                        | "end"
                        | "subprocess"
                        | "error_boundary"
                        | "event_none"
                        | "task"
                        | "call"
                        | "event_wait"
                        | "timer"
                        | "human_task"
                        | "tool_call"
                        | "rest"
                        | "python"
                        | "code"
                        | "parallel"
                        | "if"
                        | "for"
                        | "while"
                        | "foreach"
                )
            )
        })
    {
        return None;
    }
    read.as_object_mut()?.remove("valid");
    read["xml"] = json!(xml);
    read["target_namespace"] = json!(namespace);
    read["declared_executable"] = json!(true);
    read["signal_definitions"] = json!([]);
    Some(read)
}
pub(in crate::app::process) fn prepare(code: &str, args: &Value) -> Option<String> {
    prepare_in_namespace(code, args, None)
}

pub(in crate::app::process) fn prepare_in_namespace(
    code: &str,
    args: &Value,
    namespace: Option<&str>,
) -> Option<String> {
    if args["graph"].is_null() == args["xml"].is_null() {
        return None;
    }
    if let Some(xml) = args["xml"].as_str() {
        if !args["process_ref"].is_null() {
            validate(args)?;
        }
        inspect(xml)?;
        return Some(xml.into());
    }
    if !args["process_ref"].is_null() {
        return None;
    }
    if !valid_code(code) {
        return None;
    }
    if let Some(xml) = timer_cycle::write(code, &args["graph"], namespace)
        .or_else(|| complex_error::write(code, &args["graph"], namespace))
    {
        return Some(xml);
    }
    let original = validate(args)?;
    let graph = &original["graph"];
    let settings = settings(graph)?;
    let namespace = escape(namespace.unwrap_or(GALARIS));
    let mut shapes = String::new();
    let mut messages = String::new();
    let mut body = String::new();
    write_scope(graph, &mut body, &mut shapes, &mut messages, "")?;
    let mut xml = format!(
        r#"<definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" xmlns:di="{DIAGRAM}" xmlns:dc="{COORDINATES}" xmlns:wp="{WAYPOINT}" targetNamespace="{namespace}">{messages}<process id="{code}" isExecutable="true"><extensionElements><g:workflow>{settings}</g:workflow></extensionElements>{body}</process>"#
    );
    if !shapes.is_empty() {
        xml.push_str(&format!(r#"<di:BPMNDiagram id="_diagram"><di:BPMNPlane id="_plane" bpmnElement="{code}">{shapes}</di:BPMNPlane></di:BPMNDiagram>"#));
    }
    xml.push_str("</definitions>");
    (inspect(&xml)?["graph"] == *graph).then_some(xml)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\n', "&#10;")
        .replace('\r', "&#13;")
        .replace('\t', "&#9;")
}
fn settings(graph: &Value) -> Option<String> {
    let mut settings = graph.as_object()?.clone();
    settings.remove("nodes")?;
    settings.remove("flows")?;
    Some(escape(&Value::Object(settings).to_string()))
}

fn write_scope(
    graph: &Value,
    xml: &mut String,
    shapes: &mut String,
    messages: &mut String,
    prefix: &str,
) -> Option<()> {
    let nodes = &graph["nodes"];
    let flows = &graph["flows"];
    for (index, node) in nodes.as_array()?.iter().enumerate() {
        let tag = match node["kind"].as_str()? {
            "start" => "startEvent",
            "end" => "endEvent",
            "task" => "task",
            "call" => "callActivity",
            "event_wait" | "timer" => "intermediateCatchEvent",
            "tool_call" | "rest" => "serviceTask",
            "human_task" => "userTask",
            "python" | "code" => "scriptTask",
            "event_none" => "intermediateThrowEvent",
            "parallel" => "parallelGateway",
            "if" | "foreach" => "exclusiveGateway",
            "for" | "while" => "subProcess",
            _ => return None,
        };
        let id = node["id"].as_str()?;
        let title = escape(node["title"].as_str()?);
        let variables =
            escape(&json!({"inputs":node["inputs"],"outputs":node["outputs"]}).to_string());
        let config =
            escape(&activity_config(node["kind"].as_str()?, node["config"].clone())?.to_string());
        xml.push_str(&format!(r#"<{tag} id="{id}" name="{title}"><extensionElements><g:variables>{variables}</g:variables><g:config>{config}</g:config>"#));
        if node["body"].is_object() {
            let nested = &node["body"];
            let configuration = settings(nested)?;
            xml.push_str(&format!(
                "<g:workflow>{configuration}</g:workflow></extensionElements>"
            ));
            write_scope(nested, xml, shapes, messages, &format!("{prefix}{index}_"))?;
        } else {
            xml.push_str("</extensionElements>");
        }
        if node["kind"] == "event_wait" {
            let reference = format!("_message_{prefix}{index}");
            let name = escape(node["config"]["event_name"].as_str()?);
            messages.push_str(&format!(r#"<message id="{reference}" name="{name}"/>"#));
            xml.push_str(&format!(
                r#"<messageEventDefinition messageRef="{reference}"/>"#
            ));
        } else if node["kind"] == "timer" {
            let (key, literal) = timers::expression(&node["config"])?;
            xml.push_str(&format!(
                "<timerEventDefinition><{key}>{}</{key}></timerEventDefinition>",
                escape(&literal)
            ));
        }
        xml.push_str(&format!("</{tag}>"));
        let (x, y) = (node["x"].as_f64()?, node["y"].as_f64()?);
        let width = node["diagram_width"].as_f64().unwrap_or(160.0);
        if x != 0.0 || y != 0.0 || width != 160.0 {
            shapes.push_str(&format!(r#"<di:BPMNShape id="_shape{prefix}{index}" bpmnElement="{id}"><dc:Bounds x="{x}" y="{y}" width="{width}" height="70"/></di:BPMNShape>"#));
        }
    }
    for (index, flow) in flows.as_array()?.iter().enumerate() {
        let id = flow["id"].as_str()?;
        let from = flow["source"].as_str()?;
        let to = flow["target"].as_str()?;
        if let Some(points) = flow["waypoints"].as_array() {
            shapes.push_str(&format!(
                r#"<di:BPMNEdge id="_edge{prefix}{index}" bpmnElement="{id}">"#
            ));
            for point in points {
                let (x, y) = (point["x"].as_f64()?, point["y"].as_f64()?);
                shapes.push_str(&format!(r#"<wp:waypoint x="{x}" y="{y}"/>"#));
            }
            shapes.push_str("</di:BPMNEdge>");
        }
        let body = if let Some(branch) = flow["foreach_branch"].as_str() {
            format!(
                "<extensionElements><g:foreachBranch>{branch}</g:foreachBranch></extensionElements>"
            )
        } else if let Some(pause) = flow.get("loop_return") {
            format!(
                "<extensionElements><g:loopReturn>{}</g:loopReturn></extensionElements>",
                escape(&pause.to_string())
            )
        } else {
            flow["condition"]
                .as_str()
                .map(|s| format!("<conditionExpression>{}</conditionExpression>", escape(s)))
                .unwrap_or_default()
        };
        xml.push_str(&format!(
            r#"<sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}">{body}</sequenceFlow>"#
        ));
    }
    Some(())
}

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
        json!({"process_code":"child","input_mapping":{"$expr":"data"}}),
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
    let xml = prepare("review", &args).unwrap();
    let (plan, _) = Plan::compile(&xml).unwrap();
    assert_eq!(plan.human_assignee("draft"), Some(9));
}
