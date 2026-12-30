//! Closed, standalone XML only. Graph submissions are compiled twice,
//! once as typed input and once from the exact bytes that will be saved.
use super::*;

pub(in crate::app::process) fn valid_code(code: &str) -> bool {
    valid_id(code)
}
pub(in crate::app::process) fn inspect(xml: &str) -> Option<Value> {
    let document = roxmltree::Document::parse(xml).ok()?;
    let root = document.root_element();
    let namespace = root
        .attribute("targetNamespace")
        .filter(|s| !s.is_empty())?;
    let process = selected_process(root)?;
    if !matches!(process.attribute("isExecutable"), Some("true" | "1")) {
        return None;
    }
    let mut read = validate(&json!({"xml":xml}))?;
    read.as_object_mut()?.remove("valid");
    read["xml"] = json!(xml);
    read["target_namespace"] = json!(namespace);
    read["declared_executable"] = json!(true);
    read["signal_definitions"] = json!([]);
    Some(read)
}
#[cfg(test)]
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
        let xml = select_xml(xml, args["process_ref"].as_str())?;
        inspect(&xml)?;
        return Some(xml);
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
include!("../../tests/bpmn_linear_compiler/validation/authoring/cases.rs");
