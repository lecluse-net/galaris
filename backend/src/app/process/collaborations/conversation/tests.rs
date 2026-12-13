use super::*;
use roxmltree::Document;
use serde_json::json;

fn model(content: &str) -> String {
    format!(
        r#"<b:definitions xmlns:b="{BPMN}" xmlns:t="urn:local" targetNamespace="urn:local">
    <b:collaboration id="Delivery">
      <b:participant id="Desk"/><b:participant id="Carrier"/>
      <b:messageFlow id="Notice" sourceRef="Desk" targetRef="Carrier"/>
      {content}
    </b:collaboration>
    <b:globalConversation id="Template"><b:participant id="Sender"/></b:globalConversation>
    </b:definitions>"#
    )
}

fn diagnostics(xml: &str) -> Vec<String> {
    let doc = Document::parse(xml).unwrap();
    let root = doc.root_element();
    let collaboration = children(root, &["collaboration", "globalConversation"])
        .next()
        .unwrap();
    errors(
        collaboration,
        |n| n.has_tag_name((BPMN, "participant")) && n.parent() == Some(collaboration),
        None,
    )
    .unwrap()
    .into_iter()
    .map(|(_, message)| message)
    .collect()
}

#[test]
fn nested_conversations_accept_forward_references_and_replay_without_changes() {
    let request = json!({
        "conversation_nodes":[
            {"id":"Dispatch","parent_ref":"Group","name":"A & B","participant_refs":["t:Desk","Carrier"],"message_flow_refs":["Notice"]},
            {"id":"Group","kind":"subConversation"},
            {"id":"Reusable","kind":"callConversation","called_collaboration_ref":"t:Template"}
        ],
        "conversation_links":[{"id":"Track","source_ref":"Desk","target_ref":"t:Dispatch"}]
    });
    let xml = edit(&model(""), "Delivery", &request).unwrap();
    assert!(diagnostics(&xml).is_empty());
    assert_eq!(edit(&xml, "Delivery", &request).unwrap(), xml);
    let doc = Document::parse(&xml).unwrap();
    let dispatch = doc
        .descendants()
        .find(|n| n.attribute("id") == Some("Dispatch"))
        .unwrap();
    assert_eq!(dispatch.parent().unwrap().attribute("id"), Some("Group"));
    assert_eq!(dispatch.attribute("name"), Some("A & B"));
    let patch =
        json!({"conversation_nodes":[{"id":"Dispatch","name":null,"message_flow_refs":[]}]});
    let changed = edit(&xml, "Delivery", &patch).unwrap();
    let doc = Document::parse(&changed).unwrap();
    let dispatch = doc
        .descendants()
        .find(|n| n.attribute("id") == Some("Dispatch"))
        .unwrap();
    assert_eq!(dispatch.attribute("name"), None);
    assert_eq!(children(dispatch, &["participantRef"]).count(), 2);
    assert_eq!(children(dispatch, &["messageFlowRef"]).count(), 0);
}

#[test]
fn replaced_references_keep_namespace_bindings_before_correlation_keys() {
    let xml = model(
        r#"<b:conversation id="Item"><b:participantRef xmlns:scope="urn:local">scope:Desk</b:participantRef><b:messageFlowRef>Notice</b:messageFlowRef><b:correlationKey id="Key"/></b:conversation>"#,
    );
    let patch = json!({"conversation_nodes":[{"id":"Item","participant_refs":["Carrier","scope:Desk"],"message_flow_refs":["t:Notice"]}]});
    let changed = edit(&xml, "Delivery", &patch).unwrap();
    assert!(diagnostics(&changed).is_empty());
    let doc = Document::parse(&changed).unwrap();
    let item = doc
        .descendants()
        .find(|n| n.attribute("id") == Some("Item"))
        .unwrap();
    let tags: Vec<_> = item
        .children()
        .filter(Node::is_element)
        .map(|n| n.tag_name().name())
        .collect();
    assert_eq!(
        tags,
        [
            "participantRef",
            "participantRef",
            "messageFlowRef",
            "correlationKey"
        ]
    );
}

