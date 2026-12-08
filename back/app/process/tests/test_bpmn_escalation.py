from datetime import datetime, timedelta, timezone
from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, BpmnEscalationDefinition, EscalationEvent, Flow, MultiInstanceCardinality, Node, Workflow, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph
from app.process.bpmn_event_data import EventDataBinding, EventItem, EventTransformation
from app.process.bpmn_schema import validate_bpmn_schema
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun, ProcessRunEvent
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.process.run_data import integrate_workflow_values
from app.process.values import Variable
from app.process.wait_events import BpmnEventReference
from app.work import work_service

from .test_bpmn_multi_instance import integer, subprocess_xml
from .test_bpmn_terminate import stop_workflow
from .test_native_bpmn import finish_run, native as native, tick_run
from .test_wait_events import launch


def escalation_xml(*, interrupting=False, caught=True, shared=True, end=False, event_subprocess=False):
    namespace = "urn:synthetic:escalation"
    declaration = '<escalationEventDefinition id="Report" escalationRef="local:Late"/>'
    throw = '<eventDefinitionRef>local:Report</eventDefinitionRef>' if shared else declaration
    boundary = f'''<boundaryEvent id="notice" attachedToRef="outer" cancelActivity="{str(interrupting).lower()}">
        <escalationEventDefinition escalationRef="local:Late"/>
      </boundaryEvent><endEvent id="handled"/><sequenceFlow id="catch" sourceRef="notice" targetRef="handled"/>
      <boundaryEvent id="fallback" attachedToRef="outer"><escalationEventDefinition/></boundaryEvent>
      <endEvent id="fallbackEnd"/><sequenceFlow id="fallbackPath" sourceRef="fallback" targetRef="fallbackEnd"/>'''
    if event_subprocess:
        boundary = f'''<subProcess id="notice" triggeredByEvent="true">
          <startEvent id="onNotice" isInterrupting="{str(interrupting).lower()}"><escalationEventDefinition/></startEvent>
          <endEvent id="handled"/><sequenceFlow id="catch" sourceRef="onNotice" targetRef="handled"/>
        </subProcess>'''
    departure = (f'<endEvent id="raise">{throw}</endEvent>' if end else f'''<intermediateThrowEvent id="raise">{throw}</intermediateThrowEvent>
        <intermediateCatchEvent id="proceed"><timerEventDefinition><timeDuration>PT5S</timeDuration></timerEventDefinition></intermediateCatchEvent>
        <endEvent id="innerEnd"/><sequenceFlow id="afterThrow" sourceRef="raise" targetRef="proceed"/>
        <sequenceFlow id="finishInner" sourceRef="proceed" targetRef="innerEnd"/>''')
    return f'''<definitions xmlns="{BPMN}" xmlns:local="{namespace}" targetNamespace="{namespace}">
      <escalation id="Late" name="Review delayed" escalationCode="REVIEW_DELAYED"/>{declaration if shared else ''}
      <escalation id="Other" escalationCode="OTHER"/>
      <process id="Example" isExecutable="true"><startEvent id="entry"/>
        <subProcess id="outer"><startEvent id="outerStart"/><subProcess id="inner"><startEvent id="innerStart"/>
          {departure}<sequenceFlow id="arrive" sourceRef="innerStart" targetRef="raise"/>
        </subProcess><boundaryEvent id="wrong" attachedToRef="inner"><escalationEventDefinition escalationRef="local:Other"/></boundaryEvent>
        <sequenceFlow id="goIn" sourceRef="outerStart" targetRef="inner"/>
        <endEvent id="outerEnd"/><sequenceFlow id="goOut" sourceRef="inner" targetRef="outerEnd"/>
        <endEvent id="wrongEnd"/><sequenceFlow id="wrongPath" sourceRef="wrong" targetRef="wrongEnd"/>
        </subProcess>{boundary if caught else ''}<endEvent id="normal"/>
        <sequenceFlow id="launch" sourceRef="entry" targetRef="outer"/>
        <sequenceFlow id="finish" sourceRef="outer" targetRef="normal"/>
      </process></definitions>'''


