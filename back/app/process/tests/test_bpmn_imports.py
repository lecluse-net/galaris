"""Validate standard BPMN references across explicitly supplied documents."""

from uuid import uuid4
from xml.dom.minidom import parseString

import pytest
from sqlalchemy import select

from app.process import process_service
from app.process.bpmn import BPMN, DC, DD, DI
from app.process.bpmn_collaboration import CollaborationEdit
from app.process.models import ProcessRun
from app.process.native_definitions import (create, delete_revision, read, revision_detail,
    update, update_collaboration, validate_bpmn_document)
from core.authorize import Assignment, Privilege, Role
from core.user import UserModel
from core.user.user_service import encrypt_password

from .test_native_bpmn import committed_native as committed_native, finish_run, native as native


MAIN = "models/order.bpmn"
DELIVERY_PATH = "delivery/incoming.bpmn"
MESSAGES_PATH = "library/messages.bpmn"
ORDER = f'''<definitions xmlns="{BPMN}" xmlns:bpmndi="{DI}" targetNamespace="urn:synthetic:order"
      xmlns:d="urn:synthetic:delivery" xmlns:m="urn:synthetic:messages">
  <import importType="{BPMN}" namespace="urn:synthetic:delivery" location="../delivery/incoming.bpmn"/>
  <import importType="{BPMN}" namespace="urn:synthetic:messages" location="../library/messages.bpmn"/>
  <process id="Order">
    <sendTask id="Notice" messageRef="m:Shipment"/>
    <callActivity id="Verify" calledElement="d:Delivery"/>
  </process>
  <collaboration id="Shipping">
    <participant id="Sender" processRef="Order"/>
    <participant id="Recipient" processRef="d:Delivery"/>
    <participant id="Observer"/>
    <messageFlow id="Request" sourceRef="Notice" targetRef="d:Notice" messageRef="m:Shipment"/>
    <callConversation id="Track" calledCollaborationRef="d:Tracking">
      <participantRef>Sender</participantRef><participantRef>Recipient</participantRef>
      <participantAssociation>
        <innerParticipantRef>d:Carrier</innerParticipantRef><outerParticipantRef>Recipient</outerParticipantRef>
      </participantAssociation>
    </callConversation>
    <conversationLink id="TrackRecipient" sourceRef="Track" targetRef="d:Notice"/>
  </collaboration>
  <bpmndi:BPMNDiagram id="DeliveryDiagram"><bpmndi:BPMNPlane id="DeliveryPlane" bpmnElement="d:Delivery"/></bpmndi:BPMNDiagram>
</definitions>'''
DELIVERY = f'''<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:delivery" xmlns:m="urn:synthetic:messages">
  <import importType="{BPMN}" namespace="urn:synthetic:messages" location="../library/messages.bpmn"/>
  <process id="Delivery">
    <intermediateCatchEvent id="Notice"><eventDefinitionRef>m:ShipmentNotice</eventDefinitionRef></intermediateCatchEvent>
  </process>
  <globalConversation id="Tracking"><participant id="Carrier"/></globalConversation>
  <globalConversation id="Audit"><participant id="Auditor"/></globalConversation>
</definitions>'''
MESSAGES = f'''<definitions xmlns="{BPMN}" xmlns:m="urn:synthetic:messages" targetNamespace="urn:synthetic:messages">
  <message id="Shipment"/><messageEventDefinition id="ShipmentNotice" messageRef="m:Shipment"/>
</definitions>'''
SOURCES = {DELIVERY_PATH: DELIVERY, MESSAGES_PATH: MESSAGES}
MESSAGES_IMPORT = f'<import importType="{BPMN}" namespace="urn:synthetic:messages" location="../library/messages.bpmn"/>'


