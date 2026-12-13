//! Project the selected entry for the deterministic compiler. The immutable
//! snapshot still carries the original XML and the full triggering event.
use super::{Error, Value};
use crate::app::process::execution_plan::Plan;
use roxmltree::{Document, Node};

const BPMN: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";
const GALARIS: &str = "https://galaris.ai/bpmn/v1";

fn local<'a>(node: Node<'_, '_>, value: &'a str, namespace: &str) -> Result<&'a str, Error> {
    match value.trim().split_once(':') {
        Some((prefix, id)) if node.lookup_namespace_uri(Some(prefix)) == Some(namespace) => Ok(id),
        Some(_) => Err(Error::Unsupported),
        None => Ok(value.trim()),
    }
}

pub(super) fn compile(xml: &str, start: &str, event: &Value) -> Result<(Plan, Value), Error> {
    if xml.len() > 2_000_000 || !event["payload"].is_null() {
        return Err(Error::Unsupported);
    }
    let doc = Document::parse(xml).map_err(|_| Error::Unsupported)?;
    let root = doc.root_element();
    let namespace = root
        .attribute("targetNamespace")
        .ok_or(Error::Unsupported)?;
    if root.children().any(|n| n.has_tag_name((BPMN, "import"))) {
        return Err(Error::Unsupported);
    }
    let (kind, ref_name, reference) = if event["signal_ref"].is_object() {
        ("signal", "signalRef", &event["signal_ref"])
    } else {
        ("message", "messageRef", &event["message_ref"])
    };
    let id = reference["id"].as_str().ok_or(Error::Unavailable)?;
    if reference["namespace"] != namespace
        || !root
            .children()
            .any(|n| n.has_tag_name((BPMN, kind)) && n.attribute("id") == Some(id))
    {
        return Err(Error::Unavailable);
    }
    let marker = root.attribute_node((GALARIS, "processRef"));
    let mut processes = root.children().filter(|n| {
        n.has_tag_name((BPMN, "process"))
            && marker
                .as_ref()
                .is_none_or(|attr| n.attribute("id") == Some(attr.value()))
    });
    let process = processes.next().ok_or(Error::Unavailable)?;
    if processes.next().is_some() {
        return Err(Error::Unsupported);
    }
    if !matches!(process.attribute("isExecutable"), Some("true" | "1")) {
        return Err(Error::Unavailable);
    }
    let entry = process
        .children()
        .find(|n| n.has_tag_name((BPMN, "startEvent")) && n.attribute("id") == Some(start))
        .ok_or(Error::Unavailable)?;
    let trigger: Vec<_> = entry.children().filter(Node::is_element).collect();
    if trigger.is_empty() {
        return Err(Error::Unavailable);
    }
    let [trigger] = trigger.as_slice() else {
        return Err(Error::Unsupported);
    };
    let definition = if trigger.has_tag_name((BPMN, "eventDefinitionRef")) {
        let key = local(
            *trigger,
            trigger.text().ok_or(Error::Unavailable)?,
            namespace,
        )?;
        root.children()
            .find(|n| n.attribute("id") == Some(key))
            .ok_or(Error::Unavailable)?
    } else {
        *trigger
    };
    let expected = format!("{kind}EventDefinition");
    if !definition.has_tag_name((BPMN, expected.as_str()))
        || local(
            definition,
            definition.attribute(ref_name).ok_or(Error::Unavailable)?,
            namespace,
        )? != id
    {
        return Err(Error::Unavailable);
    }
    if definition.children().any(|n| n.is_element())
        || definition
            .attributes()
            .any(|a| a.namespace().is_some() || !["id", ref_name].contains(&a.name()))
    {
        return Err(Error::Unsupported);
    }

    // Only independent start-to-end paths can be sliced without changing
    // joins, typed bindings, boundary events or side effects.
    let mut paths = process.children().filter(|n| {
        n.has_tag_name((BPMN, "sequenceFlow")) && n.attribute("sourceRef") == Some(start)
    });
    let path = paths.next().ok_or(Error::Unsupported)?;
    if paths.next().is_some() {
        return Err(Error::Unsupported);
    }
    let end = path.attribute("targetRef").ok_or(Error::Unsupported)?;
    let terminal = process
        .children()
        .find(|n| n.has_tag_name((BPMN, "endEvent")) && n.attribute("id") == Some(end))
        .ok_or(Error::Unsupported)?;
    let mut remove = vec![trigger.range()];
    if let Some(attr) = marker {
        remove.push(attr.range());
    }
    for node in root.children().filter(Node::is_element) {
        if node != process {
            remove.push(node.range());
        }
    }
    for node in process.children().filter(Node::is_element) {
        if node == entry || node == path || node == terminal {
            continue;
        }
        if !node.has_tag_name((BPMN, "startEvent"))
            && !node.has_tag_name((BPMN, "endEvent"))
            && !node.has_tag_name((BPMN, "sequenceFlow"))
        {
            return Err(Error::Unsupported);
        }
        if node.attribute("targetRef") == Some(start) || node.attribute("sourceRef") == Some(end) {
            return Err(Error::Unsupported);
        }
        remove.push(node.range());
    }
    remove.sort_unstable_by_key(|r| r.start);
    let mut projected = String::with_capacity(xml.len());
    let mut offset = 0;
    for range in remove {
        projected.push_str(xml.get(offset..range.start).ok_or(Error::Unsupported)?);
        offset = range.end;
    }
    projected.push_str(&xml[offset..]);
    Plan::compile(&projected)
        .filter(|(plan, _)| plan.is_local() && plan.start == start)
        .ok_or(Error::Unsupported)
}
