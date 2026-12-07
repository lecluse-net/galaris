"""A Process retains its BPMN collaboration and edits only the selected graph."""

from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import process_service
from app.process.bpmn import BPMN, DC, DD, DI, GALARIS, DiagramPoint, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.bpmn_collaboration import CollaborationEdit, edit_collaboration, message_routes, read_collaborations
from app.process.bpmn_document import edit_document_graph, select_document_process, select_model_document
from app.process.models import ProcessDefinitionRevision, ProcessRun
from app.process.native_definitions import (DefinitionConflictError, collaborations, create, read, restore, update,
                                            update_collaboration, validate_bpmn_document)
from app.process.native_runs import inspect_run
from app.process.native_sharing import grant_agent
from app.process.wait_events import MessageReference

from .test_native_bpmn import finish_run, native as native
from .test_bpmn_activity_flows import dispatch_xml


COLLABORATION = f"""
<bpmn:definitions xmlns:bpmn="{BPMN}" xmlns:tns="urn:synthetic:orders"
    xmlns:bpmndi="{DI}" xmlns:dc="{DC}" xmlns:di="{DD}" targetNamespace="urn:synthetic:orders">
  <bpmn:message id="OrderMessage" name="Order"/>
  <bpmn:process id="Intake" name="Intake Process" isExecutable="true">
    <bpmn:documentation>Selected participant instructions.</bpmn:documentation>
    <bpmn:startEvent id="opened" name="Opened"/>
    <bpmn:subProcess id="dispatch"><bpmn:documentation>Dispatch annotations.</bpmn:documentation></bpmn:subProcess>
    <bpmn:endEvent id="registered" name="Registered"/>
    <bpmn:sequenceFlow id="register" sourceRef="opened" targetRef="dispatch"/>
    <bpmn:sequenceFlow id="record" sourceRef="dispatch" targetRef="registered"/>
  </bpmn:process>
  <bpmn:process id="Buyer" name="Buyer Process" isExecutable="true">
    <bpmn:startEvent id="sent"/>
    <bpmn:receiveTask id="receive" messageRef="tns:OrderMessage"/>
    <bpmn:endEvent id="confirmed"/>
    <bpmn:sequenceFlow id="first" sourceRef="sent" targetRef="receive"/>
    <bpmn:sequenceFlow id="second" sourceRef="receive" targetRef="confirmed"/>
  </bpmn:process>
  <bpmn:collaboration id="OrderExchange">
    <bpmn:participant id="Operator" processRef="tns:Intake" name="Operator"/>
    <bpmn:participant id="Customer" processRef="tns:Buyer" name="Customer"/>
    <bpmn:messageFlow id="Notice" sourceRef="tns:dispatch" targetRef="tns:receive" messageRef="tns:OrderMessage"/>
  </bpmn:collaboration>
  <bpmndi:BPMNDiagram id="Overview">
    <bpmndi:BPMNPlane id="OverviewPlane" bpmnElement="tns:OrderExchange">
      <bpmndi:BPMNShape id="CustomerShape" bpmnElement="tns:Customer"><dc:Bounds x="0" y="0" width="700" height="150"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="OperatorShape" bpmnElement="tns:Operator"><dc:Bounds x="0" y="180" width="700" height="170"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="ReceiveShape" bpmnElement="tns:receive"><dc:Bounds x="500" y="45" width="100" height="70"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="OverviewOpened" bpmnElement="tns:opened"><dc:Bounds x="55" y="240" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="OverviewDispatch" bpmnElement="tns:dispatch"><dc:Bounds x="380" y="225" width="100" height="70"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="OverviewRegistered" bpmnElement="tns:registered"><dc:Bounds x="510" y="240" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNEdge id="NoticeEdge" bpmnElement="tns:Notice"><di:waypoint x="430" y="225"/><di:waypoint x="550" y="115"/></bpmndi:BPMNEdge>
    </bpmndi:BPMNPlane>
  </bpmndi:BPMNDiagram>
  <bpmndi:BPMNDiagram id="IntakeDetail">
    <bpmndi:BPMNPlane id="IntakePlane" bpmnElement="tns:Intake">
      <bpmndi:BPMNShape id="OpenedShape" bpmnElement="tns:opened"><dc:Bounds x="60" y="70" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="DispatchShape" bpmnElement="tns:dispatch"><dc:Bounds x="310" y="55" width="100" height="70"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="RegisteredShape" bpmnElement="tns:registered"><dc:Bounds x="420" y="70" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNEdge id="RegisterEdge" bpmnElement="tns:register"><di:waypoint x="96" y="88"/><di:waypoint x="310" y="88"/></bpmndi:BPMNEdge>
      <bpmndi:BPMNEdge id="RecordEdge" bpmnElement="tns:record"><di:waypoint x="410" y="88"/><di:waypoint x="420" y="88"/></bpmndi:BPMNEdge>
    </bpmndi:BPMNPlane>
  </bpmndi:BPMNDiagram>
</bpmn:definitions>
"""


def by_id(xml, identity):
    return next(node for node in ET.fromstring(xml).iter() if node.get("id") == identity)


MODEL_DOCUMENT = (COLLABORATION
    .replace('xmlns:tns=', 'xmlns:vendor="urn:synthetic:vendor" xmlns:tns=', 1)
    .replace('<bpmn:subProcess id="dispatch"><bpmn:documentation>Dispatch annotations.</bpmn:documentation></bpmn:subProcess>',
        '''<bpmn:task id="dispatch" name="Dispatch">
          <bpmn:extensionElements><vendor:target id="Intake"/></bpmn:extensionElements>
          <bpmn:incoming>register</bpmn:incoming><bpmn:outgoing>record</bpmn:outgoing>
        </bpmn:task>'''))

ACTIVITY_ROUTING = dispatch_xml({"chosen": "true()", "fallback": "false()"}, default=True)