@pytest.mark.asyncio
async def test_editing_a_message_flow_preserves_the_imported_process_and_its_distinct_pools(db, native):
    owner, _ = native
    imported = DELIVERY.replace("</process>", '<receiveTask id="Receipt" messageRef="m:Shipment"/></process>')
    imports = {**SOURCES, DELIVERY_PATH: imported}
    xml = ORDER.replace("</collaboration>", f'''
    </collaboration>
    <bpmndi:BPMNDiagram id="ShippingDiagram"><bpmndi:BPMNPlane id="ShippingPlane" bpmnElement="Shipping">
      <bpmndi:BPMNShape id="ImportedNotice" bpmnElement="d:Notice">
        <dc:Bounds xmlns:dc="{DC}" x="40" y="80" width="36" height="36"/>
      </bpmndi:BPMNShape>
      <bpmndi:BPMNEdge id="RequestEdge" bpmnElement="Request" targetElement="ImportedNotice"
          xmlns:di="{DD}">
        <di:waypoint x="40" y="55"/><di:waypoint x="40" y="98"/>
      </bpmndi:BPMNEdge>
    </bpmndi:BPMNPlane></bpmndi:BPMNDiagram>''')
    definition = await create(actor_agent_id=owner.id, title="Synthetic shared delivery process",
        xml=xml, location=MAIN, imports=imports)
    edit = CollaborationEdit(expected_revision=1, participants=[{"id": "Backup", "process_ref": "d:Delivery"}],
        message_flows=[{"id": "Request", "source_ref": "Backup", "target_ref": "d:Receipt"},
            {"id": "Handoff", "source_ref": "Backup", "target_ref": "Recipient"}])

    result = await update_collaboration(definition.code, owner.id, "Shipping", edit)
    collaboration, = result.collaborations
    assert result.revision == 2
    assert [(pool.id, pool.process_ref) for pool in collaboration.participants if pool.process_ref == "d:Delivery"] == [
        ("Recipient", "d:Delivery"), ("Backup", "d:Delivery")]
    assert [(flow.source_ref, flow.target_ref) for flow in collaboration.message_flows] == [
        ("Backup", "d:Receipt"), ("Backup", "Recipient")]
    reopened = await read(definition.code, owner.id, include_imports=True)
    root = parseString(reopened["xml"]).documentElement
    edge, = root.getElementsByTagNameNS(DI, "BPMNEdge")
    assert not edge.hasAttribute("targetElement")
    assert len(edge.getElementsByTagNameNS(DD, "waypoint")) == 2
    assert reopened["imports"] == imports

    for destination, source, error in [
        ("d:Unknown", "Backup", "message flow endpoint"),
        ("d:Receipt", "Sender", "unambiguous pools"),
        ("Backup", "Backup", "unambiguous pools"),
    ]:
        invalid = CollaborationEdit(expected_revision=2, message_flows=[
            {"id": "Request", "source_ref": source, "target_ref": destination}])
        with pytest.raises(ValueError, match=error):
            await update_collaboration(definition.code, owner.id, "Shipping", invalid)
        assert (await read(definition.code, owner.id))["revision"] == 2


def test_a_collaboration_resolves_imported_pools_events_conversations_and_di():
    assert validate_bpmn_document(ORDER, location=MAIN, imports=SOURCES) == ORDER
    selected = validate_bpmn_document(ORDER, "Order", location=MAIN, imports=SOURCES)
    assert "galaris:processRef=\"Order\"" in selected
    assert 'targetRef="d:Notice"' in selected


def test_a_local_call_conversation_resolves_associations_within_the_call_scope():
    xml = f'''<definitions xmlns="{BPMN}" xmlns:c="urn:synthetic:conversation" targetNamespace="urn:synthetic:conversation">
      <collaboration id="Purchasing">
        <participant id="Buyer"/><participant id="Supplier"/><participant id="Observer"/>
        <subConversation id="Purchase">
          <participantRef>Buyer</participantRef><participantRef>Supplier</participantRef>
          <callConversation id="Request" calledCollaborationRef="c:RequestContract">
            <participantRef>Buyer</participantRef><participantRef>Supplier</participantRef>
            <participantAssociation id="RequesterMapping">
              <innerParticipantRef>Requester</innerParticipantRef><outerParticipantRef>c:Buyer</outerParticipantRef>
            </participantAssociation>
          </callConversation>
        </subConversation>
      </collaboration>
      <collaboration id="RequestContract"><participant id="Requester"/><participant id="Responder"/></collaboration>
    </definitions>'''
    assert validate_bpmn_document(xml) == xml
    invalid = xml.replace('<outerParticipantRef>c:Buyer', '<outerParticipantRef>c:Observer')
    with pytest.raises(ValueError, match="Request.*outerParticipantRef.*c:Observer"):
        validate_bpmn_document(invalid)


