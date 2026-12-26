//! Remove semantic subtrees and their diagram projections together. References
//! in every surviving part of the definitions document must remain valid.
use std::collections::{HashMap, HashSet};

use axum::http::StatusCode;
use roxmltree::{Document, Node};
use serde_json::Value;

use super::{ApiError, BPMN, children, invalid, text};

const DI: &str = "http://www.omg.org/spec/BPMN/20100524/DI";

fn local<'a>(node: Node<'_, '_>, value: &'a str, namespace: &str) -> Option<&'a str> {
    let value = value.trim();
    match value.rsplit_once(':') {
        Some((prefix, id)) => {
            (node.lookup_namespace_uri(Some(prefix)) == Some(namespace)).then_some(id)
        }
        None => Some(value),
    }
}

fn check_deleted_references(
    root: Node<'_, '_>,
    deleted: &HashSet<&str>,
    namespace: &str,
) -> Result<(), ApiError> {
    for node in root.descendants().skip(1).filter(Node::is_element) {
        let tag = node.tag_name();
        let check = |value: &str| {
            let Some(id) = local(node, value, namespace).filter(|id| deleted.contains(id)) else {
                return Ok(());
            };
            let owner = node
                .ancestors()
                .find_map(|ancestor| ancestor.attribute("id"))
                .filter(|id| !id.is_empty())
                .unwrap_or(tag.name());
            Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("Process element {id} is still referenced by {owner}"),
            ))
        };
        // Namespace declarations are separate from attributes in roxmltree.
        for attr in node.attributes() {
            if attr.name().ends_with("Ref")
                || (tag.namespace() == Some(BPMN) && attr.name() == "default")
                || (tag.namespace() == Some(DI)
                    && matches!(
                        attr.name(),
                        "bpmnElement" | "sourceElement" | "targetElement"
                    ))
            {
                check(attr.value())?;
            }
        }
        if tag.name().ends_with("Ref")
            || (tag.namespace() == Some(BPMN)
                && matches!(tag.name(), "source" | "target" | "incoming" | "outgoing"))
        {
            check(&text(node))?;
        }
    }
    Ok(())
}

