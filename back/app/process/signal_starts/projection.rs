//! Select one launch path without changing the saved BPMN package. The
//! worker runs the reachable projection. The original XML, selected event
//! and typed payload remain part of the immutable launch snapshot.
use super::{Error, Value};
use crate::app::process::bpmn_linear_compiler::{compile_for_execution, selected_process};
use roxmltree::{Document, Node};
use serde_json::{Map, json};
use std::collections::{BTreeMap, BTreeSet};

const BPMN: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";

fn tagged(node: Node<'_, '_>, name: &str) -> bool {
    node.has_tag_name((BPMN, name))
}

fn local<'a>(node: Node<'_, '_>, value: &'a str, namespace: &str) -> Option<&'a str> {
    match value.trim().split_once(':') {
        Some((prefix, id)) => {
            (node.lookup_namespace_uri(Some(prefix)) == Some(namespace)).then_some(id)
        }
        None => Some(value.trim()),
    }
}

fn trigger(node: Node<'_, '_>) -> bool {
    node.tag_name().namespace() == Some(BPMN)
        && (node.tag_name().name().ends_with("EventDefinition")
            || tagged(node, "eventDefinitionRef"))
}

fn matches_event(root: Node<'_, '_>, node: Node<'_, '_>, event: &Value) -> Option<bool> {
    let namespace = root.attribute("targetNamespace")?;
    let definition = if tagged(node, "eventDefinitionRef") {
        let id = local(node, node.text()?, namespace)?;
        root.children().find(|n| n.attribute("id") == Some(id))?
    } else {
        node
    };
    if event["kind"] == "timer" && event["at"].is_string() {
        return Some(tagged(definition, "timerEventDefinition"));
    }
    let event = event.get("event").unwrap_or(event);
    let (kind, attribute, reference) = if event["signal_ref"].is_object() {
        ("signal", "signalRef", &event["signal_ref"])
    } else {
        ("message", "messageRef", &event["message_ref"])
    };
    if !tagged(definition, &format!("{kind}EventDefinition"))
        && !(kind == "message" && tagged(definition, "receiveTask"))
    {
        return Some(false);
    }
    let id = reference["id"].as_str()?;
    let ns = reference["namespace"].as_str()?;
    let declared = if ns == namespace {
        root.children()
            .any(|n| tagged(n, kind) && n.attribute("id") == Some(id))
    } else {
        root.children()
            .any(|n| tagged(n, "import") && n.attribute("namespace") == Some(ns))
    };
    let raw = definition.attribute(attribute)?;
    Some(
        declared
            && local(definition, raw, ns) == Some(id)
            && (namespace == ns || raw.contains(':')),
    )
}

pub(in crate::app::process) struct Selection {
    pub xml: String,
    pub supplied: Map<String, Value>,
}

impl Selection {
    pub(in crate::app::process) fn graph(&self) -> Option<Value> {
        let mut graph = compile_for_execution(&self.xml)?;
        if !self.supplied.is_empty() {
            let start = graph["nodes"]
                .as_array_mut()?
                .iter_mut()
                .find(|node| node["kind"] == "start")?;
            if !start["inputs"].is_array() {
                start["inputs"] = json!([]);
            }
            let inputs = start["inputs"].as_array_mut()?;
            for key in self.supplied.keys() {
                if !inputs.iter().any(|n| n == key) {
                    inputs.push(json!(key));
                }
            }
        }
        Some(graph)
    }
}

/// Match typed output associations to their declared variables. Unbound
/// payloads stay on the event, never injected under a guessed variable name.
fn bindings(entry: Node<'_, '_>, events: &[&Value]) -> Result<Map<String, Value>, Error> {
    let mut supplied = Map::new();
    let process = entry.parent_element().ok_or(Error::Unsupported)?;
    let ports: Vec<_> = entry
        .descendants()
        .filter(|n| tagged(*n, "dataOutput"))
        .filter_map(|n| n.attribute("id"))
        .collect();
    for link in entry
        .children()
        .filter(|n| tagged(*n, "dataOutputAssociation"))
    {
        if link
            .children()
            .any(|n| tagged(n, "transformation") || tagged(n, "assignment"))
        {
            return Err(Error::Unsupported);
        }
        let target = link
            .children()
            .find(|n| tagged(*n, "targetRef"))
            .and_then(|n| n.text())
            .map(str::trim)
            .ok_or(Error::Unsupported)?;
        let name = process
            .children()
            .find(|n| tagged(*n, "property") && n.attribute("id") == Some(target))
            .and_then(|n| n.attribute("name"))
            .unwrap_or(target);
        let source = link
            .children()
            .find(|n| tagged(*n, "sourceRef"))
            .and_then(|n| n.text())
            .map(str::trim);
        let index = if events.len() == 1 {
            0
        } else {
            ports
                .iter()
                .position(|p| Some(*p) == source)
                .ok_or(Error::Unsupported)?
        };
        let event = events.get(index).ok_or(Error::Unsupported)?;
        let payload = &event.get("event").unwrap_or(event)["payload"];
        if payload.is_null()
            || supplied
                .insert(name.to_owned(), payload.clone())
                .is_some_and(|v| v != *payload)
        {
            return Err(Error::Unavailable);
        }
    }
    Ok(supplied)
}