@pytest.mark.parametrize(("source", "old", "new", "error"), [
    pytest.param(MAIN, 'targetRef="d:Notice"', 'targetRef="d:Unknown"', "message flow endpoint", id="missing-endpoint"),
    pytest.param(MAIN, 'processRef="d:Delivery"', 'processRef="d:Tracking"', "processRef", id="wrong-process-type"),
    pytest.param(MAIN, 'processRef="d:Delivery"', 'processRef="Order"', "distinct pools", id="activity-without-pool"),
    pytest.param(MAIN, 'targetRef="d:Notice"', 'targetRef="Sender"', "distinct pools", id="same-pool"),
    pytest.param(MAIN, 'messageRef="m:Shipment"', 'messageRef="m:ShipmentNotice"', "messageRef", id="wrong-message-type"),
    pytest.param(MAIN, 'calledElement="d:Delivery"', 'calledElement="d:Tracking"', "calledElement", id="wrong-callable-type"),
    pytest.param(MAIN, 'calledCollaborationRef="d:Tracking"', 'calledCollaborationRef="d:Delivery"',
        "calledCollaborationRef", id="wrong-conversation-type"),
    pytest.param(MAIN, '>d:Carrier</innerParticipantRef>', '>d:Delivery</innerParticipantRef>',
        "innerParticipantRef", id="wrong-mapped-participant-type"),
    pytest.param(MAIN, '>d:Carrier</innerParticipantRef>', '>d:Auditor</innerParticipantRef>',
        "Track.*innerParticipantRef.*d:Auditor", id="call-conversation-inner-participant-outside-callee"),
    pytest.param(MAIN, '>Recipient</outerParticipantRef>', '>Observer</outerParticipantRef>',
        "Track.*outerParticipantRef.*Observer", id="call-conversation-outer-participant-outside-call"),
    pytest.param(MAIN, ' calledCollaborationRef="d:Tracking"', '',
        "Track.*calledCollaborationRef", id="call-conversation-mapping-without-callee"),
    pytest.param(MAIN, '<conversationLink id="TrackRecipient" sourceRef="Track" targetRef="d:Notice"/>',
        '<conversationLink id="TrackRecipient" sourceRef="Track" targetRef="d:Carrier"/>',
        "conversation link", id="outside-conversation-link-endpoint"),
    pytest.param(MAIN, 'bpmnElement="d:Delivery"', 'bpmnElement="d:Unknown"', "bpmnElement", id="dangling-diagram"),
    pytest.param(MAIN, '<callConversation id="Track"', '<messageFlow id="Again" sourceRef="Notice" targetRef="d:Notice"/>'
        '<callConversation id="Track"', "at most one incoming Message Flow", id="multiple-flows-to-imported-event"),
    pytest.param(DELIVERY_PATH, '>m:ShipmentNotice</eventDefinitionRef>', '>m:Shipment</eventDefinitionRef>',
        "eventDefinitionRef", id="wrong-event-definition-type"),
    pytest.param(MESSAGES_PATH, '<messageEventDefinition id="ShipmentNotice" messageRef="m:Shipment"/>',
        '<timerEventDefinition id="ShipmentNotice"/>', "message flow endpoint", id="non-message-event"),
    pytest.param(DELIVERY_PATH, 'targetNamespace="urn:synthetic:delivery"', 'targetNamespace="urn:synthetic:other"',
        "does not declare targetNamespace", id="wrong-import-namespace"),
])
def test_imports_report_dangling_references_wrong_types_and_invalid_connections(source, old, new, error):
    files = {MAIN: ORDER, **SOURCES}
    assert old in files[source]
    files[source] = files[source].replace(old, new, 1)
    with pytest.raises(ValueError, match=error):
        validate_bpmn_document(files.pop(MAIN), location=MAIN, imports=files)