def test_model_selection_keeps_the_document_and_distinguishes_standard_ids_from_extension_attributes():
    assert select_model_document(MODEL_DOCUMENT) == MODEL_DOCUMENT
    selected = select_model_document(MODEL_DOCUMENT, "Intake")
    root = ET.fromstring(selected)
    assert root.get(f"{{{GALARIS}}}processRef") == "Intake"
    assert root.find(".//{urn:synthetic:vendor}target").get("id") == "Intake"
    for element in ("Buyer", "OrderExchange", "IntakeDetail"):
        assert ET.tostring(by_id(selected, element)) == ET.tostring(by_id(MODEL_DOCUMENT, element))
    with pytest.raises(ValueError, match="globally unique"):
        select_model_document(MODEL_DOCUMENT.replace('id="registered"', 'id="Intake"', 1))
    with pytest.raises(ValueError, match="Unknown BPMN process"):
        select_model_document(MODEL_DOCUMENT, "Missing")


@pytest.mark.asyncio
async def test_legacy_xml_remains_readable_with_process_permissions(db, native):
    owner, reader = native
    with pytest.raises(ValueError, match="requires instructions"):
        await create(actor_agent_id=owner.id, title="Synthetic collaboration", xml=MODEL_DOCUMENT, process_ref="Intake")
    record = await create(actor_agent_id=owner.id, title="Synthetic collaboration",
        xml=COLLABORATION, process_ref="Intake")
    legacy_xml = select_model_document(MODEL_DOCUMENT, "Intake")
    revision = (await db.scalars(select(ProcessDefinitionRevision)
        .where(ProcessDefinitionRevision.process_id == record.id))).one()
    record.bpmn_xml = revision.bpmn_xml = legacy_xml
    await db.commit()
    assert record.document_id is None
    baseline = await read(record.code, owner.id, allow_uncompiled=True)
    assert baseline["graph"] is None
    with pytest.raises(PermissionError):
        await read(record.code, reader.id, allow_uncompiled=True)
    await grant_agent(record.code, owner.id, reader.id)
    draft = baseline["xml"].replace('name="Dispatch"', 'name="Ship order"', 1)
    with pytest.raises(PermissionError):
        await update(record.code, reader.id, expected_revision=1, xml=draft)
    with pytest.raises(ValueError, match="requires instructions"):
        await update(record.code, owner.id, expected_revision=1, xml=draft)
    with pytest.raises(ValueError, match="requires instructions"):
        await restore(record.code, owner.id, revision=1, expected_revision=1)
    stored = await read(record.code, reader.id, allow_uncompiled=True)
    assert (stored["revision"], stored["xml"], stored["graph"]) == (1, legacy_xml, None)
    with pytest.raises(ValueError, match="requires instructions"):
        await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.process_id == record.id)) is None


@pytest.mark.parametrize(("invalid", "error"), [
    pytest.param(MODEL_DOCUMENT.replace(' targetNamespace="urn:synthetic:orders"', ''), "targetNamespace", id="missing-namespace"),
    pytest.param(MODEL_DOCUMENT.replace('id="registered"', 'id="9registered"'), "identifier", id="invalid-id"),
    pytest.param(MODEL_DOCUMENT.replace('id="registered"', 'id=" opened "'), "globally unique", id="duplicate-normalized-id"),
    pytest.param(MODEL_DOCUMENT.replace('isExecutable="true"', 'isExecutable="yes"', 1), "isExecutable", id="invalid-boolean"),
    pytest.param(MODEL_DOCUMENT.replace('isExecutable="true"', 'processType="Public" isExecutable="true"', 1),
        "public", id="public-executable"),
    pytest.param(MODEL_DOCUMENT.replace('targetRef="tns:receive"', 'targetRef="tns:Operator"'),
        "distinct", id="same-pool-message-flow"),
    pytest.param(MODEL_DOCUMENT.replace('sourceRef="tns:dispatch"', 'sourceRef="tns:opened"'),
        "message flow endpoint", id="start-event-as-message-source"),
    pytest.param(MODEL_DOCUMENT.replace('targetRef="registered"', '', 1),
        r"BPMN 2\.0\.2 XML Schema.*targetRef", id="missing-sequence-target"),
    pytest.param(MODEL_DOCUMENT.replace("<bpmn:work", "<bpmn:inventedActivity", 1)
        .replace("</bpmn:task>", "</bpmn:inventedActivity>", 1),
        r"BPMN 2\.0\.2 XML Schema.*inventedActivity", id="unknown-bpmn-element"),
    pytest.param(MODEL_DOCUMENT.replace('<dc:Bounds x="55" y="240" width="36" height="36"/>', "", 1),
        r"BPMN 2\.0\.2 XML Schema.*Bounds", id="missing-shape-bounds"),
    pytest.param(MODEL_DOCUMENT.replace('targetRef="registered"', 'targetRef="OrderMessage"', 1),
        r"BPMN Sequence Flow record.*target must reference a local Flow Node", id="message-as-sequence-target"),
    pytest.param(MODEL_DOCUMENT.replace('targetRef="registered"', 'targetRef="receive"', 1),
        r"BPMN Sequence Flow record.*same Process", id="between-processes"),
    pytest.param(MODEL_DOCUMENT.replace('sourceRef="dispatch" targetRef="registered"', 'sourceRef="registered" targetRef="dispatch"', 1),
        r"BPMN Sequence Flow record.*End Event cannot be the source", id="end-as-sequence-source"),
    pytest.param(MODEL_DOCUMENT.replace('targetRef="registered"', 'targetRef="opened"', 1),
        r"BPMN Sequence Flow record.*Start Event or Boundary Event cannot be the target", id="start-as-sequence-target"),
    pytest.param(COLLABORATION.replace('<bpmn:subProcess id="dispatch">', '<bpmn:subProcess id="dispatch" triggeredByEvent="true">', 1),
        r"BPMN Sequence Flow register.*Event Sub-Process cannot be connected", id="event-subprocess-as-sequence-target"),
    pytest.param(COLLABORATION.replace('<bpmn:subProcess id="dispatch">', '<bpmn:subProcess id="dispatch" isForCompensation="true">', 1),
        r"BPMN Sequence Flow register.*Compensation Activity cannot be connected", id="compensation-activity-as-sequence-target"),
    pytest.param(ACTIVITY_ROUTING.replace('default="fallback"', 'default="enter"'),
        r"BPMN Activity review.*default.*outgoing Sequence Flow", id="activity-default-points-to-incoming-flow"),
    pytest.param(dispatch_xml({"chosen": "true()"}),
        r"BPMN Sequence Flow chosen.*another outgoing", id="condition-on-only-activity-output"),
    pytest.param(ACTIVITY_ROUTING.replace('<sequenceFlow id="enter" sourceRef="start" targetRef="review"/>',
        '<sequenceFlow id="enter" sourceRef="start" targetRef="review"><conditionExpression>true()</conditionExpression></sequenceFlow>'),
        r"BPMN Sequence Flow enter.*Start Event.*condition", id="conditional-start-output"),
])
def test_invalid_bpmn_is_rejected(invalid, error):
    with pytest.raises(ValueError, match=error):
        validate_bpmn_document(invalid)