pub(in crate::app::process) fn select(
    xml: &str,
    requested: Option<&str>,
    context: &Value,
) -> Result<Selection, Error> {
    let doc = Document::parse(xml).map_err(|_| Error::Unsupported)?;
    let root = doc.root_element();
    let process = selected_process(root).ok_or(Error::Unavailable)?;
    let mut events: Vec<&Value> = ["start_signal", "start_message"]
        .into_iter()
        .filter_map(|field| context.get(field).filter(|v| !v.is_null()))
        .collect();
    if let Some(receipts) = context["parallel_start_receipts"].as_array() {
        events.extend(receipts);
    }
    let starts = process.children().filter(|n| {
        tagged(*n, "startEvent")
            || tagged(*n, "receiveTask") && matches!(n.attribute("instantiate"), Some("1" | "true"))
    });
    let mut candidates = starts.clone().filter(|n| {
        requested.is_none_or(|id| n.attribute("id") == Some(id))
            && (!events.is_empty() || (!tagged(*n, "receiveTask") && !n.children().any(trigger)))
    });
    let original = || Selection {
        xml: xml.to_owned(),
        supplied: Map::new(),
    };
    let Some(entry) = candidates.next() else {
        if requested.is_none() && events.is_empty() && starts.clone().next().is_none() {
            return Ok(original());
        }
        return Err(Error::Unavailable);
    };
    if candidates.next().is_some() {
        return Err(Error::Unavailable);
    }
    if events.is_empty() && starts.clone().count() == 1 {
        return Ok(original());
    }
    let start = entry.attribute("id").ok_or(Error::Unsupported)?;
    let mut triggers: Vec<_> = entry.children().filter(|n| trigger(*n)).collect();
    if tagged(entry, "receiveTask") {
        triggers.push(entry);
    }
    let parallel = matches!(entry.attribute("parallelMultiple"), Some("1" | "true"));
    if parallel
        && (triggers.len() != events.len() || !context["parallel_start_receipts"].is_array())
        || !parallel && events.len() > 1
    {
        return Err(Error::Unavailable);
    }
    let mut accepted = Vec::new();
    for definition in triggers {
        if let Some(i) = events
            .iter()
            .position(|event| matches_event(root, definition, event) == Some(true))
        {
            accepted.push(events.remove(i));
        }
    }
    if !events.is_empty() {
        return Err(Error::Unavailable);
    }
    let supplied = bindings(entry, &accepted)?;

    // A shared suffix is reached once. Drop only the entries and edges
    // originating in another branch. Validate the remaining joins normally.
    let mut edges = BTreeMap::<&str, Vec<&str>>::new();
    for node in process.children().filter(Node::is_element) {
        let pair = if tagged(node, "sequenceFlow") {
            node.attribute("sourceRef").zip(node.attribute("targetRef"))
        } else {
            node.attribute("attachedToRef").zip(node.attribute("id"))
        };
        if let Some((from, to)) = pair {
            edges.entry(from).or_default().push(to);
        }
    }
    let mut seen = BTreeSet::new();
    let mut todo = vec![start];
    while let Some(node) = todo.pop() {
        if seen.insert(node)
            && let Some(next) = edges.get(node)
        {
            todo.extend(next);
        }
    }
    let mut patches = vec![];
    let mut protocol = BTreeSet::new();
    for node in process.children().filter(Node::is_element) {
        let keep = if tagged(node, "sequenceFlow") {
            node.attribute("sourceRef")
                .is_some_and(|from| seen.contains(from))
        } else {
            node.attribute("id").is_some_and(|id| seen.contains(id))
                || [
                    "documentation",
                    "extensionElements",
                    "ioSpecification",
                    "dataInputAssociation",
                    "dataOutputAssociation",
                    "dataObject",
                    "dataObjectReference",
                ]
                .iter()
                .any(|name| tagged(node, name))
                || tagged(node, "subProcess")
                    && matches!(node.attribute("triggeredByEvent"), Some("1" | "true"))
        };
        if !keep {
            patches.push((node.range(), String::new()));
            continue;
        }
        if node == entry && tagged(entry, "receiveTask") {
            let prefix = entry
                .lookup_prefix(BPMN)
                .map(|p| format!("{p}:"))
                .unwrap_or_default();
            if !start
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                return Err(Error::Unsupported);
            }
            patches.push((
                entry.range(),
                format!(r#"<{prefix}startEvent id="{start}"/>"#),
            ));
            continue;
        }
        for item in node.children().filter(Node::is_element) {
            if tagged(item, "incoming")
                || tagged(item, "outgoing")
                || node == entry
                    && (trigger(item)
                        || ["outputSet", "dataOutput", "dataOutputAssociation"]
                            .iter()
                            .any(|name| tagged(item, name)))
            {
                patches.push((item.range(), String::new()));
            } else if tagged(item, "signalEventDefinition")
                || tagged(item, "messageEventDefinition")
            {
                protocol.insert(item.tag_name().name());
            }
        }
    }
    for name in ["parallelMultiple", "isInterrupting"] {
        if let Some(attr) = entry.attribute_node(name) {
            patches.push((attr.range(), String::new()));
        }
    }
    for node in root.children().filter(Node::is_element) {
        if trigger(node)
            || tagged(node, "itemDefinition")
            || tagged(node, "interface")
            || tagged(node, "signal") && !protocol.contains("signalEventDefinition")
            || tagged(node, "message") && !protocol.contains("messageEventDefinition")
            || node.tag_name().name() == "BPMNDiagram"
        {
            patches.push((node.range(), String::new()));
        }
    }
    patches.sort_unstable_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(xml.len());
    let mut offset = 0;
    for (range, text) in patches {
        out.push_str(xml.get(offset..range.start).ok_or(Error::Unsupported)?);
        out.push_str(&text);
        offset = range.end;
    }
    out.push_str(&xml[offset..]);
    Ok(Selection { xml: out, supplied })
}