def test_relative_imports_are_scoped_to_the_file_and_can_form_a_cycle():
    recursive = DELIVERY.replace('<process id="Delivery">', f'''
        <import importType="{BPMN}" namespace="urn:synthetic:order" location="../models/order.bpmn"/>
        <process id="Delivery"><callActivity id="Return" calledElement="o:Order" xmlns:o="urn:synthetic:order"/>''')
    assert validate_bpmn_document(ORDER, location=MAIN, imports={**SOURCES, DELIVERY_PATH: recursive}) == ORDER
    indirect = ORDER.replace(MESSAGES_IMPORT, "")
    assert validate_bpmn_document(indirect, location=MAIN, imports=SOURCES) == indirect
    with pytest.raises(ValueError, match="messageRef"):
        validate_bpmn_document(indirect, location=MAIN, imports={**SOURCES, DELIVERY_PATH: DELIVERY.replace(MESSAGES_IMPORT, "")})


def test_multiple_files_can_share_a_namespace_when_the_qualified_id_is_unambiguous():
    same_namespace = ORDER.replace('urn:synthetic:delivery', 'urn:synthetic:order')
    additional = DELIVERY.replace('targetNamespace="urn:synthetic:delivery"', 'targetNamespace="urn:synthetic:order"')
    distinct = additional.replace('id="Notice"', 'id="Arrived"')
    valid = same_namespace.replace('targetRef="d:Notice"', 'targetRef="d:Arrived"')
    assert validate_bpmn_document(valid, location=MAIN, imports={**SOURCES, DELIVERY_PATH: distinct}) == valid
    with pytest.raises(ValueError, match="Ambiguous BPMN reference"):
        validate_bpmn_document(same_namespace, location=MAIN, imports={**SOURCES, DELIVERY_PATH: additional})


def test_import_locations_are_required_and_sources_are_never_fetched():
    locationless = ORDER.replace(' location="../delivery/incoming.bpmn"', "").replace(MESSAGES_IMPORT, "")
    supplied = {
        "urn:synthetic:delivery": DELIVERY.replace("../library/messages.bpmn", "https://example.invalid/messages.bpmn"),
        "https://example.invalid/messages.bpmn": MESSAGES,
    }
    with pytest.raises(ValueError, match=r"BPMN 2\.0\.2 XML Schema.*location"):
        validate_bpmn_document(locationless, location=MAIN, imports=supplied)
    qualified = locationless.replace('namespace="urn:synthetic:delivery"', 'namespace="urn:synthetic:delivery" '
        'location="urn:synthetic:delivery"')
    assert validate_bpmn_document(qualified, location=MAIN, imports=supplied) == qualified
    for uri in ("../delivery/incoming.bpmn", "https://example.invalid/delivery.bpmn", "file:///nonexistent/delivery.bpmn"):
        xml = ORDER.replace("../delivery/incoming.bpmn", uri)
        with pytest.raises(ValueError, match="Missing BPMN import source"):
            validate_bpmn_document(xml, location=MAIN, imports={})
    assert validate_bpmn_document(ORDER) == ORDER


def test_import_sources_share_the_same_xml_safety_and_declaration_rules():
    with pytest.raises(ValueError, match="forbidden entities"):
        validate_bpmn_document(ORDER, location=MAIN, imports={**SOURCES, DELIVERY_PATH: '<!DOCTYPE definitions>' + DELIVERY})
    with pytest.raises(ValueError, match="Duplicate BPMN source location"):
        validate_bpmn_document(ORDER, location=MAIN, imports={**SOURCES, "delivery/../delivery/incoming.bpmn": DELIVERY})
    invalid = MESSAGES.replace("<message id=", '<inventedMessage id="Unused"/><message id=', 1)
    with pytest.raises(ValueError, match=r"XML Schema.*library/messages\.bpmn at line \d+.*inventedMessage"):
        validate_bpmn_document(ORDER.replace(MESSAGES_IMPORT, ""), location=MAIN, imports={**SOURCES, MESSAGES_PATH: invalid})
    invalid_flow = DELIVERY.replace("</process>", '<sequenceFlow id="Broken" sourceRef="Notice" targetRef="Carrier"/></process>', 1)
    with pytest.raises(ValueError, match=r"Sequence Flow Broken.*local Flow Node in delivery/incoming\.bpmn"):
        validate_bpmn_document(ORDER, location=MAIN, imports={**SOURCES, DELIVERY_PATH: invalid_flow})