@pytest.mark.parametrize("gateway", ["parallelGateway", "eventBasedGateway"])
def test_schema_valid_gateways_reject_conditional_outputs_in_the_model(gateway):
    xml = ACTIVITY_ROUTING.replace('<task id="review" default="fallback">', f'<{gateway} id="review">', 1).replace(
        '</task>', f'</{gateway}>', 1)
    with pytest.raises(ValueError, match=r"BPMN Sequence Flow chosen.*Gateway.*condition"):
        validate_bpmn_document(xml)


def test_default_condition_is_preserved_without_creating_a_conditional_split():
    xml = dispatch_xml({"fallback": "false()"}, default=True)
    assert validate_bpmn_document(xml) == xml


def test_schema_uses_the_installed_version_and_keeps_xml_and_extension_content():
    xml = '<?xml version="1.0" encoding="ISO-8859-1"?>' + MODEL_DOCUMENT.lstrip().replace(
        "<bpmn:definitions", '<bpmn:definitions xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" '
        'xsi:schemaLocation="http://www.omg.org/spec/BPMN/20100524/MODEL file:///missing/schema.xsd"', 1,
    ).replace("Selected participant instructions.", "Réception de la demande.")
    assert validate_bpmn_document(xml) == xml
    with pytest.raises(ValueError, match=r"XML Schema.*line \d+.*targetRef"):
        validate_bpmn_document(xml.replace('targetRef="registered"', '', 1))


@pytest.mark.parametrize("with_diagram", [False, True])
def test_start_and_end_can_connect_to_the_parent_flow_on_an_expanded_subprocess_boundary(with_diagram):
    diagram = '''
      <bpmndi:BPMNDiagram id="Diagram"><bpmndi:BPMNPlane id="Plane" bpmnElement="Main">
        <bpmndi:BPMNShape id="SubShape" bpmnElement="Nested" isExpanded="true">
          <dc:Bounds x="100" y="100" width="300" height="150"/>
        </bpmndi:BPMNShape>
        <bpmndi:BPMNShape id="StartShape" bpmnElement="InsideStart">
          <dc:Bounds x="82" y="157" width="36" height="36"/>
        </bpmndi:BPMNShape>
        <bpmndi:BPMNShape id="EndShape" bpmnElement="InsideEnd">
          <dc:Bounds x="382" y="157" width="36" height="36"/>
        </bpmndi:BPMNShape>
      </bpmndi:BPMNPlane></bpmndi:BPMNDiagram>
    ''' if with_diagram else ""
    xml = f'''<definitions xmlns="{BPMN}" xmlns:bpmndi="{DI}" xmlns:dc="{DC}" targetNamespace="urn:synthetic:expanded">
      <process id="Main">
        <startEvent id="Begin"/>
        <subProcess id="Nested">
          <startEvent id="InsideStart"/><task id="Work"/><endEvent id="InsideEnd"/>
          <sequenceFlow id="BeginWork" sourceRef="InsideStart" targetRef="Work"/>
          <sequenceFlow id="FinishWork" sourceRef="Work" targetRef="InsideEnd"/>
        </subProcess>
        <endEvent id="Done"/>
        <sequenceFlow id="Enter" sourceRef="Begin" targetRef="InsideStart"/>
        <sequenceFlow id="Leave" sourceRef="InsideEnd" targetRef="Done"/>
      </process>{diagram}
    </definitions>'''
    assert validate_bpmn_document(xml) == xml
    with pytest.raises(ValueError, match=r"Enter.*same Process"):
        validate_bpmn_document(xml.replace('targetRef="InsideStart"', 'targetRef="Work"', 1))
    with pytest.raises(ValueError, match=r"Enter.*same Process"):
        validate_bpmn_document(xml.replace('<subProcess id="Nested">', '<subProcess id="Nested" triggeredByEvent="true">', 1))
    if with_diagram:
        with pytest.raises(ValueError, match=r"Enter.*boundary of its expanded Sub-Process"):
            validate_bpmn_document(xml.replace('x="82"', 'x="162"', 1))
        with pytest.raises(ValueError, match=r"Leave.*boundary of its expanded Sub-Process"):
            validate_bpmn_document(xml.replace('x="382"', 'x="300"', 1))


def test_sequence_flow_cannot_target_a_boundary_event():
    xml = COLLABORATION.replace('<bpmn:sequenceFlow id="record"', '''
      <bpmn:boundaryEvent id="Expired" attachedToRef="dispatch">
        <bpmn:timerEventDefinition><bpmn:timeDuration>PT5M</bpmn:timeDuration></bpmn:timerEventDefinition>
      </bpmn:boundaryEvent>
      <bpmn:sequenceFlow id="record"''', 1)
    boundary_flow = xml.replace('sourceRef="dispatch" targetRef="registered"', 'sourceRef="Expired" targetRef="registered"')
    assert validate_bpmn_document(boundary_flow) == boundary_flow
    with pytest.raises(ValueError, match=r"record.*Boundary Event cannot be the target"):
        validate_bpmn_document(xml.replace('targetRef="registered"', 'targetRef="Expired"', 1))


def test_model_edits_do_not_add_new_copies_of_historical_invalid_sequence_flows():
    invalid = '<bpmn:sequenceFlow sourceRef="dispatch" targetRef="receive"/>'
    legacy = COLLABORATION.replace('<bpmn:sequenceFlow id="record" sourceRef="dispatch" targetRef="registered"/>', invalid)
    renamed = legacy.replace('name="Intake Process"', 'name="Renamed intake"')
    assert validate_bpmn_document(renamed, previous_xml=legacy) == renamed
    with pytest.raises(ValueError, match=r"Sequence Flow dispatch → receive.*same Process"):
        validate_bpmn_document(renamed.replace(invalid, invalid + invalid, 1), previous_xml=legacy)
    repaired = renamed.replace(invalid, '<bpmn:sequenceFlow sourceRef="dispatch" targetRef="registered"/>', 1)
    assert validate_bpmn_document(repaired) == repaired