def typed_escalation_xml(*, event_subprocess=False, interrupting=False, end=False, sending=True, mapped=True):
    receiver = "onNotice" if event_subprocess else "notice"
    xml = (escalation_xml(interrupting=interrupting, end=end, event_subprocess=event_subprocess)
        .replace('xmlns:local=', f'xmlns:g="{GALARIS}" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:b="{BPMN}" xmlns:local=', 1)
        .replace('<escalation id="Late"', '<itemDefinition id="Declared" structureRef="xsd:integer"/>'
            '<itemDefinition id="Port" structureRef="xsd:integer"/>'
            '<itemDefinition id="PropertyType" structureRef="xsd:integer"/>'
            '<escalation id="Late" structureRef="local:Declared"', 1)
        .replace('<startEvent id="entry"/>', '''<property id="Amount" name="amount" itemSubjectRef="local:PropertyType"/>
          <property id="Result" name="received" itemSubjectRef="local:PropertyType"/>
          <startEvent id="entry"><extensionElements><g:variables>{"inputs":["amount","received"]}</g:variables></extensionElements></startEvent>''')
        .replace('<endEvent id="handled"/>', '''<endEvent id="handled"><extensionElements>
          <g:variables>{"outputs":["received"]}</g:variables></extensionElements></endEvent>'''))
    # A declaration can stay typed even when an emitter supplies no Data Input.
    source = ('<dataInput id="SendValue" itemSubjectRef="local:Port"/>'
        '<dataInputAssociation id="BuildValue"><sourceRef>Amount</sourceRef><targetRef>SendValue</targetRef>'
        + ('<transformation id="DoubleValue">b:getProcessProperty(\'amount\') * 2</transformation>' if mapped else '')
        + '</dataInputAssociation>')
    if sending:
        xml = xml.replace('id="raise"><eventDefinitionRef>', 'id="raise">' + source + '<eventDefinitionRef>')
    else:
        xml = xml.replace('<property id="Amount" name="amount" itemSubjectRef="local:PropertyType"/>', '')
        xml = xml.replace('["amount","received"]', '["received"]')
    output = ('<dataOutput id="ReceivedValue" name="reported" itemSubjectRef="local:Port"/>'
        '<dataOutputAssociation id="ReadValue"><sourceRef>ReceivedValue</sourceRef><targetRef>Result</targetRef>'
        + ('<transformation id="RaiseValue">b:getDataOutput(\'reported\') + 1</transformation>' if mapped else '')
        + '</dataOutputAssociation>')
    insertion = xml.index('>', xml.index(f'id="{receiver}"')) + 1
    return xml[:insertion] + output + xml[insertion:]


@pytest.mark.parametrize("mapped", [False, True])
def test_escalation_round_trip_preserves_equivalent_but_distinct_item_definitions(mapped):
    source = typed_escalation_xml(mapped=mapped)
    validate_bpmn_schema(source, "escalation.bpmn")
    graph = compile_bpmn(source)
    assert graph.node("notice").escalation_data.port_ref == "ReceivedValue"
    assert graph.node("notice").escalation_event.escalation.item.item_ref == "Declared"
    assert graph.node("notice").escalation_data.item_ref == "Port"
    assert graph.node("notice").escalation_data.properties[0].item.item_ref == "PropertyType"
    graph.flows[0].id = "Edited"
    for output in (to_bpmn(graph), edit_document_graph(source, graph, "typed-escalation")):
        validate_bpmn_schema(output, "escalation.bpmn")
        restored = compile_bpmn(output)
        assert restored.node("notice").escalation_data == graph.node("notice").escalation_data
        restored_throw = restored.node("outer").body.node("inner").body.node("raise")
        original_throw = graph.node("outer").body.node("inner").body.node("raise")
        assert restored_throw.escalation_data == original_throw.escalation_data
        assert restored_throw.escalation_event == original_throw.escalation_event
        assert restored.incoming("notice") == graph.incoming("notice")
        assert {element.get("id") for element in ET.fromstring(output).iter()} >= {"BuildValue", "ReadValue"}
    with pytest.raises(ValueError, match="equivalent ItemDefinition"):
        compile_bpmn(source.replace('id="Port" structureRef="xsd:integer"', 'id="Port" structureRef="xsd:string"'))


