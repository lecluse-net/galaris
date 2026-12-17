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
                Some("start" | "end" | "event_none" | "task" | "human_task" | "python" | "code" | "parallel" | "if")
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
    let original = validate(args)?;
    let graph = &original["graph"];
    let mut settings = graph.as_object()?.clone();
    let nodes = settings.remove("nodes")?;
    let flows = settings.remove("flows")?;
    let escape = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\n', "&#10;")
            .replace('\r', "&#13;")
            .replace('\t', "&#9;")
    };
    let settings = escape(&Value::Object(settings).to_string());
    let namespace = escape(namespace.unwrap_or(GALARIS));
    let mut xml = format!(
        r#"<definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" xmlns:di="{DIAGRAM}" xmlns:dc="{COORDINATES}" targetNamespace="{namespace}"><process id="{code}" isExecutable="true"><extensionElements><g:workflow>{settings}</g:workflow></extensionElements>"#
    );
    let mut shapes = String::new();
    for (index, node) in nodes.as_array()?.iter().enumerate() {
        let tag = match node["kind"].as_str()? {
            "start" => "startEvent",
            "end" => "endEvent",
            "task" => "task",
            "human_task" => "userTask",
            "python" | "code" => "scriptTask",
            "event_none" => "intermediateThrowEvent",
            "parallel" => "parallelGateway",
            "if" => "exclusiveGateway",
            _ => return None,
        };
        let id = node["id"].as_str()?;
        let title = escape(node["title"].as_str()?);
        let variables =
            escape(&json!({"inputs":node["inputs"],"outputs":node["outputs"]}).to_string());
        let config = escape(&activity_config(node["kind"].as_str()?, node["config"].clone())?.to_string());
        xml.push_str(&format!(r#"<{tag} id="{id}" name="{title}"><extensionElements><g:variables>{variables}</g:variables><g:config>{config}</g:config></extensionElements></{tag}>"#));
        let (x, y) = (node["x"].as_f64()?, node["y"].as_f64()?);
        if x != 0.0 || y != 0.0 {
            shapes.push_str(&format!(r#"<di:BPMNShape id="_shape{index}" bpmnElement="{id}"><dc:Bounds x="{x}" y="{y}" width="160" height="70"/></di:BPMNShape>"#));
        }
    }
    for flow in flows.as_array()? {
        let id = flow["id"].as_str()?;
        let from = flow["source"].as_str()?;
        let to = flow["target"].as_str()?;
        let body = flow["condition"]
            .as_str()
            .map(|s| format!("<conditionExpression>{}</conditionExpression>", escape(s)))
            .unwrap_or_default();
        xml.push_str(&format!(
            r#"<sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}">{body}</sequenceFlow>"#
        ));
    }
    xml.push_str("</process>");
    if !shapes.is_empty() {
        xml.push_str(&format!(r#"<di:BPMNDiagram id="_diagram"><di:BPMNPlane id="_plane" bpmnElement="{code}">{shapes}</di:BPMNPlane></di:BPMNDiagram>"#));
    }
    xml.push_str("</definitions>");
    (inspect(&xml)?["graph"] == *graph).then_some(xml)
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