@pytest.mark.asyncio
async def test_legacy_revision_can_be_read_repaired_and_restored(db, native):
    owner, _ = native
    bounds = '<dc:Bounds x="55" y="240" width="36" height="36"/>'
    invalid = COLLABORATION.replace(bounds, "", 1)
    with pytest.raises(ValueError, match=r"XML Schema.*Bounds"):
        await create(actor_agent_id=owner.id, title="Invalid synthetic diagram", xml=invalid, process_ref="Intake")
    record = await create(actor_agent_id=owner.id, title="Synthetic historical diagram", xml=COLLABORATION, process_ref="Intake")
    with pytest.raises(ValueError, match=r"XML Schema.*Bounds"):
        await update(record.code, owner.id, expected_revision=1, xml=invalid, process_ref="Intake")
    unchanged = await read(record.code, owner.id)
    assert (unchanged["revision"], unchanged["xml"]) == (1, record.bpmn_xml)
    assert record.bpmn_xml is not None
    legacy = record.bpmn_xml.replace(bounds, "", 1)
    history = (await db.scalars(select(ProcessDefinitionRevision).where(ProcessDefinitionRevision.process_id == record.id))).one()
    record.bpmn_xml = history.bpmn_xml = legacy
    await db.commit()
    original = await read(record.code, owner.id)
    with pytest.raises(ValueError, match=r"XML Schema.*Bounds"):
        validate_bpmn_document(original["xml"])
    patch = CollaborationEdit(expected_revision=1, name="Reviewed collaboration")
    with pytest.raises(ValueError, match=r"XML Schema.*Bounds"):
        await update_collaboration(record.code, owner.id, "OrderExchange", patch)
    rejected = await read(record.code, owner.id)
    assert (rejected["revision"], rejected["xml"]) == (1, original["xml"])
    fixed = await update(record.code, owner.id, expected_revision=1, xml=COLLABORATION,
        process_ref="Intake")
    assert fixed["revision"] == 2 and validate_bpmn_document(fixed["xml"]) == fixed["xml"]
    patch.expected_revision = 2
    edited = await update_collaboration(record.code, owner.id, "OrderExchange", patch)
    assert (edited.revision, edited.collaborations[0].name) == (3, "Reviewed collaboration")
    restored = await restore(record.code, owner.id, revision=1, expected_revision=3)
    assert (restored["revision"], restored["xml"]) == (4, original["xml"])
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, launched.run_id)).status == "success"


@pytest.mark.asyncio
async def test_editing_a_saved_model_preserves_unchanged_legacy_connections(db, native):
    owner, _ = native
    legacy = COLLABORATION.replace('targetRef="tns:receive"', 'targetRef="tns:Operator"')
    record = await create(actor_agent_id=owner.id, title="Synthetic legacy collaboration", xml=legacy, process_ref="Intake")
    baseline = await read(record.code, owner.id)
    draft = baseline["xml"].replace('name="Intake Process"', 'name="Updated intake"')
    saved = await update(record.code, owner.id, expected_revision=1, xml=draft)
    assert saved["xml"] == draft and saved["revision"] == 2
    with pytest.raises(ValueError, match="message flow endpoint"):
        validate_bpmn_document(draft.replace('sourceRef="tns:dispatch"', 'sourceRef="tns:opened"'), previous_xml=draft)
    assert (await read(record.code, owner.id))["revision"] == 2


def test_model_keeps_unresolved_endpoints_from_a_declared_bpmn_import():
    xml = (COLLABORATION.replace('xmlns:tns=', 'xmlns:delivery="urn:synthetic:delivery" xmlns:tns=', 1)
        .replace('<bpmn:message id=', '<bpmn:import namespace="urn:synthetic:delivery" '
            f'importType="{BPMN}" location="delivery.bpmn"/><bpmn:message id=', 1)
        .replace('targetRef="tns:receive"', 'targetRef="delivery:receive"'))
    assert validate_bpmn_document(xml) == xml
    declared = xml.replace('xmlns:delivery=', 'xmlns:absent="urn:synthetic:absent" xmlns:delivery=', 1)
    with pytest.raises(ValueError, match="Invalid BPMN message flow endpoint"):
        validate_bpmn_document(declared.replace('targetRef="delivery:receive"', 'targetRef="absent:receive"'))
    with pytest.raises(ValueError, match=r"BPMN 2\.0\.2 XML Schema.*targetRef"):
        validate_bpmn_document(xml.replace('targetRef="delivery:receive"', 'targetRef="absent:receive"'))
    with pytest.raises(ValueError, match="Invalid BPMN message flow endpoint"):
        validate_bpmn_document(xml.replace(f'importType="{BPMN}"', 'importType="http://www.w3.org/2001/XMLSchema"'))


def test_diagram_can_show_one_process_in_a_pool_without_a_boundary():
    xml = (COLLABORATION.replace(
        '<bpmn:participant id="Customer" processRef="tns:Buyer" name="Customer"/>', '')
        .replace('<bpmndi:BPMNShape id="CustomerShape" bpmnElement="tns:Customer">'
            '<dc:Bounds x="0" y="0" width="700" height="150"/></bpmndi:BPMNShape>', ''))
    assert validate_bpmn_document(xml) == xml
    with pytest.raises(ValueError, match="distinct pools"):
        validate_bpmn_document(xml.replace('<dc:Bounds x="500" y="45"', '<dc:Bounds x="500" y="225"'))


@pytest.mark.asyncio
@pytest.mark.parametrize("declaration", ['isExecutable="false"', 'isExecutable=" 0 "', 'processType="Public"'])
async def test_non_executable_xml_cannot_create_a_process(db, native, declaration):
    owner, _ = native
    xml = f'''<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:documentation">
      <process id="Documentation" {declaration}>
        <startEvent id="opened"/><endEvent id="closed"/>
        <sequenceFlow id="complete" sourceRef="opened" targetRef="closed"/>
      </process>
    </definitions>'''
    assert [node.id for node in compile_bpmn(xml).nodes] == ["opened", "closed"]
    with pytest.raises(ValueError, match="must be executable"):
        await create(actor_agent_id=owner.id, title="Synthetic documentation", xml=xml)