@pytest.mark.asyncio
async def test_authenticated_process_validation_and_revisions_resolve_the_supplied_bpmn_files(client, inference_db, committed_native):
    owner, _ = committed_native
    password = "synthetic-bpmn-validation-password"
    identity = uuid4().hex
    user = UserModel(email=f"bpmn-import-{identity}@example.com", hashed_password=encrypt_password(password), is_active=True)
    privileges = list(await inference_db.scalars(select(Privilege).where(Privilege.code.in_(["PROCESS_READ", "PROCESS_EDIT"]))))
    role = Role(code=f"bpmn-import-{identity}", privileges=privileges)
    inference_db.add_all([user, role])
    await inference_db.flush()
    inference_db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    owner.user_id = user.id
    email, agent_id = user.email, owner.id
    await inference_db.commit()
    login = await client.post("/api/auth/login-json", json={"email": email, "password": password})
    assert login.status_code == 200, login.text
    headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
    path = "/api/processes/internal/validate"
    model = {"xml": ORDER, "location": MAIN, "imports": SOURCES}
    denied = await client.post(path, json=model)
    assert denied.status_code in {401, 403}
    accepted = await client.post(path, headers=headers, json=model)
    assert accepted.status_code == 200, accepted.text
    assert accepted.json()["xml"] == ORDER
    assert [node["id"] for node in accepted.json()["graph"]["nodes"]] == ["Notice", "Verify"]
    incomplete = await client.post(path, headers=headers, json={**model, "imports": {}})
    assert incomplete.status_code == 422 and "Missing BPMN import source" in incomplete.json()["detail"]
    invalid_sources = {**SOURCES, MESSAGES_PATH: MESSAGES.replace("<message id=", '<inventedMessage id="Unused"/><message id=', 1)}
    invalid = await client.post(path, headers=headers, json={**model, "imports": invalid_sources})
    assert invalid.status_code == 422
    assert "XML Schema" in invalid.json()["detail"] and MESSAGES_PATH in invalid.json()["detail"]
    retired_mode = await client.post(path, headers=headers, json={**model, "projection": "model"})
    assert retired_mode.status_code == 422
    retired_export = await client.post("/api/processes/internal/ws-bpel", headers=headers, json={"xml": ORDER})
    assert retired_export.status_code == 404

    indirect = ORDER.replace(MESSAGES_IMPORT, "")
    created = await client.post("/api/processes/internal/definitions", headers=headers, json={
        **model, "xml": indirect, "agent_id": agent_id, "title": "Synthetic delivery collaboration",
        "imports": {**SOURCES, "unrelated.bpmn": f'<definitions xmlns="{BPMN}" targetNamespace="urn:unrelated"/>'},
    })
    assert created.status_code == 201, created.text
    assert (created.json()["imports"], created.json()["location"]) == (SOURCES, MAIN)
    code = created.json()["code"]
    url = f"/api/processes/internal/definitions/{code}"
    invalid = await client.put(url, headers=headers, json={"expected_revision": 1,
        "xml": indirect.replace('targetRef="d:Notice"', 'targetRef="d:Missing"', 1)})
    assert invalid.status_code == 422, invalid.text
    moved_participant = DELIVERY.replace('<participant id="Carrier"/>', '<participant id="CarrierReplacement"/>').replace(
        '<participant id="Auditor"/>', '<participant id="Auditor"/><participant id="Carrier"/>')
    invalid_call = await client.put(url, headers=headers, json={"expected_revision": 1,
        "xml": indirect, "imports": {**SOURCES, DELIVERY_PATH: moved_participant}})
    assert invalid_call.status_code == 422, invalid_call.text
    assert "Track innerParticipantRef" in invalid_call.json()["detail"]
    saved = await client.get(url, headers=headers)
    assert saved.status_code == 200, saved.text
    assert (saved.json()["revision"], saved.json()["xml"], saved.json()["imports"]) == (1, indirect, SOURCES)

    alternate = {**SOURCES, DELIVERY_PATH: DELIVERY.replace('id="Delivery"', 'id="Delivery" name="Receive delivery"')}
    dependency_edit = {"xml": indirect, "expected_revision": 1, "imports": alternate}
    changed = await client.put(url, headers=headers, json=dependency_edit)
    assert changed.status_code == 200, changed.text
    assert (changed.json()["revision"], changed.json()["xml"], changed.json()["imports"], changed.json()["location"]) == (
        2, indirect, alternate, MAIN)
    stale = await client.put(url, headers=headers, json={**dependency_edit, "imports": SOURCES})
    assert stale.status_code == 409, stale.text

    archive = await client.get(f"{url}/history/1", headers=headers)
    assert archive.status_code == 200, archive.text
    assert (archive.json()["detail"]["location"], archive.json()["detail"]["imports"]) == (MAIN, SOURCES)
    assert archive.json()["diff"]["import_changes"] == {
        "added": [], "removed": [], "modified": [DELIVERY_PATH], "location_changed": False,
    }
    unlisted_sources = await client.get(f"{url}/history", headers=headers)
    assert unlisted_sources.status_code == 200, unlisted_sources.text
    assert all("imports" not in entry for entry in unlisted_sources.json()["items"])

    renamed = indirect.replace('<collaboration id="Shipping">', '<collaboration id="Shipping" name="Delivery process">')
    edited = await client.put(url, headers=headers, json={"expected_revision": 2, "xml": renamed})
    assert edited.status_code == 200, edited.text
    assert (edited.json()["revision"], edited.json()["xml"], edited.json()["imports"]) == (3, renamed, alternate)
    structured = await client.patch(f"{url}/collaborations/Shipping", headers=headers,
        json={"expected_revision": 3, "name": "Shipping collaboration"})
    assert structured.status_code == 200, structured.text
    assert structured.json()["revision"] == 4
    after_patch = await client.get(url, headers=headers)
    assert after_patch.json()["imports"] == alternate

    standalone = f'''<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:standalone">
      <process id="Order"><startEvent id="start"/><endEvent id="end"/>
        <sequenceFlow id="finish" sourceRef="start" targetRef="end"/>
      </process>
    </definitions>'''
    removed = await client.put(url, headers=headers, json={"expected_revision": 4, "xml": standalone})
    assert removed.status_code == 200, removed.text
    assert (removed.json()["revision"], removed.json()["imports"]) == (5, {})
    assert removed.json()["location"] == MAIN
    restored = await client.post(f"{url}/restore", headers=headers,
        json={"revision": 1, "expected_revision": 5})
    assert restored.status_code == 200, restored.text
    assert (restored.json()["revision"], restored.json()["xml"], restored.json()["imports"]) == (6, indirect, SOURCES)