@pytest.mark.asyncio
@pytest.mark.parametrize(("event_subprocess", "interrupting", "end", "sending", "mapped", "expected"), [
    (False, False, False, True, True, 13),
    (True, True, True, True, True, 13),
    (False, True, True, True, False, 6),
    (True, False, False, False, True, 9),
])
async def test_escalation_captures_typed_data_once_and_delivers_it_after_restart(db, native, monkeypatch,
                                                                                event_subprocess, interrupting, end, sending, mapped, expected):
    owner, _ = native
    owner_id = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    definition = await create(actor_agent_id=owner_id, title="Synthetic escalation with data",
        xml=typed_escalation_xml(event_subprocess=event_subprocess, interrupting=interrupting, end=end, sending=sending, mapped=mapped))
    inputs = {"received": integer(9), **({"amount": integer(6)} if sending else {})}
    started = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data=inputs)
    run_id = started.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    receipts = select(ProcessRunEvent).where(ProcessRunEvent.run_id == run_id, ProcessRunEvent.event_type == "node.escalation.thrown")
    for _ in range(18):
        run = await process_service.refresh_run(run_id)
        assert run.status != "error", run.error_message
        if receipt := await db.scalar(receipts):
            break
    else:
        pytest.fail("The Escalation and its data must be durably emitted")
    assert receipt.payload.get("payload") == (integer(12 if mapped else 6) if sending else None)
    pending = (await inspect_run(run_id, owner_id))["node_statuses"]
    assert "handled" not in pending
    if sending:
        await integrate_workflow_values(run_id, command="synthetic-shared-update", baseline=inputs,
            changes={"amount": integer(27)}, files=[])
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    for _ in range(12):
        await process_service.refresh_run(run_id)
    clock += timedelta(seconds=6)
    finished = await finish_run(db, run_id)
    assert finished.status == "success", finished.error_message
    assert finished.data["received"] == integer(expected)
    assert len(list(await db.scalars(receipts))) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("items", [[], [4, 9]])
async def test_escalation_copies_a_typed_collection_even_when_empty(db, native, items):
    owner, _ = native
    xml = (typed_escalation_xml(interrupting=True, end=True, mapped=False)
        .replace('structureRef="xsd:integer"/>', 'structureRef="xsd:integer" isCollection="true"/>')
        .replace('itemSubjectRef="local:Port"/>', 'itemSubjectRef="local:Port" isCollection="true"/>'))
    definition = await create(actor_agent_id=owner.id, title="Synthetic escalation with a collection", xml=xml)
    collection = {"type": "array", "value": [integer(item) for item in items]}
    started = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code,
        input_data={"amount": collection, "received": {"type": "array", "value": [integer(1)]}})
    await process_service.process_start_jobs(engine_code="galaris")
    finished = await finish_run(db, started.run_id)
    assert finished.status == "success", finished.error_message
    assert finished.output == {"received": collection}


@pytest.mark.asyncio
async def test_incompatible_escalation_data_cannot_start_an_interrupting_handler(db, native):
    owner, _ = native
    owner_id = owner.id
    xml = (typed_escalation_xml(event_subprocess=True, interrupting=True, end=True)
        .replace('<itemDefinition id="Port"', '<itemDefinition id="OtherType" structureRef="xsd:string"/><itemDefinition id="Port"')
        .replace('name="reported" itemSubjectRef="local:Port"', 'name="reported" itemSubjectRef="local:OtherType"'))
    definition = await create(actor_agent_id=owner_id, title="Synthetic incompatible escalation", xml=xml)
    started = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code,
        input_data={"amount": integer(6), "received": integer(9)})
    await process_service.process_start_jobs(engine_code="galaris")
    finished = await finish_run(db, started.run_id)
    assert finished.status == "error" and "does not match its ItemDefinition" in finished.error_message
    assert finished.data["received"] == integer(9)
    assert "notice" not in (await inspect_run(started.run_id, owner_id))["node_statuses"]


