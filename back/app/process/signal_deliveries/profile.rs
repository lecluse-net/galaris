//! Closed BPMN signal profile. Preserve the original XML and its namespace
//! bindings when editing the interruption mode of an existing subscription.
use roxmltree::Node;
use serde_json::{Value, json};

const MODEL: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";

fn id(node: Node<'_, '_>) -> Option<String> {
    let value = node.attribute("id")?;
    super::run_events::identifier(value, true).then(|| value.to_owned())
}

fn scope(
    parent: Node<'_, '_>,
    signals: &std::collections::BTreeMap<String, Value>,
    nested: bool,
) -> Option<Value> {
    let mut nodes = Vec::new();
    let mut flows = Vec::new();
    for element in parent.children().filter(Node::is_element) {
        if element.tag_name().namespace() != Some(MODEL) {
            return None;
        }
        let key = id(element)?;
        let children: Vec<_> = element.children().filter(Node::is_element).collect();
        let tag = element.tag_name().name();
        if tag == "sequenceFlow" && children.is_empty() {
            flows.push(json!({"id":key,"source":element.attribute("sourceRef")?,
                "target":element.attribute("targetRef")?,"condition":null}));
            continue;
        }
        let mut node = json!({"id":key,"title":element.attribute("name").unwrap_or(&key),
            "x":310+nodes.len()*195,"y":100,"body":null,"inputs":[],"outputs":[],"config":{}});
        let kind = match (tag, children.as_slice()) {
            ("startEvent", []) => "start",
            ("endEvent", []) => "end",
            ("subProcess", _) if !nested => {
                node["body"] = scope(element, signals, true)?;
                if matches!(element.attribute("triggeredByEvent"), Some("true" | "1")) {
                    node["event_subprocess"] = json!(true);
                }
                "subprocess"
            }
            ("intermediateCatchEvent", [timer])
                if timer.has_tag_name((MODEL, "timerEventDefinition")) =>
            {
                let mut fields = timer.children().filter(Node::is_element);
                let duration = fields.next()?;
                if fields.next().is_some() || !duration.has_tag_name((MODEL, "timeDuration")) {
                    return None;
                }
                let text = duration.text()?.trim();
                node["config"] = json!({"time_duration":text});
                super::super::bpmn_linear_compiler::timers::expression(&node["config"])?;
                "timer"
            }
            (_, [event]) if event.has_tag_name((MODEL, "signalEventDefinition")) => {
                let reference = event.attribute("signalRef")?;
                let (prefix, local) = reference
                    .split_once(':')
                    .map_or((None, reference), |(p, name)| (Some(p), name));
                let signal = signals.get(local)?;
                if prefix.is_some()
                    && event.lookup_namespace_uri(prefix)? != signal["reference"]["namespace"]
                    || event.children().any(|e| e.is_element())
                {
                    return None;
                }
                node["signal"] = signal.clone();
                match tag {
                    "intermediateCatchEvent" => "signal_catch",
                    "endEvent" => {
                        node["end_event"] = json!("signal");
                        "end"
                    }
                    "boundaryEvent" => {
                        node["cancel_activity"] = json!(!matches!(
                            element.attribute("cancelActivity"),
                            Some("0" | "false")
                        ));
                        flows.push(json!({"id":format!("attach_{key}"),"source":element.attribute("attachedToRef")?,
                            "target":key,"condition":null}));
                        "signal_boundary"
                    }
                    "startEvent" if nested => {
                        node["start_event"] = json!("signal");
                        node["start_interrupting"] = json!(!matches!(
                            element.attribute("isInterrupting"),
                            Some("0" | "false")
                        ));
                        "start"
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        node["kind"] = json!(kind);
        nodes.push(node);
    }
    Some(
        json!({"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
        "variables":[],"actors":[],"execution_agent_id":null,"nodes":nodes,"flows":flows}),
    )
}

fn seconds(text: &str) -> Option<u64> {
    let value = text.strip_prefix("PT")?;
    let unit = match value.as_bytes().last()? {
        b'S' => 1,
        b'M' => 60,
        b'H' => 3600,
        _ => return None,
    };
    value[..value.len() - 1]
        .parse::<u64>()
        .ok()?
        .checked_mul(unit)

}

fn read(xml: &str) -> Option<Value> {
    if !xml.contains("signalEventDefinition") {
        return None;
    }
    let doc = roxmltree::Document::parse(xml).ok()?;
    let root = doc.root_element();
    let ns = root.attribute("targetNamespace")?;
    if !root.has_tag_name((MODEL, "definitions")) || ns.is_empty() {
        return None;
    }
    let mut signals = std::collections::BTreeMap::new();
    let mut declarations = Vec::new();
    let mut process = None;
    for element in root.children().filter(Node::is_element) {
        if element.has_tag_name((MODEL, "signal"))
            && !element.has_attribute("structureRef")
            && !element.children().any(|n| n.is_element())
        {
            let key = id(element)?;
            let signal =
                json!({"reference":{"id":key,"namespace":ns},"name":element.attribute("name")});
            if signals.insert(key, signal.clone()).is_some() {
                return None;
            }
            declarations.push(signal);
        } else if element.has_tag_name((MODEL, "process"))
            && matches!(element.attribute("isExecutable"), Some("true" | "1"))
            && process.is_none()
        {
            process = Some(element);
        } else if !element.has_tag_name((MODEL, "documentation"))
            && element.tag_name().namespace() != Some("http://www.omg.org/spec/BPMN/20100524/DI")
        {
            return None;
        }
    }
    Some(
        json!({"graph":scope(process?,&signals,false)?,"signal_definitions":declarations,"xml":xml,
        "diagnostics":[],"declared_executable":true,"target_namespace":ns}),
    )
}

fn unique<'a>(graph: &'a Value, kind: &str) -> Option<&'a Value> {
    let mut items = graph["nodes"]
        .as_array()?
        .iter()
        .filter(|n| n["kind"] == kind);
    let node = items.next()?;
    items.next().is_none().then_some(node)
}

fn edge<'a>(graph: &'a Value, from: &Value) -> Option<(&'a Value, &'a Value)> {
    let flow = graph["flows"].as_array()?.iter().find(|f| {
        f["source"] == from["id"]
            && !graph["nodes"].as_array().is_some_and(|ns| {
                ns.iter()
                    .any(|n| n["kind"] == "signal_boundary" && n["id"] == f["target"])
            })
    })?;
    let node = graph["nodes"]
        .as_array()?
        .iter()
        .find(|n| n["id"] == flow["target"])?;
    Some((flow, node))
}

// A linear series of timer waits and signal catches can be compiled
// one occurrence at a time, independently of the length of the path.
fn chain(graph: &Value) -> Option<Value> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut list = BTreeMap::new();
    let mut flows = BTreeMap::new();
    for node in graph["nodes"].as_array()? {
        if list.insert(node["id"].as_str()?, node).is_some() {
            return None;
        }
    }
    for flow in graph["flows"].as_array()? {
        if flows.insert(flow["source"].as_str()?, flow).is_some() {
            return None;
        }
    }
    let mut id = unique(graph, "start")?["id"].as_str()?;
    let mut seen = BTreeSet::new();
    let mut path = Vec::new();
    let mut edges = Vec::new();
    loop {
        if !seen.insert(id) {
            return None;
        }
        let mut node = (*list.get(id)?).clone();
        let kind = node["kind"].as_str()?.to_owned();
        match kind.as_str() {
            "start" if path.is_empty() => (),
            "signal_catch" => {
                node["kind"] = json!("event_wait");
                node["config"] = json!({"signal_ref":node["signal"]["reference"]});
            }
            "timer" => (),
            "end" => {
                if node["end_event"] == "signal" {
                    node["config"] = json!({"emit_signal":node["signal"]["reference"]});
                }
            }
            _ => return None,
        }
        for key in ["signal", "end_event", "body"] {
            node.as_object_mut()?.remove(key);
        }
        path.push(node);
        if kind == "end" {
            break;
        }
        let flow = flows.get(id)?;
        id = flow["target"].as_str()?;
        let mut normalized = (*flow).clone();
        normalized["loop_return"] = json!(false);
        edges.push(normalized);
    }
    if seen.len() != list.len() || flows.len() != edges.len() {
        return None;
    }
    Some(
        json!({"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn","nodes":path,"flows":edges}),
    )
}