@pytest.mark.asyncio
async def test_a_run_keeps_its_sources_even_after_the_definition_revision_is_deleted(db, native):
    owner, outsider = native
    standalone = f'''<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:standalone">
      {MESSAGES_IMPORT}
      <process id="Independent" isExecutable="true">
        <documentation>Synthetic native process with a retained message definition.</documentation>
        <startEvent id="opened"/><endEvent id="finished"/>
        <sequenceFlow id="complete" sourceRef="opened" targetRef="finished"/>
      </process>
    </definitions>'''
    original = {MESSAGES_PATH: MESSAGES}
    record = await create(actor_agent_id=owner.id, title="Synthetic snapshot", xml=standalone, location=MAIN, imports=original)
    with pytest.raises(PermissionError):
        await read(record.code, outsider.id)
    with pytest.raises(PermissionError):
        await revision_detail(record.code, outsider.id, 1)
    first = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={},
        idempotency_key="original-imported-messages")
    modified = {MESSAGES_PATH: MESSAGES.replace('<message id="Shipment"/>', '<message id="Shipment" name="Shipment update"/>')}
    revised = await update(record.code, owner.id, expected_revision=1, xml=standalone, location=MAIN, imports=modified)
    assert revised["revision"] == 2
    second = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={},
        idempotency_key="revised-imported-messages")
    await delete_revision(record.code, owner.id, 1)
    await process_service.process_start_jobs(engine_code="galaris")
    for response, imports, revision in ((first, original, 1), (second, modified, 2)):
        run = await db.get(ProcessRun, response.run_id, populate_existing=True)
        snapshot = run.launch_snapshot["definition"]
        assert (snapshot["revision"], snapshot["location"], snapshot["imports"]) == (revision, MAIN, imports)
        assert (await finish_run(db, response.run_id)).status == "success"