@pytest.mark.parametrize(("entry", "step"), [
    ("<startEvent id='opened'><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></startEvent>", ""),
    ("<startEvent id='opened'><conditionalEventDefinition><condition>true()</condition></conditionalEventDefinition></startEvent>", ""),
    ("<startEvent id='opened'/>", "<intermediateCatchEvent id='wait'><conditionalEventDefinition>"
        "<condition>true()</condition></conditionalEventDefinition></intermediateCatchEvent>"),
], ids=["scheduled-start", "conditional-start", "conditional-wait"])
def test_unsupported_triggers_are_rejected_on_import(entry, step):
    path = ('<sequenceFlow id="enter" sourceRef="opened" targetRef="wait"/>'
        '<sequenceFlow id="finish" sourceRef="wait" targetRef="done"/>' if step else
        '<sequenceFlow id="finish" sourceRef="opened" targetRef="done"/>')
    xml = f'''<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:process">
      <process id="Review" isExecutable="true">{entry}{step}<endEvent id="done"/>{path}</process></definitions>'''
    with pytest.raises(ValueError, match="(?i)unsupported"):
        compile_bpmn(xml)


@pytest.mark.parametrize("executable", ["true", " 1 "])
def test_multiple_processes_require_selection_unless_only_one_is_executable(executable):
    with pytest.raises(ValueError, match="Select a BPMN process: Intake, Buyer"):
        compile_bpmn(COLLABORATION)
    with pytest.raises(ValueError, match="Unknown BPMN process"):
        compile_bpmn(COLLABORATION, process_ref="WrongProcess")
    graph = compile_bpmn(COLLABORATION.replace('isExecutable="true"', f'isExecutable="{executable}"', 1)
        .replace('id="Buyer" name="Buyer Process" isExecutable="true"',
            'id="Buyer" name="Buyer Process" isExecutable="false"'))
    assert [node.id for node in graph.nodes] == ["opened", "dispatch", "registered"]
    assert (graph.node("opened").x, graph.node("opened").y) == (60, 70)


def test_editing_a_single_process_preserves_other_bpmn_declarations():
    xml = f'''<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:orders">
      <category id="OrderCategory"><categoryValue value="Sample order"/></category>
      <process id="Order" isExecutable="true">
        <startEvent id="opened"/><endEvent id="closed"/>
        <sequenceFlow id="finish" sourceRef="opened" targetRef="closed"/>
      </process>
    </definitions>'''
    graph = compile_bpmn(xml)
    graph.node("opened").title = "Receive order"
    saved = edit_document_graph(xml, graph, "orders")
    assert by_id(saved, "opened").get("name") == "Receive order"
    assert ET.tostring(by_id(saved, "OrderCategory")) == ET.tostring(by_id(xml, "OrderCategory"))


@pytest.mark.parametrize("preserve_collaboration", [False, True])
def test_graphical_edits_round_trip_through_bpmn_di(preserve_collaboration):
    if preserve_collaboration:
        xml, graph = select_document_process(COLLABORATION, "Intake")
    else:
        graph = compile_bpmn(COLLABORATION, process_ref="Intake")
        xml = to_bpmn(graph)
    graph.node("dispatch").diagram_width = 232
    flow = graph.outgoing("dispatch")[0]
    flow.waypoints = [DiagramPoint(x=x, y=y) for x, y in [(542, 90), (558, 90), (558, 144), (620, 144)]]
    saved = edit_document_graph(xml, graph, "orders")
    validate_bpmn_document(saved)
    reopened = compile_bpmn(saved)
    assert reopened.node("dispatch").diagram_width == 232
    assert reopened.outgoing("dispatch")[0] == flow
    shape = by_id(saved, "DispatchShape" if preserve_collaboration else "Shape_dispatch")
    bounds = shape.find(f"{{{DC}}}Bounds")
    assert bounds is not None and float(bounds.attrib["width"]) == 232
    if preserve_collaboration:
        assert ET.tostring(by_id(saved, "Buyer")) == ET.tostring(by_id(xml, "Buyer"))
    reopened.outgoing("dispatch")[0].waypoints = None
    reset = edit_document_graph(saved, reopened, "orders")
    validate_bpmn_document(reset)
    assert compile_bpmn(reset).outgoing("dispatch")[0].waypoints is None