// This scoped handler has a timer and a side-effect-free branch.
fn lower(model: &Value) -> Option<Value> {
    let graph = &model["graph"];
    if !graph["nodes"]
        .as_array()?
        .iter()
        .any(|n| n["kind"] == "subprocess")
    {
        return chain(graph);
    }
    let start = unique(graph, "start")?;
    let (arm, first) = edge(graph, start)?;
    let size = (
        graph["nodes"].as_array()?.len(),
        graph["flows"].as_array()?.len(),
    );
    let mut nodes = vec![start.clone()];
    let mut flows = vec![arm.clone()];
    let end;
    match (first["kind"].as_str()?, size) {
        ("timer", (4, 2)) | ("subprocess", (5, 4)) => {
            let (finish, last) = edge(graph, first)?;
            if last["kind"] != "end" || !last["signal"].is_null() {
                return None;
            }
            let sub = unique(graph, "subprocess")?;
            let body = &sub["body"];
            let (timer, handler, branch, handled, interrupt) = if first["kind"] == "timer" {
                if sub["event_subprocess"] != true
                    || body["nodes"].as_array()?.len() != 2
                    || body["flows"].as_array()?.len() != 1
                {
                    return None;
                }
                let catch = unique(body, "start")?;
                if catch["start_event"] != "signal" {
                    return None;
                }
                let (branch, handled) = edge(body, catch)?;
                (first, catch, branch, handled, &catch["start_interrupting"])
            } else {
                if sub["event_subprocess"] == true
                    || body["nodes"].as_array()?.len() != 3
                    || body["flows"].as_array()?.len() != 2
                {
                    return None;
                }
                let begin = unique(body, "start")?;
                let (_, timer) = edge(body, begin)?;
                let (_, done) = edge(body, timer)?;
                if begin["start_event"].is_string()
                    || timer["kind"] != "timer"
                    || done["kind"] != "end"
                    || done["signal"].is_object()
                {
                    return None;
                }
                let catch = unique(graph, "signal_boundary")?;
                if !graph["flows"]
                    .as_array()?
                    .iter()
                    .any(|f| f["source"] == sub["id"] && f["target"] == catch["id"])
                {
                    return None;
                }
                let (branch, handled) = edge(graph, catch)?;
                (timer, catch, branch, handled, &catch["cancel_activity"])
            };
            if handled["kind"] != "end"
                || !handled["signal"].is_null()
                || handled["id"] == last["id"]
            {
                return None;
            }
            let reference = &handler["signal"]["reference"];
            let mut wait = timer.clone();
            wait["kind"] = json!("event_wait");
            wait["config"] = json!({"signal_ref":reference,"interrupt":{"seconds":seconds(timer["config"]["time_duration"].as_str()?),
                "duration":timer["config"],"interrupting":interrupt,
                "handler":handler["id"],"target":handled["id"],"flow":branch["id"]}});
            flows[0]["target"] = timer["id"].clone();
            let mut finish = finish.clone();
            finish["source"] = timer["id"].clone();
            nodes.push(wait);
            flows.push(finish);
            end = last.clone();
        }
        _ => return None,
    }
    nodes.push(end);
    for node in &mut nodes {
        let map = node.as_object_mut()?;
        for key in ["signal", "end_event", "body"] {
            map.remove(key);
        }
    }
    for flow in &mut flows {
        flow["loop_return"] = json!(false);
    }
    Some(
        json!({"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn","nodes":nodes,"flows":flows}),
    )
}

