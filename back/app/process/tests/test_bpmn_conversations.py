"""BPMN conversations remain part of the revisioned collaboration document."""

from xml.dom.minidom import parseString

import pytest

from app.process.bpmn import BPMN, DI
from app.process.bpmn_collaboration import CollaborationEdit, correlation_keys_for_flow, edit_collaboration, read_collaborations
from app.process.native_definitions import DefinitionConflictError, create, read, restore, update_collaboration, validate_bpmn_document
from app.process.native_sharing import grant_agent

from .test_bpmn_document import COLLABORATION, MODEL_DOCUMENT
from .test_native_bpmn import native as native


def _edit(**fields):
    return CollaborationEdit.model_validate({"expected_revision": 1, **fields})


def test_reads_and_edits_nested_and_called_conversations_in_their_xml_scopes():
    xml = edit_collaboration(COLLABORATION, "SharedDispatch", _edit(kind="globalConversation", name="Dispatch template",
        participants=[{"id": "ExportingWarehouse"}, {"id": "ImportingWarehouse"}],
        message_flows=[{"id": "ReusableNotice", "source_ref": "ExportingWarehouse",
            "target_ref": "ImportingWarehouse", "message_ref": "OrderMessage"}]))
    modified = edit_collaboration(xml, "OrderExchange", _edit(
        conversation_nodes=[
            {"id": "DispatchNotice", "parent_ref": "Shipping", "name": "Dispatch notice",
                "participant_refs": ["Operator", "tns:Customer"], "message_flow_refs": ["tns:Notice"]},
            {"id": "Shipping", "kind": "subConversation", "name": "Shipping", "participant_refs": ["Operator", "Customer"]},
            {"id": "ReuseDispatch", "kind": "callConversation", "name": "Shared dispatch",
                "called_collaboration_ref": "tns:SharedDispatch", "participant_refs": ["Operator", "Customer"]},
        ], conversation_links=[
            {"id": "ShippingLink", "source_ref": "Operator", "target_ref": "Shipping"},
            {"id": "ReceivingLink", "source_ref": "DispatchNotice", "target_ref": "tns:receive"},
        ]))
    catalogue = read_collaborations(modified, 2)
    exchange, template = catalogue.collaborations
    assert template.kind == "globalConversation" and template.message_flows[0].id == "ReusableNotice"
    group, call = exchange.conversation_nodes
    assert group.kind == "subConversation" and group.children[0].message_flow_refs == ["tns:Notice"]
    assert call.called_collaboration_ref == "tns:SharedDispatch"
    assert [(link.source_ref, link.target_ref) for link in exchange.conversation_links] == [
        ("Operator", "Shipping"), ("DispatchNotice", "tns:receive")]
    assert validate_bpmn_document(modified) == modified
    renamed = edit_collaboration(modified, "OrderExchange", _edit(conversation_nodes=[{
        "id": "DispatchNotice", "name": "Confirm dispatch",
    }]))
    node = read_collaborations(renamed, 3).collaborations[0].conversation_nodes[0].children[0]
    assert node.name == "Confirm dispatch" and node.participant_refs == ["Operator", "tns:Customer"]
    assert edit_collaboration(renamed, "OrderExchange", _edit(conversation_nodes=[{
        "id": "DispatchNotice", "name": "Confirm dispatch",
    }])) == renamed


@pytest.mark.parametrize(("changes", "diagnostic"), [
    ({"conversation_nodes": [{"id": "Brief", "participant_refs": ["Operator", "tns:Operator"]}]}, "repeats participantRef"),
    ({"conversation_nodes": [{"id": "Brief", "message_flow_refs": ["register"]}]}, "unknown messageFlowRef"),
    ({"conversation_nodes": [{"id": "Brief", "kind": "callConversation", "called_collaboration_ref": "Intake"}]}, "calledCollaborationRef"),
    ({"conversation_nodes": [{"id": "Brief", "kind": "callConversation", "message_flow_refs": ["Notice"]}]}, "cannot declare messageFlowRef"),
    ({"conversation_nodes": [{"id": "Brief"}],
        "conversation_links": [{"id": "Self", "source_ref": "Brief", "target_ref": "Brief"}]}, "one ConversationNode"),
    ({"conversation_links": [{"id": "Pools", "source_ref": "Operator", "target_ref": "Customer"}]}, "one ConversationNode"),
    ({"conversation_nodes": [{"id": "A", "kind": "subConversation", "parent_ref": "B"},
        {"id": "B", "kind": "subConversation", "parent_ref": "A"}]}, "cannot contain each other"),
])
def test_invalid_conversation_edits(changes, diagnostic):
    with pytest.raises(ValueError, match=diagnostic):
        edit_collaboration(COLLABORATION, "OrderExchange", _edit(**changes))