@pytest.mark.parametrize("document_language", ["http://www.w3.org/1999/XPath", "urn:synthetic:expression"])
def test_graph_edit_preserves_correlation_declarations_and_subscriptions(document_language):
    xml = COLLABORATION.replace('<bpmn:process id="Intake"', '''
      <bpmn:correlationProperty id="OrderNumber">
        <bpmn:correlationPropertyRetrievalExpression messageRef="tns:OrderMessage">
          <bpmn:messagePath>string(/order/number)</bpmn:messagePath>
        </bpmn:correlationPropertyRetrievalExpression>
      </bpmn:correlationProperty>
      <bpmn:process id="Intake"''', 1).replace('</bpmn:process>', '''
        <bpmn:correlationSubscription id="LookupOrder" xmlns:key="urn:synthetic:orders" correlationKeyRef="key:OrderKey">
          <bpmn:correlationPropertyBinding correlationPropertyRef="tns:OrderNumber">
            <bpmn:dataPath language="http://www.w3.org/1999/XPath">'TEST-42'</bpmn:dataPath>
          </bpmn:correlationPropertyBinding>
        </bpmn:correlationSubscription>
      </bpmn:process>''', 1).replace('</bpmn:collaboration>', '''
        <bpmn:conversation id="OrderConversation">
          <bpmn:participantRef>tns:Operator</bpmn:participantRef>
          <bpmn:participantRef>tns:Customer</bpmn:participantRef>
          <bpmn:messageFlowRef>tns:Notice</bpmn:messageFlowRef>
          <bpmn:correlationKey id="OrderKey"><bpmn:correlationPropertyRef>tns:OrderNumber</bpmn:correlationPropertyRef></bpmn:correlationKey>
        </bpmn:conversation>
      </bpmn:collaboration>''', 1).replace("targetNamespace=", f'expressionLanguage="{document_language}" targetNamespace=', 1)
    saved, graph = select_document_process(xml, "Intake")
    graph.nodes.append(Node(id="review", kind="subprocess", title="Review", body=Workflow(
        token_semantics="bpmn", nodes=[], flows=[])))
    graph.outgoing("opened")[0].target = "review"
    graph.flows.append(Flow(id="complete_review", source="review", target="dispatch"))
    edited = edit_document_graph(saved, graph, "workflow")
    for identity in ("LookupOrder", "OrderConversation", "OrderNumber"):
        assert ET.tostring(by_id(edited, identity)) == ET.tostring(by_id(xml, identity))
    top_level_children = list(by_id(edited, "Intake"))
    assert top_level_children[-1].get("id") == "LookupOrder"
    assert compile_bpmn(edited) == graph
    correlation = read_collaborations(edited, 2).correlation
    assert correlation == read_collaborations(saved, 1).correlation
    property_reference = {"id": "OrderNumber", "namespace": "urn:synthetic:orders"}
    property_, = correlation.properties
    assert property_.id == "OrderNumber"
    assert [item.model_dump() for item in property_.retrievals] == [{
        "message_ref": {"id": "OrderMessage", "namespace": "urn:synthetic:orders"},
        "message_path": {"text": "string(/order/number)", "language": document_language},
    }]
    key, = correlation.keys
    assert (key.id, key.owner_ref) == ("OrderKey", "OrderConversation")
    assert [item.model_dump() for item in key.property_refs] == [property_reference]
    subscription, = correlation.subscriptions
    assert (subscription.id, subscription.process_ref) == ("LookupOrder", "Intake")
    assert subscription.key_ref.model_dump() == {"id": "OrderKey", "namespace": "urn:synthetic:orders"}
    assert [item.model_dump() for item in subscription.bindings] == [{
        "property_ref": property_reference,
        "data_path": {"text": "'TEST-42'", "language": "http://www.w3.org/1999/XPath"},
    }]
    message = MessageReference(namespace="urn:synthetic:orders", id="OrderMessage")
    if document_language.endswith("XPath"):
        route, = message_routes(edited, "dispatch", message)
        key, = route.correlation_keys
        assert key.id == "OrderKey" and key.fields[0].data_path is None
    else:
        with pytest.raises(ValueError, match="Notice: BPMN CorrelationKey delivery"):
            message_routes(edited, "dispatch", message)
    other = edited.replace("<bpmn:messageFlowRef>tns:Notice</bpmn:messageFlowRef>",
        '<bpmn:messageFlowRef xmlns:foreign="urn:synthetic:other">foreign:Notice</bpmn:messageFlowRef>', 1)
    route, = message_routes(other, "dispatch", message)
    assert route.flow == "Notice" and route.correlation_keys == []


@pytest.mark.asyncio
async def test_edit_revision_and_execution_preserve_the_collaboration(db, native):
    owner, _ = native
    definition = await create(actor_agent_id=owner.id, title="Synthetic order collaboration",
        xml=COLLABORATION, process_ref="Intake")
    identity = definition.code
    snapshot = await read(identity, owner.id)
    assert ET.fromstring(snapshot["xml"]).get(f"{{{GALARIS}}}processRef") == "Intake"
    graph = Workflow.model_validate(snapshot["graph"])
    graph.node("opened").title = "Accept order"
    graph.node("opened").x = 100
    saved = await update(identity, owner.id, expected_revision=1, graph=graph)
    assert saved["revision"] == 2
    for element in ("Buyer", "OrderExchange", "Overview"):
        assert ET.tostring(by_id(saved["xml"], element)) == ET.tostring(by_id(COLLABORATION, element))
    assert by_id(saved["xml"], "Intake").get("name") == "Intake Process"
    assert by_id(saved["xml"], "opened").get("name") == "Accept order"
    assert float(by_id(saved["xml"], "OpenedShape").find(f"{{{DC}}}Bounds").get("x")) == 100
    assert float(by_id(saved["xml"], "RegisterEdge").find(f"{{{DD}}}waypoint").get("x")) == 136
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=identity, input_data={})

    graph.nodes.append(Node(id="review", kind="subprocess", title="Review", body=Workflow(
        token_semantics="bpmn", nodes=[], flows=[]), x=240, y=70))
    graph.outgoing("opened")[0].target = "review"
    graph.flows.append(Flow(id="complete_review", source="review", target="dispatch"))
    changed = await update(identity, owner.id, expected_revision=2, graph=graph)
    for element in ("Buyer", "OrderExchange", "Overview"):
        assert ET.tostring(by_id(changed["xml"], element)) == ET.tostring(by_id(COLLABORATION, element))
    assert by_id(changed["xml"], "Intake").findtext(f"{{{BPMN}}}documentation") == "Selected participant instructions."
    assert by_id(changed["xml"], "dispatch").findtext(f"{{{BPMN}}}documentation") == "Dispatch annotations."
    assert by_id(changed["xml"], "review").tag == f"{{{BPMN}}}subProcess"
    assert compile_bpmn(changed["xml"]).model_dump() == graph.model_dump()
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, launched.run_id)).status == "success"
    original_run = await inspect_run(launched.run_id, owner.id)
    assert [node["node_key"] for node in original_run["nodes"]] == ["opened", "dispatch", "registered"]
    restored = await restore(identity, owner.id, revision=1, expected_revision=3)
    assert restored["xml"] == snapshot["xml"]


@pytest.mark.asyncio
async def test_cannot_remove_a_flow_object_referenced_from_the_collaboration(db, native):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic message endpoint", xml=COLLABORATION, process_ref="Intake")
    graph = Workflow.model_validate((await read(record.code, owner.id))["graph"])
    graph.nodes = [graph.node("opened"), graph.node("registered")]
    graph.flows = [Flow(id="register", source="opened", target="registered")]
    with pytest.raises(ValueError, match="dispatch is still referenced by Notice"):
        await update(record.code, owner.id, expected_revision=1, graph=graph)
    assert (await read(record.code, owner.id))["revision"] == 1


