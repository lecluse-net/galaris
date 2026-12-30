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