@pytest.mark.parametrize("shared", [False, True])
def test_escalation_xml_keeps_the_declared_code_and_definition_identity_after_edit(shared):
    xml = escalation_xml(shared=shared)
    validate_bpmn_schema(xml, "escalation.bpmn")
    graph = compile_bpmn(xml)
    original = graph.node("outer").body.node("inner").body.node("raise")
    assert original.escalation_event.escalation.code == "REVIEW_DELAYED"
    edited = graph.model_copy(update={"flows": [graph.flows[0].model_copy(update={"id": "Updated"}), *graph.flows[1:]]})
    for output in (to_bpmn(graph), edit_document_graph(xml, edited, "escalation")):
        validate_bpmn_schema(output, "escalation.bpmn")
        restored = compile_bpmn(output).node("outer").body.node("inner").body.node("raise")
        assert restored.escalation_event == original.escalation_event
        root = ET.fromstring(output)
        assert sum(element.get("id") == "Report" for element in root.iter()) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize(("interrupting", "caught", "end", "event_subprocess"), [
    (False, True, False, False), (True, True, False, False), (False, False, False, False),
    (False, True, True, False), (True, True, True, False), (False, True, False, True), (True, True, False, True),
])
async def test_escalation_routes_once_after_restart_and_only_interrupts_when_configured(db, native, monkeypatch,
                                                                                       interrupting, caught, end, event_subprocess):
    owner, _ = native
    owner_id = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = compile_bpmn(escalation_xml(interrupting=interrupting, caught=caught, end=end, event_subprocess=event_subprocess))
    run_id = await launch(owner, graph)
    for _ in range(18):
        run = await process_service.refresh_run(run_id)
        assert run.status != "error", run.error_message
        before = (await inspect_run(run_id, owner_id))["node_statuses"]
        if before.get("raise") == "success":
            break
    else:
        pytest.fail("The Escalation throw must complete")
    if interrupting:
        assert before["outer"] == "cancelling" and "proceed" not in before
        assert "handled" not in before
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    if not (interrupting or end):
        for _ in range(12):
            await process_service.refresh_run(run_id)
        live = (await inspect_run(run_id, owner_id))["node_statuses"]
        assert live["proceed"] == "waiting"
        if caught:
            assert live["handled"] == "success"
        clock += timedelta(seconds=6)
    finished = await finish_run(db, run_id)
    assert finished.status == "success", finished.error_message
    inspected = await inspect_run(run_id, owner_id)
    assert {"wrong", "fallback"}.isdisjoint(inspected["node_statuses"])
    assert (inspected["node_statuses"].get("normal") == "success") is (not interrupting)
    hits = [node for node in inspected["nodes"] if node["node_key"] == "handled"]
    assert [hit["status"] for hit in hits] == (["success"] if caught else [])


@pytest.mark.asyncio
async def test_interrupting_escalation_waits_for_the_cancelled_work_and_preserves_other_work(db, native):
    owner, _ = native
    owner_id = owner.id
    graph = stop_workflow(True)
    escalation = EscalationEvent(escalation=BpmnEscalationDefinition(
        reference=BpmnEventReference(namespace=GALARIS, id="Late"), code="REVIEW_DELAYED"))
    body = graph.node("embedded").body
    body.nodes[3] = Node(id="left_end", kind="end", end_event="escalation", escalation_event=escalation)
    graph.nodes.extend([Node(id="notice", kind="escalation_boundary", escalation_event=escalation), Node(id="handled", kind="end")])
    graph.flows.extend([Flow(id="attachment", source="embedded", target="notice"),
        Flow(id="handle", source="notice", target="handled")])
    run_id = await launch(owner, graph)
    for _ in range(15):
        await process_service.refresh_run(run_id)
        attempts = dict((await db.execute(select(ProcessNodeRun.node_key, ProcessNodeAttempt).join(ProcessNodeAttempt)
            .where(ProcessNodeRun.run_id == run_id, ProcessNodeAttempt.work_id.is_not(None)))).all())
        if set(attempts) == {"left", "right", "unrelated"}:
            break
    else:
        pytest.fail("All work items must be admitted")
    left, right = attempts["left"].id, attempts["right"].work_id
    held = await work_service.get_by_id(right)
    held.lease_token = uuid4()
    await db.commit()
    await tick_run(db, run_id, result={"a": integer(3)}, complete_attempt=lambda attempt: attempt.id == left)
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    for _ in range(8):
        await process_service.refresh_run(run_id)
    pending = (await inspect_run(run_id, owner_id))["node_statuses"]
    assert pending["left_end"] == "success" and pending["right"] == "cancelling"
    assert pending["unrelated"] == "waiting" and "handled" not in pending

    held = await work_service.get_by_id(right)
    held.lease_token = None
    await db.commit()
    finished = await finish_run(db, run_id, result={})
    assert finished.status == "success", finished.error_message
    statuses = (await inspect_run(run_id, owner_id))["node_statuses"]
    assert statuses["right"] == "cancelled" and statuses["unrelated"] == statuses["handled"] == "success"
    assert "end" not in statuses