#[test]
fn calls_and_links_stay_in_their_collaboration_scope() {
    let xml = model(
        r#"
      <b:callConversation id="Booking" calledCollaborationRef="t:Template">
        <b:participantRef>Desk</b:participantRef>
        <b:participantAssociation>
          <b:innerParticipantRef>Sender</b:innerParticipantRef>
          <b:outerParticipantRef>t:Desk</b:outerParticipantRef>
        </b:participantAssociation>
      </b:callConversation>
      <b:conversationLink id="Track" sourceRef="Booking" targetRef="Carrier"/>"#,
    );
    assert!(diagnostics(&xml).is_empty());
    for (from, to, expected) in [
        (">Sender<", ">Carrier<", "innerParticipantRef"),
        (">t:Desk<", ">t:Carrier<", "outerParticipantRef"),
        ("t:Template", "Notice", "invalid calledCollaborationRef"),
        (
            " calledCollaborationRef=\"t:Template\"",
            "",
            "requires calledCollaborationRef",
        ),
        (
            "<b:participantAssociation>",
            "<b:messageFlowRef>Notice</b:messageFlowRef><b:participantAssociation>",
            "cannot declare messageFlowRef",
        ),
        (
            "<b:participantAssociation>",
            "<b:participantRef>t:Desk</b:participantRef><b:participantAssociation>",
            "repeats participantRef",
        ),
        (
            "targetRef=\"Carrier\"",
            "targetRef=\"Sender\"",
            "one ConversationNode",
        ),
        (
            "targetRef=\"Carrier\"",
            "targetRef=\"Booking\"",
            "one ConversationNode",
        ),
        (
            "b:collaboration",
            "b:globalConversation",
            "cannot contain ConversationNodes",
        ),
    ] {
        let messages = diagnostics(&xml.replace(from, to));
        assert!(
            messages.iter().any(|message| message.contains(expected)),
            "{expected}: {messages:?}"
        );
    }
}

#[test]
fn reject_parent_cycles_scope_changes_and_invalid_fields() {
    let xml =
        model(r#"<b:subConversation id="Group"><b:conversation id="Child"/></b:subConversation>"#);
    for nodes in [
        json!([{"id":"A","parent_ref":"B"},{"id":"B","parent_ref":"A"}]),
        json!([{"id":"New","parent_ref":"Child"}]),
        json!([{"id":"Child","parent_ref":null}]),
        json!([{"id":"Child","kind":"subConversation"}]),
        json!([{"id":"Sender"}]),
        json!([{"id":"New","extra":false}]),
        json!([{"id":"New","participant_refs":[""]}]),
    ] {
        assert!(edit(&xml, "Delivery", &json!({"conversation_nodes":nodes})).is_err());
    }
}

#[test]
fn imported_call_targets_and_links_must_belong_to_the_correct_pool() {
    let dependency = format!(
        r#"<definitions xmlns="{BPMN}" targetNamespace="urn:remote">
      <process id="Sale"><receiveTask id="Receive"/></process>
      <globalConversation id="Shared"><participant id="Agent"/></globalConversation>
      <globalConversation id="Other"><participant id="Auditor"/></globalConversation>
    </definitions>"#
    );
    let sources = json!({"location":"main.bpmn","imports":{"remote.bpmn":dependency}});
    let main = format!(
        r#"<definitions xmlns="{BPMN}" xmlns:r="urn:remote" targetNamespace="urn:local">
        <import namespace="urn:remote" location="remote.bpmn" importType="{BPMN}"/>
        <collaboration id="Delivery"><participant id="Carrier" processRef="r:Sale"/>
        <callConversation id="Call" calledCollaborationRef="r:Shared">
         <participantRef>Carrier</participantRef>
         <participantAssociation>
           <innerParticipantRef>r:Agent</innerParticipantRef>
           <outerParticipantRef>Carrier</outerParticipantRef>
         </participantAssociation>
        </callConversation>
        <conversationLink id="Track" sourceRef="Call" targetRef="r:Receive"/>
        </collaboration></definitions>"#
    );
    let old = Bundle::new(&main, &sources).unwrap();
    let validate = |xml: &str| {
        let bundle = Bundle::new(xml, &sources).unwrap();
        let root = bundle.roots().next().unwrap();
        let previous = old.roots().next().unwrap();
        super::super::flows::validate(root, "Delivery", previous, Some(&bundle), Some(&old))
    };
    validate(&main).unwrap();
    assert!(validate(&main.replace("r:Agent", "r:Auditor")).is_err());
    assert!(validate(&main.replace("r:Receive", "r:Agent")).is_err());
    assert!(validate(&main.replace("r:Shared", "r:Sale")).is_err());
}