pub(super) fn remove(xml: &str, identity: &str, edit: &Value) -> Result<String, ApiError> {
    let mut requested = Vec::new();
    for (field, kind) in [
        ("remove_participants", "participant"),
        ("remove_message_flows", "messageFlow"),
        ("remove_conversation_nodes", "conversationNode"),
        ("remove_conversation_links", "conversationLink"),
    ] {
        if let Some(items) = edit.get(field) {
            for item in items
                .as_array()
                .ok_or_else(|| invalid("Expected process identifiers"))?
            {
                requested.push((
                    item.as_str()
                        .ok_or_else(|| invalid("Invalid process identifier"))?,
                    kind,
                ));
            }
        }
    }
    if requested.is_empty() {
        return Ok(xml.to_owned());
    }
    let doc = Document::parse(xml).map_err(|_| invalid("Invalid process XML"))?;
    let root = doc.root_element();
    let namespace = root.attribute("targetNamespace").unwrap_or_default();
    let collaboration = children(root, &["collaboration", "globalConversation"])
        .find(|node| node.attribute("id") == Some(identity))
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process collaboration not found"))?;

    let mut eligible = HashMap::new();
    for node in children(
        collaboration,
        &["participant", "messageFlow", "conversationLink"],
    ) {
        if let Some(id) = node.attribute("id") {
            eligible.insert((id, node.tag_name().name()), node);
        }
    }
    let mut stack = vec![collaboration];
    while let Some(parent) = stack.pop() {
        for node in children(
            parent,
            &["conversation", "subConversation", "callConversation"],
        ) {
            if let Some(id) = node.attribute("id") {
                eligible.insert((id, "conversationNode"), node);
            }
            stack.push(node);
        }
    }
    let mut targets = Vec::new();
    for (id, kind) in requested {
        let node = eligible.get(&(id, kind)).ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                format!("Process element {kind} not found in the collaboration: {id}"),
            )
        })?;
        targets.push(*node);
    }

    // Removing a conversation may also cover explicitly requested children.
    targets.sort_unstable_by_key(|node| node.range().start);
    let mut deleted = HashSet::new();
    let mut ranges = Vec::new();
    let mut end = 0;
    for node in targets {
        let range = node.range();
        if range.start >= end {
            end = range.end;
            ranges.push(range);
            deleted.extend(node.descendants().filter_map(|child| child.attribute("id")));
        }
    }
    let mut diagrams = HashSet::new();
    for plane in root
        .descendants()
        .filter(|n| n.has_tag_name((DI, "BPMNPlane")))
    {
        for node in plane.children() {
            if (node.has_tag_name((DI, "BPMNShape")) || node.has_tag_name((DI, "BPMNEdge")))
                && let Some(id) = node
                    .attribute("bpmnElement")
                    .and_then(|v| local(node, v, namespace))
                && deleted.contains(id)
            {
                ranges.push(node.range());
                diagrams.extend(node.descendants().filter_map(|child| child.attribute("id")));
            }
        }
    }
    deleted.extend(diagrams);

    // Copy untouched slices so extensions, namespace declarations, CDATA and
    // whitespace survive even when diagrams occur before the collaboration.
    ranges.sort_unstable_by_key(|r| r.start);
    let mut output = String::with_capacity(xml.len());
    let mut cursor = 0;
    for range in ranges {
        if range.start >= cursor {
            output.push_str(&xml[cursor..range.start]);
            cursor = range.end;
        }
    }
    output.push_str(&xml[cursor..]);
    let remaining = Document::parse(&output).map_err(|_| invalid("Invalid process XML"))?;
    check_deleted_references(remaining.root_element(), &deleted, namespace)?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn model(extra: &str) -> String {
        format!(
            r#"<definitions xmlns="{BPMN}" xmlns:d="{DI}" xmlns:t="urn:model" targetNamespace="urn:model">
            <d:BPMNDiagram><d:BPMNPlane>
                <d:BPMNShape id="PoolShape" bpmnElement=" t:Pool "><d:BPMNLabel id="Label"/></d:BPMNShape>
                <d:BPMNEdge id="FlowEdge" bpmnElement="Flow" sourceElement="PoolShape"/>
                <d:BPMNShape id="NestedShape" bpmnElement="Nested"/>
                <d:BPMNShape xmlns:t="urn:other" id="ForeignShape" bpmnElement="t:Pool"/>
            </d:BPMNPlane></d:BPMNDiagram>
            <collaboration id="Model">
                <participant id="Pool"/>
                <messageFlow id="Flow" sourceRef="t:Pool" targetRef="Other"/>
                <subConversation id="Parent"><conversation id="Nested"><participantRef>Pool</participantRef></conversation></subConversation>
                <conversationLink id="Link" sourceRef="Nested" targetRef="Other"/>
            </collaboration>
            <collaboration id="Elsewhere"><participant id="Other"/>{extra}</collaboration>
        </definitions>"#
        )
    }

    fn removal() -> Value {
        json!({"remove_participants":["Pool"], "remove_message_flows":["Flow"],
            "remove_conversation_nodes":["Nested","Parent"], "remove_conversation_links":["Link"]})
    }

    #[test]
    fn removes_descendants_and_projections_but_preserves_foreign_qnames() {
        let foreign = r#"<conversation xmlns:t="urn:other"><participantRef>t:Pool</participantRef></conversation>"#;
        let xml = remove(&model(foreign), "Model", &removal()).unwrap();
        assert!(xml.contains(foreign));
        let doc = Document::parse(&xml).unwrap();
        let ids: Vec<_> = doc
            .descendants()
            .filter_map(|n| n.attribute("id"))
            .collect();
        assert_eq!(ids, ["ForeignShape", "Model", "Elsewhere", "Other"]);
    }

    #[test]
    fn blocks_dangling_semantic_and_diagram_references_in_another_collaboration() {
        for reference in [
            r#"<conversation id="Owner"><messageFlowRef> t:Fl<!--split-->ow </messageFlowRef></conversation>"#,
            r#"<messageFlowAssociation id="Owner" outerMessageFlowRef="t:Flow"/>"#,
            r#"<task id="Owner" default="Flow"/>"#,
            r#"<task id="Owner"><incoming><![CDATA[t:Flow]]></incoming></task>"#,
            r#"<d:BPMNEdge id="Owner" targetElement="t:Label"/>"#,
            r#"<d:BPMNEdge id="Owner" sourceElement="PoolShape"/>"#,
            r#"<conversationLink id="Owner" sourceRef="Nested"/>"#,
        ] {
            let error = remove(&model(reference), "Model", &removal()).unwrap_err();
            assert_eq!(error.status(), StatusCode::UNPROCESSABLE_ENTITY);
        }
    }

    #[test]
    fn restricts_deletion_to_the_selected_collaboration_and_element_kind() {
        for edit in [
            json!({"remove_participants":["Other"]}),
            json!({"remove_conversation_nodes":["Pool"]}),
            json!({"remove_message_flows":["Missing"]}),
        ] {
            let error = remove(&model(""), "Model", &edit).unwrap_err();
            assert_eq!(error.status(), StatusCode::NOT_FOUND);
        }
        let edit = json!({"remove_participants":["Pool"]});
        let error = remove(&model(""), "Model", &edit).unwrap_err();
        assert_eq!(error.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