CALL_ITEM = EventItem(item_ref="ReviewNotice", structure="integer")
CALL_ESCALATION = EscalationEvent(escalation=BpmnEscalationDefinition(
    reference=BpmnEventReference(namespace=GALARIS, id="ReviewNeeded"), code="REVIEW_NEEDED", item=CALL_ITEM))


def escalation_child(*, at_end=False):
    throw = Node(id="report", kind="end" if at_end else "escalation_throw", end_event="escalation" if at_end else None,
        escalation_event=CALL_ESCALATION, escalation_data=EventDataBinding(**CALL_ITEM.model_dump(), port_ref="Outbound",
            transformation=EventTransformation(expression="6 * 7", properties=[])))
    nodes = [Node(id="entry", kind="start"), throw]
    flows = [Flow(id="trigger", source="entry", target="report")]
    if not at_end:
        nodes.append(Node(id="normal", kind="end"))
        flows.append(Flow(id="next", source="report", target="normal"))
    return Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn", nodes=nodes, flows=flows)


def escalation_caller(workflow_id, *, handler=None, interrupting=False):
    graph = Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn",
        nodes=[Node(id="entry", kind="start"), Node(id="call", kind="call", config={"process_code": workflow_id}), Node(id="normal", kind="end")],
        flows=[Flow(id="trigger", source="entry", target="call"), Flow(id="next", source="call", target="normal")])
    if handler is not None:
        graph.variables = [Variable(name="received", type="int", nullable=True)]
        data = EventDataBinding(**CALL_ITEM.model_dump(), variable="received", property_ref="Notice", port_ref="Inbound")
        if handler == "boundary":
            graph.nodes.extend([Node(id="notice", kind="escalation_boundary", escalation_event=CALL_ESCALATION,
                escalation_data=data, outputs=["received"], cancel_activity=interrupting), Node(id="handled", kind="end", outputs=["received"])])
            graph.flows.extend([Flow(id="attachment", source="call", target="notice"), Flow(id="route", source="notice", target="handled")])
        else:
            start = Node(id="triggered", kind="start", start_event="escalation", escalation_event=EscalationEvent(),
                escalation_data=data, outputs=["received"], start_interrupting=interrupting)
            graph.nodes.append(Node(id="notice", kind="subprocess", event_subprocess=True,
                body=Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn", nodes=[start, Node(id="handled", kind="end", outputs=["received"])],
                    flows=[Flow(id="route", source="triggered", target="handled")])))
    return graph


async def admitted_child(db, parent):
    for _ in range(12):
        await process_service.refresh_run(parent)
        if child := await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == parent)):
            await process_service.process_start_jobs(engine_code="galaris")
            return child
    pytest.fail("The Call Activity must admit a child run")


@pytest.mark.asyncio
@pytest.mark.parametrize(("handler", "interrupting", "levels", "at_end"), [
    ("boundary", False, 1, False), ("boundary", True, 1, False), ("boundary", False, 2, True),
    ("event_subprocess", True, 2, True), (None, False, 2, False),
])
async def test_escalation_crosses_called_processes_once_and_waits_for_the_ancestor(db, native, handler, interrupting, levels, at_end):
    owner, _ = native
    owner_id = owner.id
    child = await create(actor_agent_id=owner_id, title="Synthetic Escalation source", graph=escalation_child(at_end=at_end))
    target = child.code
    if levels > 1:
        relay = await create(actor_agent_id=owner_id, title="Synthetic intervening Call Activity", graph=escalation_caller(target))
        target = relay.code
    root = await launch(owner, escalation_caller(target, handler=handler, interrupting=interrupting))
    runs = [root]
    for _ in range(levels):
        runs.append(await admitted_child(db, runs[-1]))
    leaf = runs[-1]
    for _ in range(10):
        await process_service.refresh_run(leaf)
    before = await inspect_run(leaf, owner_id)
    assert before["status"] == "running" and before["node_statuses"]["report"] == "waiting"
    assert "normal" not in before["node_statuses"]
    if levels > 1:
        for _ in range(4):
            await process_service.refresh_run(runs[1])
        await process_service.refresh_run(leaf)
        assert (await inspect_run(leaf, owner_id))["node_statuses"]["report"] == "waiting"

    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    for _ in range(40):
        for identity in runs:
            await process_service.refresh_run(identity)
        final = await inspect_run(root, owner_id)
        if final["status"] in process_service.TERMINAL_STATUSES:
            break
    assert final["status"] == "success", final["error"]
    states = final["node_statuses"]
    assert states.get("normal") == (None if interrupting else "success")
    assert [row["status"] for row in final["nodes"] if row["node_key"] == "handled"] == (["success"] if handler else [])
    if handler:
        assert final["data"]["received"] == integer(42)
    # In particular, an interrupting handler must not let any called run resume past the throw.
    for identity in runs[1:]:
        inspected = await inspect_run(identity, owner_id)
        assert inspected["status"] == ("cancelled" if interrupting else "success")
        if interrupting:
            assert "normal" not in inspected["node_statuses"]