@pytest.mark.parametrize(("participants", "flow", "error"), [
    ([], {"source_ref": "tns:dispatch", "target_ref": "Operator"}, "distinct, unambiguous pools"),
    ([], {"source_ref": "tns:opened", "target_ref": "Customer"}, "Invalid BPMN message flow endpoint"),
    ([], {"source_ref": "Operator", "target_ref": "tns:confirmed"}, "Invalid BPMN message flow endpoint"),
    ([], {"source_ref": "outside:Operator", "target_ref": "Customer"}, "Unknown BPMN sourceRef"),
    ([], {"source_ref": "Operator", "target_ref": "Customer", "message_ref": "Buyer"}, "Unknown BPMN messageRef"),
    ([{"id": "Operator", "process_ref": None}], None, "distinct, unambiguous pools"),
    ([{"id": "OtherOperator", "process_ref": "tns:Intake"}], None, "distinct, unambiguous pools"),
    ([{"id": "UnknownParticipant", "process_ref": "tns:Missing"}], None, "Unknown BPMN processRef"),
    ([{"id": "Notice"}], None, "BPMN identifier is already used"),
])
def test_collaboration_edit_rejects_invalid_references(participants, flow, error):
    patch = CollaborationEdit.model_validate({"expected_revision": 1, "participants": participants,
        "message_flows": [{"id": "AnotherNotice", **flow}] if flow is not None else []})
    with pytest.raises(ValueError, match=error):
        edit_collaboration(COLLABORATION, "OrderExchange", patch)


def test_create_collaboration_with_a_qualified_message_event_reference():
    xml = COLLABORATION.replace('<bpmn:message id="OrderMessage" name="Order"/>', '''
      <bpmn:message id="OrderMessage" name="Order"/>
      <bpmn:messageEventDefinition id="OrderEvent" messageRef="tns:OrderMessage"/>
    ''').replace('<bpmn:startEvent id="opened" name="Opened"/>', '''
      <bpmn:startEvent id="opened" name="Opened">
        <bpmn:eventDefinitionRef>tns:OrderEvent</bpmn:eventDefinitionRef>
      </bpmn:startEvent>
    ''')
    patch = CollaborationEdit.model_validate({"expected_revision": 1, "name": "Receipt", "participants": [
        {"id": "External"}, {"id": "Warehouse", "process_ref": "tns:Intake"}], "message_flows": [
        {"id": "Receipt", "source_ref": "External", "target_ref": "opened", "message_ref": "tns:OrderMessage"}]})
    result = edit_collaboration(xml, "ReceiptExchange", patch)
    assert [element.tag.rsplit("}", 1)[-1] for element in ET.fromstring(result)][-4:] == [
        "collaboration", "collaboration", "BPMNDiagram", "BPMNDiagram"]
    added = read_collaborations(result, 2).collaborations[1]
    assert added.id == "ReceiptExchange"
    assert added.participants[0].process_ref is None
    assert added.message_flows[0].target_ref == "opened"


@pytest.mark.parametrize(("kind", "definitions", "allowed"), [
    ("intermediateThrowEvent", '<bpmn:messageEventDefinition messageRef="tns:OrderMessage"/>', False),
    ("intermediateThrowEvent", '<bpmn:messageEventDefinition messageRef="tns:OrderMessage"/>'
        '<bpmn:messageEventDefinition/>', True),
    ("endEvent", '<bpmn:messageEventDefinition messageRef="tns:OrderMessage"/>', False),
    ("endEvent", '<bpmn:messageEventDefinition messageRef="tns:OrderMessage"/><bpmn:signalEventDefinition/>', True),
])
def test_collaboration_limits_outgoing_message_flows_per_event(kind, definitions, allowed):
    xml = COLLABORATION.replace('<bpmn:endEvent id="registered" name="Registered"/>',
        f'<bpmn:{kind} id="registered">{definitions}</bpmn:{kind}>')
    patch = CollaborationEdit.model_validate({"expected_revision": 1, "participants": [{"id": "Carrier"}],
        "message_flows": [
            {"id": "FirstReceipt", "source_ref": "registered", "target_ref": "Customer"},
            {"id": "SecondReceipt", "source_ref": "tns:registered", "target_ref": "Carrier"},
        ]})
    if not allowed:
        with pytest.raises(ValueError, match="registered.*outgoing Message Flow"):
            edit_collaboration(xml, "OrderExchange", patch)
        return
    result = edit_collaboration(xml, "OrderExchange", patch)
    assert [flow.id for flow in read_collaborations(result, 2).collaborations[0].message_flows] == [
        "Notice", "FirstReceipt", "SecondReceipt"]


@pytest.mark.parametrize("kind", ["startEvent", "intermediateCatchEvent"])
def test_collaboration_distinguishes_message_start_and_intermediate_event_cardinality(kind):
    xml = COLLABORATION.replace('<bpmn:startEvent id="sent"/>', f'''
      <bpmn:{kind} id="sent">
        <bpmn:messageEventDefinition messageRef="tns:OrderMessage"/>
      </bpmn:{kind}>''')
    patch = CollaborationEdit.model_validate({"expected_revision": 1, "participants": [{"id": "Carrier"}],
        "message_flows": [
            {"id": "Pickup", "source_ref": "Operator", "target_ref": "sent"},
            {"id": "Dropoff", "source_ref": "Carrier", "target_ref": "tns:sent"},
        ]})
    if kind == "intermediateCatchEvent":
        with pytest.raises(ValueError, match="sent.*incoming Message Flow"):
            edit_collaboration(xml, "OrderExchange", patch)
    else:
        content = edit_collaboration(xml, "OrderExchange", patch)
        assert validate_bpmn_document(content) == content