def test_removing_a_group_checks_retained_links_and_removes_its_nested_diagram_objects():
    xml = edit_collaboration(COLLABORATION, "OrderExchange", _edit(
        conversation_nodes=[{"id": "Shipping", "kind": "subConversation"},
            {"id": "DispatchNotice", "parent_ref": "Shipping"}],
        conversation_links=[{"id": "ShippingLink", "source_ref": "DispatchNotice", "target_ref": "Customer"}]))
    xml = xml.replace('</bpmndi:BPMNPlane>', '''
      <bpmndi:BPMNShape bpmnElement="DispatchNotice"><dc:Bounds x="220" y="110" width="40" height="32"/></bpmndi:BPMNShape>
      <bpmndi:BPMNEdge bpmnElement="ShippingLink"><di:waypoint x="220" y="125"/><di:waypoint x="180" y="125"/></bpmndi:BPMNEdge>
      </bpmndi:BPMNPlane>''', 1)
    with pytest.raises(ValueError, match="DispatchNotice is still referenced by ShippingLink"):
        edit_collaboration(xml, "OrderExchange", _edit(remove_conversation_nodes=["Shipping"]))
    modified = edit_collaboration(xml, "OrderExchange", _edit(
        remove_conversation_nodes=["Shipping"], remove_conversation_links=["ShippingLink"]))
    collaboration = read_collaborations(modified, 2).collaborations[0]
    assert not collaboration.conversation_links and not collaboration.conversation_nodes
    assert all(shape.getAttribute("bpmnElement") not in {"Shipping", "DispatchNotice", "ShippingLink"}
        for kind in ("BPMNShape", "BPMNEdge") for shape in parseString(modified).getElementsByTagNameNS(DI, kind))


def test_conversation_read_preserves_correlation_keys_and_associations():
    xml = COLLABORATION.replace('</bpmn:collaboration>', '''
      <bpmn:subConversation id="Group" name="Grouped exchanges">
        <bpmn:correlationKey id="GroupKey"/>
        <bpmn:conversation id="NoticeGroup">
          <bpmn:participantRef>tns:Operator</bpmn:participantRef>
          <bpmn:participantRef>tns:Customer</bpmn:participantRef>
          <bpmn:messageFlowRef>tns:Notice</bpmn:messageFlowRef>
        </bpmn:conversation>
      </bpmn:subConversation>
      <bpmn:conversationAssociation id="Association" innerConversationNodeRef="tns:NoticeGroup" outerConversationNodeRef="tns:Group"/>
      </bpmn:collaboration>''')
    collaboration = parseString(xml).getElementsByTagNameNS(BPMN, "collaboration")[0]
    assert [key.getAttribute("id") for key in correlation_keys_for_flow(collaboration, "Notice", "urn:synthetic:orders")] == ["GroupKey"]
    catalogue = read_collaborations(xml, 1).collaborations[0]
    assert catalogue.conversation_nodes[0].correlation_key_ids == ["GroupKey"]
    assert catalogue.conversation_associations[0].inner_conversation_node_ref == "tns:NoticeGroup"
    modified = edit_collaboration(xml, "OrderExchange", _edit(conversation_nodes=[
        {"id": "NoticeGroup", "message_flow_refs": [], "participant_refs": ["Operator", "Customer"]}]))
    assert '<bpmn:correlationKey id="GroupKey"/>' in modified
    assert '<bpmn:conversationAssociation id="Association"' in modified
    assert validate_bpmn_document(modified) == modified


@pytest.mark.asyncio
async def test_conversation_edits_follow_the_process_permissions_and_revision_history(db, native):
    owner, reader = native
    record = await create(actor_agent_id=owner.id, title="Synthetic conversations", xml=COLLABORATION, process_ref="Intake")
    original = record.bpmn_xml
    await grant_agent(record.code, owner.id, reader.id)
    patch = _edit(conversation_nodes=[{"id": "FirstNotice", "name": "Order dispatch",
        "participant_refs": ["Operator", "Customer"], "message_flow_refs": ["Notice"]}])
    with pytest.raises(PermissionError):
        await update_collaboration(record.code, reader.id, "OrderExchange", patch)
    update = await update_collaboration(record.code, owner.id, "OrderExchange", patch)
    assert update.revision == 2 and update.collaborations[0].conversation_nodes[0].id == "FirstNotice"
    assert (await read(record.code, reader.id))["revision"] == 2
    with pytest.raises(DefinitionConflictError):
        await update_collaboration(record.code, owner.id, "OrderExchange", patch)
    restored = await restore(record.code, owner.id, revision=1, expected_revision=2)
    assert (restored["xml"], restored["revision"]) == (original, 3)