@pytest.mark.asyncio
async def test_escalation_from_one_parallel_call_interrupts_the_entire_multi_instance_activity(db, native):
    owner, _ = native
    owner_id = owner.id
    child = await create(actor_agent_id=owner_id, title="Synthetic multi-instance source", graph=escalation_child())
    graph = escalation_caller(child.code, handler="boundary", interrupting=True)
    graph.node("call").multi_instance = MultiInstanceCardinality(cardinality=2, is_sequential=False)
    root = await launch(owner, graph)
    for _ in range(14):
        await process_service.refresh_run(root)
        children = list(await db.scalars(select(ProcessRun.id).where(ProcessRun.parent_run_id == root).order_by(ProcessRun.id)))
        if len(children) == 2:
            break
    else:
        pytest.fail("Both parallel calls must be admitted")
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(8):
        await process_service.refresh_run(children[0])
    assert (await inspect_run(children[0], owner_id))["node_statuses"]["report"] == "waiting"
    for _ in range(35):
        await process_service.refresh_run(root)
        for identity in children:
            await process_service.refresh_run(identity)
        state = await inspect_run(root, owner_id)
        if state["status"] in process_service.TERMINAL_STATUSES:
            break
    assert state["status"] == "success", state["error"]
    assert "normal" not in state["node_statuses"]
    assert [node["status"] for node in state["nodes"] if node["node_key"] == "handled"] == ["success"]
    for identity in children:
        result = await inspect_run(identity, owner_id)
        assert result["status"] == "cancelled" and "normal" not in result["node_statuses"]


def complex_escalation_xml(*, sequential=True, interrupting=False, boundary=True, multiple=True):
    def rule(rank, definition):
        return f'''<complexBehaviorDefinition id="Rule{rank}">
          <condition id="When{rank}">$numberOfCompletedInstances = 1</condition><event id="Escalate{rank}">
            <dataInput id="Port{rank}" itemSubjectRef="ReviewNotice"/>
            <dataInputAssociation id="Map{rank}"><targetRef>Port{rank}</targetRef>
              <transformation id="Build{rank}">$numberOfInstances * 10 + $loopCounter + {rank}</transformation>
            </dataInputAssociation>{definition}</event>
          </complexBehaviorDefinition>'''

    rules = rule(1, '<escalationEventDefinition id="Inline" escalationRef="ReviewNeeded"/>')
    if multiple:
        rules += rule(2, '<eventDefinitionRef>Shared</eventDefinitionRef>')
    marker = (f'<multiInstanceLoopCharacteristics behavior="Complex" isSequential="{str(sequential).lower()}">'
        f'<loopCardinality>3</loopCardinality>{rules}</multiInstanceLoopCharacteristics>')
    xml = subprocess_xml(marker).replace('urn:test:multi-instance', GALARIS)
    xml = xml.replace('<process id=', '<itemDefinition id="ReviewNotice" xmlns:xs="http://www.w3.org/2001/XMLSchema"'
        ' structureRef="xs:integer"/><escalation id="ReviewNeeded" escalationCode="REVIEW_NEEDED" structureRef="ReviewNotice"/>'
        '<escalationEventDefinition id="Shared" escalationRef="ReviewNeeded"/><process id=', 1)
    if boundary:
        xml = xml.replace('isExecutable="true">', 'isExecutable="true">'
            '<property id="Result" name="received" itemSubjectRef="ReviewNotice"/>', 1)
        xml = xml.replace('<endEvent id="Exit"/>', f'''<endEvent id="Exit"/>
          <boundaryEvent id="Notice" attachedToRef="Repeat" cancelActivity="{str(interrupting).lower()}">
            <dataOutput id="Inbox" itemSubjectRef="ReviewNotice"/>
            <dataOutputAssociation><sourceRef>Inbox</sourceRef><targetRef>Result</targetRef></dataOutputAssociation>
            <eventDefinitionRef>Shared</eventDefinitionRef></boundaryEvent><endEvent id="Handled"/>
          <sequenceFlow id="Handle" sourceRef="Notice" targetRef="Handled"/>''')
    return xml