@pytest.mark.parametrize(("fragment", "remove", "error"), [
    ('<bpmn:conversation id="ShippingConversation"><bpmn:messageFlowRef>tns:Notice</bpmn:messageFlowRef>'
        '</bpmn:conversation>', {"remove_message_flows": ["Notice"]}, "Notice is still referenced by ShippingConversation"),
    ('<bpmn:conversation id="ShippingConversation"><bpmn:participantRef>tns:Customer</bpmn:participantRef>'
        '</bpmn:conversation>', {"remove_participants": ["Customer"], "remove_message_flows": ["Notice"]},
        "Customer is still referenced by ShippingConversation"),
    ('<bpmn:conversationLink id="ShippingLink" sourceRef="tns:Customer" targetRef="tns:ExternalConversation"/>',
        {"remove_participants": ["Customer"], "remove_message_flows": ["Notice"]}, "Customer is still referenced by ShippingLink"),
    ('<bpmn:messageFlowAssociation id="ShippingAssociation" innerMessageFlowRef="tns:OtherNotice" '
        'outerMessageFlowRef="tns:Notice"/>', {"remove_message_flows": ["Notice"]}, "Notice is still referenced by ShippingAssociation"),
])
def test_collaboration_removal_preserves_owners_of_references(fragment, remove, error):
    xml = COLLABORATION.replace('</bpmn:collaboration>', fragment + '</bpmn:collaboration>')
    patch = CollaborationEdit.model_validate({"expected_revision": 1, **remove})
    with pytest.raises(ValueError, match=error):
        edit_collaboration(xml, "OrderExchange", patch)


def test_collaboration_removal_does_not_confuse_same_named_foreign_references():
    xml = COLLABORATION.replace('</bpmn:collaboration>', '''
      <bpmn:messageFlowAssociation id="ShippingAssociation" xmlns:other="urn:synthetic:external"
        innerMessageFlowRef="tns:OtherNotice" outerMessageFlowRef="other:Notice"/>
    </bpmn:collaboration>''')
    patch = CollaborationEdit.model_validate({"expected_revision": 1, "remove_message_flows": ["Notice"]})
    result = edit_collaboration(xml, "OrderExchange", patch)
    assert by_id(result, "ShippingAssociation").get("outerMessageFlowRef") == "other:Notice"
    assert read_collaborations(result, 2).collaborations[0].message_flows == []


def test_collaboration_removal_cleans_explicit_di_attachment_when_retargeting_a_flow():
    xml = COLLABORATION.replace('targetRef="tns:receive" messageRef', 'targetRef="tns:Customer" messageRef').replace(
        'bpmnElement="tns:Notice">', 'bpmnElement="tns:Notice" targetElement="tns:CustomerShape">')
    patch = CollaborationEdit.model_validate({"expected_revision": 1, "remove_participants": ["Customer"],
        "participants": [{"id": "Carrier"}], "message_flows": [
            {"id": "Notice", "source_ref": "tns:dispatch", "target_ref": "Carrier"}]})
    result = edit_collaboration(xml, "OrderExchange", patch)
    assert by_id(result, "Notice").get("targetRef") == "Carrier"
    assert by_id(result, "NoticeEdge").get("targetElement") is None
    assert by_id(result, "NoticeEdge").find(f"{{{DD}}}waypoint") is not None
    assert by_id(result, "ReceiveShape").get("bpmnElement") == "tns:receive"
    assert all(element.get("id") != "CustomerShape" for element in ET.fromstring(result).iter())


@pytest.mark.asyncio
async def test_collaboration_model_edits_use_the_process_permissions_and_history(db, native):
    owner, reader = native
    record = await create(actor_agent_id=owner.id, title="Synthetic collaboration editor", xml=COLLABORATION, process_ref="Intake")
    code = record.code
    initial = await read(code, owner.id)
    with pytest.raises(PermissionError):
        await collaborations(code, reader.id)
    await grant_agent(code, owner.id, reader.id)
    catalog = await collaborations(code, reader.id)
    assert catalog.revision == 1
    assert [process.id for process in catalog.processes] == ["Intake", "Buyer"]
    assert catalog.messages[0].id == "OrderMessage"

    patch = CollaborationEdit.model_validate({"expected_revision": 1, "name": "Order exchange",
        "participants": [{"id": "Customer", "name": "Purchaser"}, {"id": "Carrier", "name": "Carrier"}],
        "message_flows": [
            {"id": "Notice", "name": "Order notice", "source_ref": "tns:dispatch", "target_ref": "tns:receive"},
            {"id": "Shipping", "source_ref": "Operator", "target_ref": "Carrier"}]})
    with pytest.raises(PermissionError):
        await update_collaboration(code, reader.id, "OrderExchange", patch)
    edited = await update_collaboration(code, owner.id, "OrderExchange", patch)
    assert edited.revision == 2
    collaboration = edited.collaborations[0]
    assert collaboration.name == "Order exchange"
    assert collaboration.participants[1].name == "Purchaser"
    assert collaboration.participants[1].process_ref == "tns:Buyer"
    assert collaboration.message_flows[0].message_ref == "tns:OrderMessage"
    assert collaboration.message_flows[1].target_ref == "Carrier"
    snapshot = await read(code, reader.id)
    for identity in ("Buyer", "Intake", "Overview", "IntakeDetail"):
        assert ET.tostring(by_id(snapshot["xml"], identity)) == ET.tostring(by_id(initial["xml"], identity))
    with pytest.raises(DefinitionConflictError):
        await update_collaboration(code, owner.id, "OrderExchange", patch)
    patch.expected_revision = 2
    assert (await update_collaboration(code, owner.id, "OrderExchange", patch)) == edited

    removal = CollaborationEdit(expected_revision=2, remove_participants=["Customer"])
    with pytest.raises(ValueError, match="requires two distinct, unambiguous pools"):
        await update_collaboration(code, owner.id, "OrderExchange", removal)
    assert (await read(code, owner.id))["xml"] == snapshot["xml"]
    removal.remove_message_flows.append("Notice")
    revised = await update_collaboration(code, owner.id, "OrderExchange", removal)
    assert revised.revision == 3
    assert [participant.id for participant in revised.collaborations[0].participants] == ["Operator", "Carrier"]
    assert [flow.id for flow in revised.collaborations[0].message_flows] == ["Shipping"]
    after_removal = await read(code, owner.id)
    assert after_removal["graph"] == snapshot["graph"]
    for element in ("Buyer", "Intake", "IntakeDetail", "ReceiveShape", "OperatorShape"):
        assert ET.tostring(by_id(after_removal["xml"], element)) == ET.tostring(by_id(snapshot["xml"], element))
    assert {element.get("id") for element in ET.fromstring(after_removal["xml"]).iter()}.isdisjoint(
        {"Customer", "CustomerShape", "Notice", "NoticeEdge"})
    restored = await restore(code, owner.id, revision=1, expected_revision=3)
    assert restored["xml"] == initial["xml"]