pub(in crate::app::process) fn execution(xml: &str) -> Option<Value> {
    lower(&read(xml)?)
}

pub(in crate::app::process) fn model(xml: &str) -> Option<Value> {
    let model = read(xml)?;
    lower(&model)?;
    Some(model)
}

// Only a switch edit can be represented without re-creating the imported XML.
// Recompile after changing the attribute and compare the entire graph, so
// simultaneous changes cannot be silently discarded.
pub(in crate::app::process) fn edit(xml: &str, draft: &Value) -> Option<String> {
    let original = model(xml)?;
    let doc = roxmltree::Document::parse(xml).ok()?;
    for (field, attr) in [
        ("cancel_activity", "cancelActivity"),
        ("start_interrupting", "isInterrupting"),
    ] {
        let graph = &original["graph"];
        let scope = if field == "cancel_activity" {
            graph
        } else {
            &unique(graph, "subprocess")?["body"]
        };
        let Some(node) = scope["nodes"]
            .as_array()?
            .iter()
            .find(|n| n[field].is_boolean())
        else {
            continue;
        };
        let key = node["id"].as_str()?;
        let source = doc.descendants().find(|e| e.attribute("id") == Some(key))?;
        let mut updated = xml.to_owned();
        let value = if node[field] == true { "false" } else { "true" };
        if let Some(attribute) = source.attribute_node(attr) {
            updated.replace_range(attribute.range(), &format!("{attr}=\"{value}\""));
        } else {
            let from = source.range().start;
            let at = from + xml[from..].find([' ', '\t', '\n', '\r', '>'])?;
            updated.insert_str(at, &format!(" {attr}=\"{value}\""));
        }
        if model(&updated)?["graph"] == *draft {
            return Some(updated);
        }
    }
    (original["graph"] == *draft).then(|| xml.to_owned())
}

pub(in crate::app::process) async fn emit(
    db: &mut sqlx::PgConnection,
    occurrence: uuid::Uuid,
    reference: &Value,
) -> Result<(), sqlx::Error> {
    // Pin the exact waiting occurrence in the sender's commit. Delivery
    // rechecks the launcher, requester and owners under the recipient lock.
    sqlx::query(
        "INSERT INTO public.process_signal_deliveries
        (id,source_occurrence_id,target_occurrence_id,target_node_key,reference,emitted_at)
        SELECT gen_random_uuid(),$1,n.id,n.node_key,$2,statement_timestamp()
        FROM public.process_node_runs sender
        JOIN public.process_runs source ON source.id=sender.run_id
        JOIN public.process_runs target ON target.launcher_agent_id=source.launcher_agent_id
          AND target.requester_user_id=source.requester_user_id
          AND target.status='running' AND target.engine_code='galaris' AND target.deleted_at IS NULL
        JOIN public.process_node_runs n ON n.run_id=target.id AND n.status='waiting'
        WHERE sender.id=$1 AND n.context#>'{pending_waits,0,signal_ref}'=$2
          AND NOT n.context ? 'wake_receipt'
        ON CONFLICT DO NOTHING",
    )
    .bind(occurrence)
    .bind(reference)
    .execute(db)
    .await?;
    Ok(())
}