def test_complex_escalation_xml_retains_inline_and_shared_rules_after_edit():
    xml = complex_escalation_xml()
    validate_bpmn_schema(xml, "multi-escalation.bpmn")
    graph = compile_bpmn(xml)
    expected = graph.node("Repeat").multi_instance.notification.rules
    edited = graph.model_copy(update={"flows": [graph.flows[0].model_copy(update={"id": "Edited"}), *graph.flows[1:]]})
    for exported in (to_bpmn(graph), edit_document_graph(xml, edited, "multi-escalation")):
        validate_bpmn_schema(exported, "multi-escalation.bpmn")
        assert compile_bpmn(exported).node("Repeat").multi_instance.notification.rules == expected
        root = ET.fromstring(exported)
        assert [element.get("id") for element in root.findall(f"{{{BPMN}}}escalation")] == ["ReviewNeeded"]
        assert [element.get("id") for element in root.findall(f"{{{BPMN}}}escalationEventDefinition")] == ["Shared"]


@pytest.mark.asyncio
@pytest.mark.parametrize(("sequential", "interrupting"), [(True, False), (False, False), (True, True), (False, True)])
async def test_complex_escalation_delivers_completion_values_and_respects_interruption_after_restart(db, native, sequential, interrupting):
    owner, _ = native
    owner_id = owner.id
    graph = compile_bpmn(complex_escalation_xml(sequential=sequential, interrupting=interrupting))
    run_id = await launch(owner, graph)
    for _ in range(18):
        await process_service.refresh_run(run_id)
        before = (await inspect_run(run_id, owner_id))["node_statuses"]
        if "Notice" in before:
            break
    else:
        pytest.fail("The completed instance must admit its Escalation handler")
    if interrupting:
        assert before["Repeat"] == "cancelling" and "Handled" not in before
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    finished = await finish_run(db, run_id)
    assert finished.status == "success", finished.error_message
    nodes = (await inspect_run(run_id, owner_id))["nodes"]
    assert sum(node["node_key"] == "BodyEnd" and node["status"] == "success" for node in nodes) == (1 if interrupting else 3)
    assert sum(node["node_key"] == "Exit" for node in nodes) == (0 if interrupting else 1)
    expected = [12] if sequential else [32]
    if not interrupting:
        expected.append(expected[0] + 1)
    assert sorted(node["output"]["payload"]["value"] for node in nodes if node["node_key"] == "Notice") == expected
    emissions = select(ProcessRunEvent).where(
        ProcessRunEvent.run_id == run_id,
        ProcessRunEvent.event_type == "node.escalation.thrown",
    )
    assert len(list(await db.scalars(emissions))) == 2


@pytest.mark.asyncio
async def test_multiple_complex_escalations_wait_for_the_caller_before_admitting_the_next_iteration(db, native):
    owner, _ = native
    owner_id = owner.id
    child = await create(actor_agent_id=owner_id, title="Synthetic completion Escalations", xml=complex_escalation_xml(boundary=False))
    root = await launch(owner, escalation_caller(child.code, handler="boundary"))
    leaf = await admitted_child(db, root)
    for _ in range(14):
        await process_service.refresh_run(leaf)
    before = await inspect_run(leaf, owner_id)
    assert before["status"] == "running"
    assert [node["status"] for node in before["nodes"] if node["node_key"] == "BodyEnd"] == ["success"]
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    for _ in range(45):
        await process_service.refresh_run(leaf)
        await process_service.refresh_run(root)
        state = await inspect_run(root, owner_id)
        if state["status"] in process_service.TERMINAL_STATUSES:
            break
    assert state["status"] == "success", state["error"]
    notices = [node["output"]["payload"]["value"] for node in state["nodes"] if node["node_key"] == "notice"]
    assert notices == [12, 13]
    assert (await inspect_run(leaf, owner_id))["node_statuses"]["Exit"] == "success"
