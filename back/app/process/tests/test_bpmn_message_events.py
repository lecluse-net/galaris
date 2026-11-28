"""Typed Message Events exchange data and consume each arriving BPMN token."""

import json
from xml.dom.minidom import parseString
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.bpmn_collaboration import message_routes, validate_collaboration_connections
from app.process.bpmn_document import edit_document_graph, select_document_process
from app.process.bpmn_schema import validate_bpmn_schema
from app.process.message_dispatch import deliver_process_messages, matches_message_route
from app.process.models import (ProcessMessageDispatch, ProcessNodeRun, ProcessRun, ProcessRunEvent,
    ProcessSignalDelivery, ProcessSignalStartDelivery)
from app.process.native_definitions import create, update
from app.process.signal_dispatch import deliver_process_signals, deliver_process_signal_starts

from .test_bpmn_error_end import add_boundary
from .test_bpmn_message_data import message_document
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed


def message_event_document(*, terminal=True, parallel=False, standalone_start=True):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(message_document())
    root.set("xmlns:tns", root.get("targetNamespace"))
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    declaration = ET.SubElement(root, ns + "messageEventDefinition",
        {"id": "DispatchDefinition", "messageRef": "tns:Dispatched"})
    sender = root.find(f"{ns}process[@id='Sender']")
    receiver = root.find(f"{ns}process[@id='Receiver']")
    assert sender is not None and receiver is not None
    for process, key, task_tag, event_tag, data_tag in (
        (sender, "dispatch", "sendTask", "endEvent" if terminal else "intermediateThrowEvent", "dataInput"),
        (receiver, "awaitDispatch", "receiveTask", "startEvent" if standalone_start else "intermediateCatchEvent", "dataOutput"),
    ):
        event = process.find(f"{ns}{task_tag}[@id='{key}']")
        assert event is not None
        event.tag = ns + event_tag
        event.attrib.pop("messageRef", None)
        io = event.find(ns + "ioSpecification")
        assert io is not None
        event.remove(io)
        event.insert(0, io.find(ns + data_tag))
        event.append(io.find(ns + ("inputSet" if data_tag == "dataInput" else "outputSet")))
        ET.SubElement(event, ns + "eventDefinitionRef").text = "tns:DispatchDefinition"
    if terminal:
        sender.remove(sender.find(f"{ns}sequenceFlow[@id='sent']"))
        sender.remove(sender.find(f"{ns}endEvent[@id='endSend']"))
    if standalone_start:
        receiver.remove(receiver.find(f"{ns}sequenceFlow[@id='toWait']"))
        receiver.remove(receiver.find(f"{ns}startEvent[@id='startReceive']"))
    if parallel:
        sender.remove(sender.find(f"{ns}sequenceFlow[@id='toSend']"))
        ET.SubElement(sender, ns + "parallelGateway", {"id": "fork", "gatewayDirection": "Diverging"})
        for key, source, target in (("toFork", "startSend", "fork"), ("one", "fork", "dispatch"), ("two", "fork", "dispatch")):
            ET.SubElement(sender, ns + "sequenceFlow", {"id": key, "sourceRef": source, "targetRef": target})
    # Global declarations precede participants and the processes that reference them.
    root.remove(declaration)
    root.insert(2, declaration)
    return ET.tostring(root, encoding="unicode")


def multiple_message_end_document(*, broken=False):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(message_event_document(parallel=True))
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    root.insert(2, ET.Element(ns + "message", {"id": "Recorded", "itemRef": "tns:NoticeText"}))
    sender = root.find(f"{ns}process[@id='Sender']")
    sender.insert(0, ET.Element(ns + "property", {"id": "auditData", "name": "audit", "itemSubjectRef": "tns:NoticeText"}))
    variables, = sender.find(f"{ns}startEvent/{ns}extensionElements")
    variables.text = json.dumps({"inputs": ["outgoing", "audit"]})
    event = sender.find(f"{ns}endEvent[@id='dispatch']")
    event.insert(0, ET.Element(ns + "dataInput", {"id": "auditValue", "itemSubjectRef": "tns:NoticeText"}))
    audit = ET.Element(ns + "dataInputAssociation")
    ET.SubElement(audit, ns + "sourceRef").text = "auditData"
    ET.SubElement(audit, ns + "targetRef").text = "auditValue"
    event.insert(3, audit)
    event.find(ns + "inputSet").insert(0, ET.Element(ns + "dataInputRefs"))
    event.find(ns + "inputSet")[0].text = "auditValue"
    event.insert(len(event) - 1, ET.Element(ns + "messageEventDefinition", {"id": "AuditResult", "messageRef": "tns:Recorded"}))
    receiver = ET.Element(ns + "process", {"id": "Audit", "isExecutable": "true"})
    entry = ET.SubElement(receiver, ns + "startEvent", {"id": "recordNotice"})
    ET.SubElement(entry, ns + "messageEventDefinition", {"messageRef": "tns:Recorded"})
    ET.SubElement(receiver, ns + "endEvent", {"id": "noticeRecorded"})
    ET.SubElement(receiver, ns + "sequenceFlow", {"id": "storeNotice", "sourceRef": "recordNotice", "targetRef": "noticeRecorded"})
    collaboration = root.find(ns + "collaboration")
    root.insert(list(root).index(collaboration), receiver)
    collaboration.insert(2, ET.Element(ns + "participant", {"id": "Archive", "processRef": "tns:Audit"}))
    notice = collaboration.find(ns + "messageFlow")
    if broken:
        collaboration.insert(3, ET.Element(ns + "participant", {"id": "ExternalCarrier"}))
        notice.set("targetRef", "tns:ExternalCarrier")
    else:
        notice.attrib.pop("messageRef")
    ET.SubElement(collaboration, ns + "messageFlow", {"id": "AuditNotice", "sourceRef": "tns:dispatch",
        "targetRef": "tns:recordNotice", "messageRef": "tns:Recorded"})
    return ET.tostring(root, encoding="unicode")


def test_multiple_message_end_round_trip_keeps_order_and_shared_definitions():
    xml, graph = select_document_process(multiple_message_end_document(), "Sender")
    node = graph.node("dispatch")
    assert [(result.message.reference.id, result.data.variable) for result in node.end_results] == [
        ("Recorded", "audit"), ("Dispatched", "outgoing"),
    ]
    assert compile_bpmn(to_bpmn(graph)) == graph
    graph.nodes.append(Node(id="prepared", kind="event_none"))
    graph.outgoing("startSend")[0].target = "prepared"
    graph.flows.append(Flow(id="preparedFork", source="prepared", target="fork"))
    edited = edit_document_graph(xml, graph, "multiple-end")
    assert compile_bpmn(edited) == graph
    validate_collaboration_connections(parseString(edited).documentElement)


@pytest.mark.asyncio
@pytest.mark.parametrize("broken", [False, True], ids=["all-deliveries", "atomic-failure"])
async def test_multiple_end_dispatches_each_result_per_token_or_rolls_back(db, native, broken):
    owner, _ = native
    xml = multiple_message_end_document(broken=broken)
    sender = await create(actor_agent_id=owner.id, title="Synthetic multiple ending", xml=xml, process_ref="Sender")
    if not broken:
        for process in ("Receiver", "Audit"):
            await create(actor_agent_id=owner.id, title=process, xml=xml, process_ref=process)
    payloads = {"outgoing": {"type": "string", "value": "Synthetic order"},
        "audit": {"type": "string", "value": "Synthetic receipt"}}
    start = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data=payloads)
    await process_service.process_start_jobs(engine_code="galaris")
    run = await finish_run(db, start.run_id)
    deliveries = list(await db.scalars(select(ProcessMessageDispatch)))
    if broken:
        assert run.status == "error" and not deliveries
        return
    assert run.status == "success", run.error_message
    assert len(deliveries) == 4 and len({item.source_occurrence_id for item in deliveries}) == 2
    assert all(item.payload == payloads["audit" if item.flow_key == "AuditNotice" else "outgoing"] for item in deliveries)
    assert await deliver_process_messages() == 4
    assert await deliver_process_messages() == 0
    await process_service.process_start_jobs(engine_code="galaris")
    for item in deliveries:
        await db.refresh(item)
        assert (await finish_run(db, item.target_run_id)).status == "success"


def multiple_end_operations_document(*, pool=False):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(multiple_message_end_document())
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    interface = ET.Element(ns + "interface", {"id": "ShippingOperations", "name": "Shipping operations"})
    for name in ("Confirm", "Record"):
        operation = ET.SubElement(interface, ns + "operation", {"id": name, "name": name})
        ET.SubElement(operation, ns + "inMessageRef").text = "tns:Dispatched"
    root.insert(2, interface)
    confirm = root.find(f"{ns}messageEventDefinition[@id='DispatchDefinition']")
    ET.SubElement(confirm, ns + "operationRef").text = "tns:Confirm"
    for location in (f"{ns}process[@id='Sender']/{ns}endEvent/{ns}messageEventDefinition",
                     f"{ns}process[@id='Audit']/{ns}startEvent/{ns}messageEventDefinition"):
        record = root.find(location)
        record.set("messageRef", "tns:Dispatched")
        ET.SubElement(record, ns + "operationRef").text = "tns:Record"
    audit = root.find(f"{ns}collaboration/{ns}messageFlow[@id='AuditNotice']")
    audit.set("messageRef", "tns:Dispatched")
    if pool:
        audit.set("targetRef", "tns:Archive")
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize("pool", [False, True], ids=["event", "pool"])
@pytest.mark.parametrize("intermediate", [False, True], ids=["end", "intermediate"])
def test_multiple_throw_distinguishes_operations_on_the_same_message_and_preserves_the_xml(pool, intermediate):
    source = multiple_end_operations_document(pool=pool)
    xml, graph = select_document_process(as_intermediate_throw(source) if intermediate else source, "Sender")
    node = graph.node("dispatch")
    results = node.throw_results if intermediate else node.end_results
    assert [result.operation_ref.id for result in results] == ["Record", "Confirm"]
    graph.flows[0].id = "changedFlow"
    edited = edit_document_graph(xml, graph, "operation-results")
    assert compile_bpmn(edited) == graph
    for result, receiver in zip(results, ("recordNotice", "awaitDispatch"), strict=True):
        route, = message_routes(edited, "dispatch", result.message.reference, end_operation=result.operation_ref)
        assert route.target_node == receiver and route.operation_ref == result.operation_ref
        destination, _ = select_document_process(edited, "Audit" if receiver == "recordNotice" else "Receiver")
        assert matches_message_route(destination, route, starting=True)
        identity = result.operation_ref.id
        changed = destination.replace(f'id="{identity}"', f'id="{identity}Changed"').replace(f':{identity}</', f':{identity}Changed</')
        assert compile_bpmn(changed).node(receiver).start_event == "message"
        assert not matches_message_route(changed, route, starting=True)
    with pytest.raises(ValueError, match="requires the BPMN Operation"):
        message_routes(edited, "dispatch", results[0].message.reference)


def test_a_pool_flow_cannot_choose_between_two_operations_for_the_same_multiple_end_message():
    xml = multiple_end_operations_document().replace('targetRef="tns:awaitDispatch"', 'targetRef="tns:DeliveryTeam"')
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(xml)
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    receiver = root.find(f"{ns}process[@id='Receiver']")
    start = ET.SubElement(receiver, ns + "startEvent", {"id": "alternate"})
    event = ET.SubElement(start, ns + "messageEventDefinition", {"messageRef": "tns:Dispatched"})
    ET.SubElement(event, ns + "operationRef").text = "tns:Record"
    ET.SubElement(receiver, ns + "sequenceFlow", {"id": "alternateDone", "sourceRef": "alternate", "targetRef": "endReceive"})
    document, graph = select_document_process(ET.tostring(root, encoding="unicode"), "Sender")
    emission = graph.node("dispatch").end_results[0]
    with pytest.raises(ValueError, match="ShippingNotice: .*unique destination Operation"):
        message_routes(document, "dispatch", emission.message.reference, end_operation=emission.operation_ref)


@pytest.mark.asyncio
@pytest.mark.parametrize("intermediate", [False, True], ids=["end", "intermediate"])
async def test_multiple_throw_delivers_the_payload_for_each_operation(db, native, intermediate):
    owner, _ = native
    xml = multiple_end_operations_document(pool=True)
    if intermediate:
        xml = as_intermediate_throw(xml)
    sender = await create(actor_agent_id=owner.id, title="Synthetic operation sender", xml=xml, process_ref="Sender")
    for process in ("Receiver", "Audit"):
        await create(actor_agent_id=owner.id, title=process, xml=xml, process_ref=process)
    payloads = {"outgoing": {"type": "string", "value": "Confirmation"}, "audit": {"type": "string", "value": "Recording"}}
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data=payloads)
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launch.run_id)
    assert result.status == "success", result.error_message
    deliveries = (await db.scalars(select(ProcessMessageDispatch))).all()
    assert len(deliveries) == 4
    assert {item.route["message_ref"]["id"] for item in deliveries} == {"Dispatched"}
    assert {item.route["operation_ref"]["id"]: item.payload["value"] for item in deliveries} == {
        "Confirm": "Confirmation", "Record": "Recording",
    }
    assert await deliver_process_messages() == 4
    assert await deliver_process_messages() == 0


def repeated_message_result_document(mode):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(multiple_end_operations_document(pool=True))
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    dispatch = root.find(f"{ns}messageEventDefinition[@id='DispatchDefinition']")
    recording = root.find(f"{ns}process[@id='Sender']/{ns}endEvent/{ns}messageEventDefinition")
    audit = root.find(f"{ns}process[@id='Audit']/{ns}startEvent/{ns}messageEventDefinition")
    if mode == "mixed":
        for definition in (recording, audit):
            definition.remove(definition.find(ns + "operationRef"))
    else:
        collaboration = root.find(ns + "collaboration")
        collaboration.remove(collaboration.find(f"{ns}messageFlow[@id='AuditNotice']"))
        if mode == "without-operation":
            for definition in (dispatch, recording):
                definition.remove(definition.find(ns + "operationRef"))
        else:
            recording.find(ns + "operationRef").text = "tns:Confirm"
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize("mode", ["without-operation", "same-operation", "mixed"])
def test_repeated_message_results_keep_their_data_and_operations_through_editing(mode):
    source = repeated_message_result_document(mode)
    validate_bpmn_schema(source, "repeated-message-results.bpmn")
    xml, graph = select_document_process(source, "Sender")
    node = graph.node("dispatch")
    expected_operation = {"without-operation": [None, None], "same-operation": ["Confirm", "Confirm"], "mixed": [None, "Confirm"]}
    assert [result.operation_ref.id if result.operation_ref is not None else None
        for result in node.end_results] == expected_operation[mode]
    assert [result.data.variable for result in node.end_results] == ["audit", "outgoing"]
    graph.flows[0].id = "Changed"
    edited = edit_document_graph(xml, graph, "repeated-message-results")
    validate_bpmn_schema(edited, "repeated-message-results.bpmn")
    assert compile_bpmn(edited) == graph
    for result in node.end_results:
        route, = message_routes(edited, "dispatch", result.message.reference, end_operation=result.operation_ref)
        assert route.target_node == ("recordNotice" if mode == "mixed" and result.operation_ref is None else "awaitDispatch")


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", ["without-operation", "same-operation", "mixed"])
async def test_repeated_message_results_are_delivered_once_per_result_and_token_after_restart(db, native, mode):
    owner, _ = native
    xml = repeated_message_result_document(mode)
    sender = await create(actor_agent_id=owner.id, title="Synthetic repeated sender", xml=xml, process_ref="Sender")
    for process in ("Receiver", "Audit"):
        await create(actor_agent_id=owner.id, title=process, xml=xml, process_ref=process)
    payloads = {"outgoing": {"type": "string", "value": "Confirmation"}, "audit": {"type": "string", "value": "Recording"}}
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data=payloads)
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launch.run_id)
    assert result.status == "success", result.error_message
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    assert await deliver_process_messages() == 4
    assert await deliver_process_messages() == 0
    await process_service.process_start_jobs(engine_code="galaris")
    deliveries = (await db.scalars(select(ProcessMessageDispatch))).all()
    assert len(deliveries) == 4 and len({item.target_run_id for item in deliveries}) == 4
    for source in {item.source_occurrence_id for item in deliveries}:
        assert {(item.route["target_node"], item.payload["value"]) for item in deliveries if item.source_occurrence_id == source} == {
            ("awaitDispatch", "Confirmation"), ("recordNotice" if mode == "mixed" else "awaitDispatch", "Recording"),
        }
    for item in deliveries:
        received = await finish_run(db, item.target_run_id)
        assert received.status == "success" and received.launch_snapshot["start_message"]["payload"] == item.payload


def mixed_multiple_end_document(*, broken=False):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(multiple_message_end_document(broken=broken))
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    declaration = root.find(f"{ns}message[@id='Recorded']")
    declaration.tag = ns + "signal"
    declaration.set("structureRef", declaration.attrib.pop("itemRef"))
    sender = root.find(f"{ns}process[@id='Sender']")
    end = sender.find(f"{ns}endEvent[@id='dispatch']")
    result = end.find(f"{ns}messageEventDefinition[@id='AuditResult']")
    result.tag = ns + "signalEventDefinition"
    result.set("signalRef", result.attrib.pop("messageRef"))
    handler = ET.SubElement(sender, ns + "subProcess", {"id": "auditHandler", "triggeredByEvent": "true"})
    start = ET.SubElement(handler, ns + "startEvent", {"id": "localAudit", "isInterrupting": "false"})
    ET.SubElement(start, ns + "signalEventDefinition", {"signalRef": "tns:Recorded"})
    ET.SubElement(handler, ns + "endEvent", {"id": "localAuditDone"})
    ET.SubElement(handler, ns + "sequenceFlow", {"id": "handleAudit", "sourceRef": "localAudit", "targetRef": "localAuditDone"})
    receiver = root.find(f"{ns}process[@id='Audit']")
    start = receiver.find(f"{ns}startEvent/{ns}messageEventDefinition")
    start.tag = ns + "signalEventDefinition"
    start.set("signalRef", start.attrib.pop("messageRef"))
    collaboration = root.find(ns + "collaboration")
    collaboration.remove(collaboration.find(f"{ns}messageFlow[@id='AuditNotice']"))
    return ET.tostring(root, encoding="unicode")


def as_intermediate_throw(xml, *, via_link=False):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(xml)
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    sender = root.find(f"{ns}process[@id='Sender']")
    event = sender.find(f"{ns}endEvent[@id='dispatch']")
    event.tag = ns + "intermediateThrowEvent"
    source = "dispatch"
    if via_link:
        reference = event.find(ns + "eventDefinitionRef")
        slot = list(event).index(reference) if reference is not None else len(event)
        event.insert(slot, ET.Element(ns + "linkEventDefinition", {"id": "Handoff", "name": "handled"}))
        catch = ET.SubElement(sender, ns + "intermediateCatchEvent", {"id": "resumeDispatch"})
        ET.SubElement(catch, ns + "linkEventDefinition", {"name": "handled"})
        source = "resumeDispatch"
    ET.SubElement(sender, ns + "endEvent", {"id": "afterDispatch"})
    ET.SubElement(sender, ns + "sequenceFlow",
        {"id": "dispatchNext", "sourceRef": source, "targetRef": "afterDispatch"})
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize("intermediate", [False, True], ids=["end", "intermediate"])
def test_multiple_throw_keeps_the_bindings_for_message_and_signal(intermediate):
    xml = mixed_multiple_end_document()
    document, graph = select_document_process(as_intermediate_throw(xml) if intermediate else xml, "Sender")
    event = graph.node("dispatch")
    signal, message = event.throw_results if intermediate else event.end_results
    assert signal.signal.reference.id == "Recorded" and signal.data.variable == "audit"
    assert message.message.reference.id == "Dispatched" and message.data.variable == "outgoing"
    assert compile_bpmn(to_bpmn(graph)) == graph
    graph.flows[0].id = "changedFlow"
    assert compile_bpmn(edit_document_graph(document, graph, "mixed-end")) == graph


def multiple_start_document(*, shared=False, parallel=False, with_timer=False):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(mixed_multiple_end_document())
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    receiver = root.find(f"{ns}process[@id='Receiver']")
    receiver.insert(0, ET.Element(ns + "property", {"id": "auditReceived", "name": "receivedAudit", "itemSubjectRef": "tns:NoticeText"}))
    start = receiver.find(f"{ns}startEvent[@id='awaitDispatch']")
    if parallel:
        start.set("parallelMultiple", "true")
    output = start.find(ns + "dataOutput")
    start.insert(list(start).index(output), ET.Element(ns + "dataOutput", {"id": "auditOutput", "itemSubjectRef": "tns:NoticeText"}))
    link = ET.Element(ns + "dataOutputAssociation")
    ET.SubElement(link, ns + "sourceRef").text = "auditOutput"
    ET.SubElement(link, ns + "targetRef").text = "auditReceived"
    start.insert(list(start).index(start.find(ns + "dataOutputAssociation")), link)
    reference = ET.Element(ns + "dataOutputRefs")
    reference.text = "auditOutput"
    start.find(ns + "outputSet").insert(0, reference)
    signal = ET.Element(ns + "signalEventDefinition", {"id": "AuditStartDefinition", "signalRef": "tns:Recorded"})
    event_reference = start.find(ns + "eventDefinitionRef")
    if with_timer:
        timer = ET.Element(ns + "timerEventDefinition", {"id": "Deadline"})
        ET.SubElement(timer, ns + "timeDuration").text = "PT5S"
        start.insert(list(start).index(event_reference), timer)
    if shared:
        root.insert(list(root).index(root.find(ns + "process")), signal)
        signal = ET.Element(ns + "eventDefinitionRef")
        signal.text = "tns:AuditStartDefinition"
    start.insert(list(start).index(event_reference), signal)
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize("shared", [False, True], ids=["inline-signal", "shared-signal"])
def test_multiple_start_round_trips_message_and_signal_with_separate_outputs(shared):
    source = multiple_start_document(shared=shared)
    validate_bpmn_schema(source, "multiple-start.bpmn")
    xml, graph = select_document_process(source, "Receiver")
    start = graph.node("awaitDispatch")
    signal, message = start.start_triggers
    assert start.start_event == "multiple"
    assert signal.signal.reference.id == "Recorded" and signal.data.variable == "receivedAudit"
    assert message.message.reference.id == "Dispatched" and message.data.variable == "receivedText"
    assert signal.definition_ref is not None if shared else signal.definition_id == "AuditStartDefinition"
    with pytest.raises(ValueError, match="Message or Signal"):
        graph.select_start_event()
    graph.flows[0].id = "Edited"
    for exported in (to_bpmn(graph), edit_document_graph(xml, graph, "multiple-start")):
        validate_bpmn_schema(exported, "multiple-start.bpmn")
        assert compile_bpmn(exported) == graph


@pytest.mark.parametrize("shared", [False, True], ids=["inline", "shared"])
def test_parallel_multiple_start_preserves_all_triggers_after_an_edit(shared):
    source = multiple_start_document(parallel=True, shared=shared)
    source = source.replace('parallelMultiple="true"', 'parallelMultiple="true" isInterrupting="false"')
    validate_bpmn_schema(source, "parallel-multiple-start.bpmn")
    document, graph = select_document_process(source, "Receiver")
    node = graph.node("awaitDispatch")
    assert node.parallel_multiple and node.start_interrupting and len(node.start_triggers) == 2
    graph.flows[0].id = "Edited"
    for exported in (to_bpmn(graph), edit_document_graph(document, graph, "parallel-multiple-start")):
        validate_bpmn_schema(exported, "parallel-multiple-start.bpmn")
        assert compile_bpmn(exported) == graph


@pytest.mark.asyncio
async def test_each_multiple_start_trigger_creates_a_run_and_writes_its_own_data_after_restart(db, native):
    owner, _ = native
    xml = multiple_start_document(shared=True)
    sender = await create(actor_agent_id=owner.id, title="Synthetic multiple start sender", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Synthetic multiple start receiver", xml=xml, process_ref="Receiver")
    payloads = {"outgoing": {"type": "string", "value": "Shipping label"},
        "audit": {"type": "string", "value": "Audit label"}}
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data=payloads)
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(16):
        await process_service.refresh_run(launch.run_id)
        signals = (await db.scalars(select(ProcessSignalStartDelivery).where(
            ProcessSignalStartDelivery.target_process_id == receiver.id))).all()
        if len(signals) == 2:
            break
    else:
        pytest.fail("Both Signal deliveries must be staged")
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_signal_starts() == 2
    assert await deliver_process_messages() == 2
    assert await deliver_process_signal_starts() == await deliver_process_messages() == 0
    assert await deliver_process_signals() == 2
    await process_service.process_start_jobs(engine_code="galaris")
    receivers = list(await db.scalars(select(ProcessRun.id).where(ProcessRun.process_id == receiver.id)))
    assert len(receivers) == 4
    for receiver_id in receivers:
        run = await finish_run(db, receiver_id)
        assert run.status == "success", run.error_message
        via_signal = "start_signal" in run.launch_snapshot
        assert run.launch_snapshot["start_event_id"] == "awaitDispatch"
        received = run.data or {}
        variable, other = ("receivedAudit", "receivedText") if via_signal else ("receivedText", "receivedAudit")
        assert received[variable] == payloads["audit" if via_signal else "outgoing"]
        assert received.get(other, {}).get("value") is None


@pytest.mark.asyncio
@pytest.mark.parametrize("continuation", ["end", "sequence", "link"])
@pytest.mark.parametrize("broken", [False, True], ids=["message-and-signal", "no-partial-broadcast"])
async def test_multiple_throw_broadcasts_once_per_token_even_to_its_own_scope(db, native, broken, continuation):
    owner, _ = native
    xml = mixed_multiple_end_document(broken=broken)
    if continuation != "end":
        xml = as_intermediate_throw(xml, via_link=continuation == "link")
    sender = await create(actor_agent_id=owner.id, title="Synthetic multiple ending", xml=xml, process_ref="Sender")
    for process in ("Receiver", "Audit"):
        await create(actor_agent_id=owner.id, title=process, xml=xml, process_ref=process)
    payloads = {"outgoing": {"type": "string", "value": "Shipping label"},
        "audit": {"type": "string", "value": "Audit label"}}
    start = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data=payloads)
    await process_service.process_start_jobs(engine_code="galaris")
    if broken:
        assert (await finish_run(db, start.run_id)).status == "error"
        assert await db.scalar(select(ProcessMessageDispatch.id).limit(1)) is None
        assert await deliver_process_signals() == await deliver_process_signal_starts() == 0
        return
    for _ in range(12):
        await process_service.refresh_run(start.run_id)
        if len((await db.scalars(select(ProcessSignalDelivery))).all()) == 2:
            break
    signals = (await db.scalars(select(ProcessSignalDelivery))).all()
    messages = (await db.scalars(select(ProcessMessageDispatch))).all()
    assert len(signals) == len(messages) == 2
    assert all(item.payload == payloads["audit"] for item in signals)
    assert all(item.payload == payloads["outgoing"] for item in messages)
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_signals() == 2
    assert await deliver_process_signal_starts() == 2
    assert await deliver_process_messages() == 2
    assert (await finish_run(db, start.run_id)).status == "success"
    assert await deliver_process_signals() == await deliver_process_signal_starts() == await deliver_process_messages() == 0
    keys = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == start.run_id)))
    assert keys.count("localAudit") == keys.count("localAuditDone") == 2
    if continuation != "end":
        assert keys.count("afterDispatch") == 2
    if continuation == "link":
        assert keys.count("resumeDispatch") == 2


def escalation_multiple_end_document(*, interrupting=False, local_handler=True, broken=False):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(mixed_multiple_end_document(broken=broken))
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    escalation = root.find(f"{ns}signal[@id='Recorded']")
    escalation.tag = ns + "escalation"
    escalation.set("escalationCode", "AUDIT_RECORDED")
    sender = root.find(f"{ns}process[@id='Sender']")
    end = sender.find(f"{ns}endEvent[@id='dispatch']/{ns}signalEventDefinition")
    end.tag = ns + "escalationEventDefinition"
    end.set("escalationRef", end.attrib.pop("signalRef"))
    handler = sender.find(f"{ns}subProcess[@id='auditHandler']")
    if local_handler:
        start = handler.find(ns + "startEvent")
        start.set("isInterrupting", str(interrupting).lower())
        definition = start.find(ns + "signalEventDefinition")
        definition.tag = ns + "escalationEventDefinition"
        definition.set("escalationRef", definition.attrib.pop("signalRef"))
    else:
        sender.remove(handler)
    unused = root.find(f"{ns}process[@id='Audit']/{ns}startEvent")
    unused.remove(unused.find(ns + "signalEventDefinition"))
    return ET.tostring(root, encoding="unicode")


def test_escalation_multiple_end_keeps_the_typed_binding_and_inline_definition():
    document, graph = select_document_process(escalation_multiple_end_document(), "Sender")
    escalation, message = graph.node("dispatch").end_results
    assert escalation.escalation.code == "AUDIT_RECORDED" and escalation.definition_id == "AuditResult"
    assert escalation.data.variable == "audit" and message.data.variable == "outgoing"
    assert compile_bpmn(to_bpmn(graph)) == graph
    graph.flows[0].id = "changedFlow"
    assert compile_bpmn(edit_document_graph(document, graph, "escalation-end")) == graph


def terminate_multiple_end_document(*, shared=False, embedded=False, broken=False):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(message_event_document(parallel=True))
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    sender = root.find(f"{ns}process[@id='Sender']")
    end = sender.find(f"{ns}endEvent[@id='dispatch']")
    terminate = ET.Element(ns + "terminateEventDefinition", {"id": "StopAfterDispatch"})
    if shared:
        root.insert(list(root).index(sender), terminate)
        terminate = ET.Element(ns + "eventDefinitionRef")
        terminate.text = "tns:StopAfterDispatch"
    end.insert(list(end).index(end.find(ns + "eventDefinitionRef")), terminate)
    if broken:
        collaboration = root.find(ns + "collaboration")
        collaboration.insert(2, ET.Element(ns + "participant", {"id": "Outside"}))
        collaboration.find(ns + "messageFlow").set("targetRef", "tns:Outside")
    if embedded:
        scope = ET.Element(ns + "subProcess", {"id": "shipment"})
        for element in list(sender):
            if element.tag not in {ns + "extensionElements", ns + "property"} and element.get("id") != "startSend":
                sender.remove(element)
                scope.append(element)
        scope.insert(0, ET.Element(ns + "startEvent", {"id": "innerStart"}))
        scope.find(f"{ns}sequenceFlow[@id='toFork']").set("sourceRef", "innerStart")
        sender.append(scope)
        ET.SubElement(sender, ns + "endEvent", {"id": "continued"})
        ET.SubElement(sender, ns + "endEvent", {"id": "independent"})
        for key, source, target in (("ship", "startSend", "shipment"), ("continue", "shipment", "continued"),
                                    ("independentBranch", "startSend", "independent")):
            ET.SubElement(sender, ns + "sequenceFlow", {"id": key, "sourceRef": source, "targetRef": target})
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize("shared", [False, True], ids=["inline", "shared"])
def test_terminate_multiple_end_keeps_its_data_less_definition_and_the_message_port(shared):
    document, graph = select_document_process(terminate_multiple_end_document(shared=shared), "Sender")
    terminate, message = graph.node("dispatch").end_results
    assert (terminate.definition_ref.id if shared else terminate.definition_id) == "StopAfterDispatch"
    assert terminate.data is None and message.data.variable == "outgoing"
    exported = to_bpmn(graph)
    validate_bpmn_schema(exported, location="multiple-terminate.bpmn")
    assert compile_bpmn(exported) == graph
    graph.flows[0].id = "changedFlow"
    assert compile_bpmn(edit_document_graph(document, graph, "terminate-end")) == graph


@pytest.mark.asyncio
@pytest.mark.parametrize(("embedded", "broken"), [(False, False), (True, False), (False, True)],
    ids=["root", "embedded", "invalid-message-route"])
async def test_multiple_end_publishes_its_message_once_and_terminates_its_scope(db, native, embedded, broken):
    owner, _ = native
    xml = terminate_multiple_end_document(embedded=embedded, broken=broken)
    sender = await create(actor_agent_id=owner.id, title="Synthetic terminating dispatch", xml=xml, process_ref="Sender")
    await create(actor_agent_id=owner.id, title="Synthetic dispatch recipient", xml=xml, process_ref="Receiver")
    payload = {"type": "string", "value": "Synthetic dispatch notice"}
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": payload})
    await process_service.process_start_jobs(engine_code="galaris")
    run = await finish_run(db, launch.run_id)
    messages = (await db.scalars(select(ProcessMessageDispatch))).all()
    if broken:
        assert run.status == "error" and not messages
        assert not run.engine_metadata["native"].get("terminated")
        return
    assert run.status == "success", run.error_message
    assert len(messages) == 1 and messages[0].payload == payload
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    visits = (await db.execute(select(ProcessNodeRun.node_key, ProcessNodeRun.status)
        .where(ProcessNodeRun.run_id == run.id))).all()
    assert sorted(status for key, status in visits if key == "dispatch") == ["cancelled", "success"]
    assert bool(run.engine_metadata["native"].get("terminated")) == (not embedded)
    if embedded:
        assert {"shipment", "continued", "independent"} <= {key for key, status in visits if status == "success"}


def error_multiple_end_document(*, caught=True, broken=False, shared=False, with_signal=False, terminate=False):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(escalation_multiple_end_document(interrupting=True, local_handler=caught, broken=broken))
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    declaration = root.find(f"{ns}escalation[@id='Recorded']")
    declaration.tag = ns + "error"
    declaration.set("errorCode", declaration.attrib.pop("escalationCode"))
    sender = root.find(f"{ns}process[@id='Sender']")
    for definition in sender.iter(ns + "escalationEventDefinition"):
        definition.tag = ns + "errorEventDefinition"
        definition.set("errorRef", definition.attrib.pop("escalationRef"))
    end = sender.find(f"{ns}endEvent[@id='dispatch']")
    if terminate:
        end.insert(list(end).index(end.find(ns + "eventDefinitionRef")),
            ET.Element(ns + "terminateEventDefinition", {"id": "StopDispatch"}))
    if with_signal:
        root.insert(list(root).index(sender), ET.Element(ns + "signal", {"id": "ReviewNeeded", "structureRef": "tns:NoticeText"}))
        audit = root.find(f"{ns}process[@id='Audit']/{ns}startEvent")
        ET.SubElement(audit, ns + "signalEventDefinition", {"signalRef": "tns:ReviewNeeded"})
        end.insert(1, ET.Element(ns + "dataInput", {"id": "reviewValue", "itemSubjectRef": "tns:NoticeText"}))
        association = ET.Element(ns + "dataInputAssociation")
        ET.SubElement(association, ns + "sourceRef").text = "auditData"
        ET.SubElement(association, ns + "targetRef").text = "reviewValue"
        end.insert(list(end).index(end.find(ns + "inputSet")), association)
        reference = ET.Element(ns + "dataInputRefs")
        reference.text = "reviewValue"
        end.find(ns + "inputSet").insert(1, reference)
        end.insert(list(end).index(end.find(ns + "eventDefinitionRef")),
            ET.Element(ns + "signalEventDefinition", {"signalRef": "tns:ReviewNeeded"}))
    if shared:
        assert not with_signal
        definition = end.find(ns + "errorEventDefinition")
        end.remove(definition)
        reference = ET.Element(ns + "eventDefinitionRef")
        reference.text = "tns:AuditResult"
        end.insert(list(end).index(end.find(ns + "eventDefinitionRef")), reference)
        root.insert(list(root).index(sender), definition)
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize("shared", [False, True], ids=["inline", "shared"])
@pytest.mark.parametrize("terminate", [False, True], ids=["error", "error-and-terminate"])
def test_error_multiple_end_keeps_the_declared_error_and_typed_detail(shared, terminate):
    xml = error_multiple_end_document(shared=shared, terminate=terminate)
    validate_bpmn_schema(xml, location="multiple-error.bpmn")
    document, graph = select_document_process(xml, "Sender")
    results = graph.node("dispatch").end_results
    assert [result.definition_id for result in results if result.data is None] == (["StopDispatch"] if terminate else [])
    error, message = [result for result in results if result.data is not None]
    assert error.error.code == "AUDIT_RECORDED"
    assert (error.definition_ref.id if shared else error.definition_id) == "AuditResult"
    assert error.data.variable == "audit" and message.data.variable == "outgoing"
    exported = to_bpmn(graph)
    validate_bpmn_schema(exported, location="exported-multiple-error.bpmn")
    assert compile_bpmn(exported) == graph
    graph.flows[0].id = "changedFlow"
    assert compile_bpmn(edit_document_graph(document, graph, "error-end")) == graph


@pytest.mark.asyncio
@pytest.mark.parametrize(("caught", "broken", "with_signal", "terminate"), [
    (True, False, False, False), (False, False, False, False), (True, True, True, False), (False, False, True, False),
    (True, False, False, True), (False, False, True, True)],
    ids=["caught", "uncaught", "invalid-message-route", "message-signal-and-error", "terminate-and-caught-error", "terminate-and-uncaught-error"])
async def test_multiple_end_publishes_its_message_and_interrupts_with_its_error(db, native, caught, broken, with_signal, terminate):
    owner, _ = native
    xml = error_multiple_end_document(caught=caught, broken=broken, with_signal=with_signal, terminate=terminate)
    sender = await create(actor_agent_id=owner.id, title="Synthetic shipping failure", xml=xml, process_ref="Sender")
    await create(actor_agent_id=owner.id, title="Synthetic shipping recipient", xml=xml, process_ref="Receiver")
    if with_signal:
        await create(actor_agent_id=owner.id, title="Synthetic signal recipient", xml=xml, process_ref="Audit")
    payloads = {"outgoing": {"type": "string", "value": "Synthetic notice"},
        "audit": {"type": "string", "value": "Synthetic failure detail"}}
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data=payloads)
    await process_service.process_start_jobs(engine_code="galaris")
    run = await finish_run(db, launch.run_id)
    messages = (await db.scalars(select(ProcessMessageDispatch))).all()
    signals = (await db.scalars(select(ProcessSignalStartDelivery))).all()
    journal = (await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == run.id,
        ProcessRunEvent.event_type == "node.error.caught"))).all()
    if broken:
        assert run.status == "error" and run.error_code != "AUDIT_RECORDED"
        assert not messages and not signals and not journal
        return
    assert len(messages) == 1 and messages[0].payload == payloads["outgoing"]
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    if with_signal:
        assert len(signals) == 1 and signals[0].payload == payloads["audit"]
        assert await deliver_process_signal_starts() == 1
        assert await deliver_process_signal_starts() == 0
    if caught:
        assert run.status == "success", run.error_message
        assert len(journal) == 1 and journal[0].payload["event_subprocess"] == "auditHandler"
        error = journal[0].payload["error"]
    else:
        assert run.status == "error" and run.error_code == "AUDIT_RECORDED"
        assert not journal
        error = run.engine_metadata["native"]["error"]
    assert error["code"] == "AUDIT_RECORDED" and error["payload"] == payloads["audit"]
    statuses = (await db.scalars(select(ProcessNodeRun.status).where(ProcessNodeRun.run_id == run.id,
        ProcessNodeRun.node_key == "dispatch"))).all()
    assert sorted(statuses) == ["cancelled", "success"]


@pytest.mark.asyncio
@pytest.mark.parametrize("intermediate", [False, True], ids=["end", "intermediate"])
@pytest.mark.parametrize(("interrupting", "broken"), [(False, False), (True, False), (False, True)],
    ids=["non-interrupting", "interrupting", "invalid-message-route"])
async def test_multiple_throw_dispatches_the_message_and_its_typed_escalation_once(db, native, interrupting, broken, intermediate):
    owner, _ = native
    xml = escalation_multiple_end_document(interrupting=interrupting, broken=broken)
    if intermediate:
        xml = as_intermediate_throw(xml)
    sender = await create(actor_agent_id=owner.id, title="Synthetic shipping escalation", xml=xml, process_ref="Sender")
    await create(actor_agent_id=owner.id, title="Synthetic shipment receiver", xml=xml, process_ref="Receiver")
    payloads = {"outgoing": {"type": "string", "value": "Shipping label"},
        "audit": {"type": "string", "value": "Audit label"}}
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data=payloads)
    await process_service.process_start_jobs(engine_code="galaris")
    event_query = select(ProcessRunEvent).where(ProcessRunEvent.run_id == launch.run_id,
        ProcessRunEvent.event_type == "node.escalation.thrown")
    if not broken:
        for _ in range(12):
            await process_service.refresh_run(launch.run_id)
            if await db.scalar(event_query.limit(1)) is not None:
                break
        registry.register(native_engine.NativeProcessEngine())
    result = await finish_run(db, launch.run_id)
    notices = (await db.scalars(event_query)).all()
    messages = (await db.scalars(select(ProcessMessageDispatch))).all()
    if broken:
        assert result.status == "error" and not notices and not messages
        return
    assert result.status == "success", result.error_message
    count = 1 if interrupting else 2
    assert len(notices) == len(messages) == count
    assert all(item.payload["payload"] == payloads["audit"] for item in notices)
    assert all(item.payload == payloads["outgoing"] for item in messages)
    assert await deliver_process_messages() == count
    assert await deliver_process_messages() == 0
    keys = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == launch.run_id)))
    assert keys.count("localAudit") == keys.count("localAuditDone") == count
    if intermediate:
        assert keys.count("afterDispatch") == (0 if interrupting else count)


@pytest.mark.asyncio
@pytest.mark.parametrize(("result", "intermediate"), [("escalation", False), ("escalation", True), ("error", False)],
    ids=["end-escalation", "intermediate-escalation", "end-error"])
async def test_multiple_throw_passes_its_typed_event_to_the_calling_process(db, native, result, intermediate):
    owner, _ = native
    xml = escalation_multiple_end_document(local_handler=False) if result == "escalation" else error_multiple_end_document(caught=False)
    if intermediate:
        xml = as_intermediate_throw(xml)
    source = await create(actor_agent_id=owner.id, title="Synthetic called escalation", xml=xml, process_ref="Sender")
    variables = compile_bpmn(xml, process_ref="Sender").variables
    names = [variable.name for variable in variables]
    graph = Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn", variables=variables,
        nodes=[Node(id="entry", kind="start", inputs=names), Node(id="ship", kind="call", inputs=names,
            config={"process_code": source.code}), Node(id="finished", kind="end")],
        flows=[Flow(id="launchShipment", source="entry", target="ship"), Flow(id="completed", source="ship", target="finished")])
    if result == "error":
        add_boundary(graph, "ship", "recovery", "AUDIT_RECORDED")
    caller = await create(actor_agent_id=owner.id, title="Synthetic caller", graph=graph)
    inputs = {name: {"type": "string", "value": f"Synthetic {name}"} for name in names}
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=caller.code, input_data=inputs)
    await process_service.process_start_jobs(engine_code="galaris")
    parent = launch.run_id
    for _ in range(12):
        await process_service.refresh_run(parent)
        if child := await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == parent)):
            break
    else:
        pytest.fail("The Call Activity must admit the sender")
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(12):
        await process_service.refresh_run(child)
    if result == "escalation":
        waits = (await db.scalars(select(ProcessNodeRun.status).where(ProcessNodeRun.run_id == child,
            ProcessNodeRun.node_key == "dispatch"))).all()
        assert waits == ["waiting", "waiting"]
        assert await db.scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == child,
            ProcessNodeRun.node_key == "afterDispatch").limit(1)) is None
    registry.register(native_engine.NativeProcessEngine())
    for _ in range(40):
        await process_service.refresh_run(child)
        finished = await process_service.refresh_run(parent)
        if finished.status in process_service.TERMINAL_STATUSES:
            break
    assert finished.status == "success", finished.error_message
    if result == "escalation":
        acknowledgements = (await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == parent,
            ProcessRunEvent.event_type == "run.escalation.accepted"))).all()
        assert len(acknowledgements) == 2
        assert len((await db.scalars(select(ProcessMessageDispatch.id))).all()) == 2
        if intermediate:
            continued = (await db.scalars(select(ProcessNodeRun.status).where(ProcessNodeRun.run_id == child,
                ProcessNodeRun.node_key == "afterDispatch"))).all()
            assert continued == ["success", "success"]
    else:
        receipt = await db.scalar(select(ProcessRunEvent).where(ProcessRunEvent.run_id == parent,
            ProcessRunEvent.event_type == "node.error.caught"))
        assert receipt is not None and receipt.payload["boundary"] == "recovery"
        assert receipt.payload["error"]["payload"] == inputs["audit"]
        assert len((await db.scalars(select(ProcessMessageDispatch.id))).all()) == 1


def completion_message_document(*, second_condition="$numberOfCompletedInstances = 1"):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(message_event_document(terminal=False))
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    sender = root.find(f"{ns}process[@id='Sender']")
    initial = sender.find(f"{ns}intermediateThrowEvent[@id='dispatch']")
    sender.remove(initial)
    for flow in sender.findall(ns + "sequenceFlow"):
        for endpoint in ("sourceRef", "targetRef"):
            if flow.get(endpoint) == "dispatch":
                flow.set(endpoint, "Batch")
    batch = ET.SubElement(sender, ns + "subProcess", {"id": "Batch"})
    loop = ET.SubElement(batch, ns + "multiInstanceLoopCharacteristics", {"behavior": "Complex", "isSequential": "true"})
    ET.SubElement(loop, ns + "loopCardinality").text = "2"
    for key, condition, suffix in [("dispatch", "true()", " regular"), ("dispatchAgain", second_condition, " extra")]:
        rule = ET.SubElement(loop, ns + "complexBehaviorDefinition", {"id": key + "Rule"})
        ET.SubElement(rule, ns + "condition").text = condition
        event = ET.SubElement(rule, ns + "event", {"id": key})
        port = key + "Value"
        ET.SubElement(event, ns + "dataInput", {"id": port, "itemSubjectRef": "tns:NoticeText"})
        binding = ET.SubElement(event, ns + "dataInputAssociation")
        ET.SubElement(binding, ns + "targetRef").text = port
        ET.SubElement(binding, ns + "transformation").text = f"concat($outgoing, '{suffix} ', $numberOfCompletedInstances)"
        ET.SubElement(ET.SubElement(event, ns + "inputSet"), ns + "dataInputRefs").text = port
        if key == "dispatch":
            ET.SubElement(event, ns + "eventDefinitionRef").text = "tns:DispatchDefinition"
        else:
            ET.SubElement(event, ns + "messageEventDefinition", {"id": "ExtraMessage", "messageRef": "tns:Dispatched"})
    ET.SubElement(batch, ns + "startEvent", {"id": "BatchStart"})
    ET.SubElement(batch, ns + "endEvent", {"id": "BatchEnd"})
    ET.SubElement(batch, ns + "sequenceFlow", {"id": "step", "sourceRef": "BatchStart", "targetRef": "BatchEnd"})
    collaboration = root.find(ns + "collaboration")
    original = next(flow for flow in collaboration.findall(ns + "messageFlow") if flow.attrib["sourceRef"].rsplit(":", 1)[-1] == "dispatch")
    ET.SubElement(collaboration, ns + "messageFlow", {**original.attrib, "id": "ExtraFlow", "sourceRef": "dispatchAgain"})
    return ET.tostring(root, encoding="unicode")


def test_complex_message_rules_round_trip_inline_and_shared_definitions():
    source = completion_message_document()
    validate_bpmn_schema(source, "synthetic-message.bpmn")
    validate_collaboration_connections(parseString(source).documentElement)
    graph = compile_bpmn(source, process_ref="Sender")
    rules = graph.node("Batch").multi_instance.notification.rules
    assert [rule.message.reference.id for rule in rules] == ["Dispatched", "Dispatched"]
    assert rules[0].definition_ref.id == "DispatchDefinition" and rules[1].definition_id == "ExtraMessage"
    exported = to_bpmn(graph)
    validate_bpmn_schema(exported, "synthetic-message.bpmn")
    assert compile_bpmn(exported).model_dump() == graph.model_dump()

    root = ET.fromstring(source)
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    collaboration = root.find(f"{{{BPMN}}}collaboration")
    primary = collaboration.find(f"{{{BPMN}}}messageFlow[@id='ShippingNotice']")
    ET.SubElement(collaboration, f"{{{BPMN}}}messageFlow", {**primary.attrib, "id": "DuplicateNotice"})
    fanout = ET.tostring(root, encoding="unicode")
    validate_collaboration_connections(parseString(fanout).documentElement)
    selected, graph = select_document_process(fanout, "Sender")
    assert [route.flow for route in message_routes(selected, "dispatch", rules[0].message.reference)] == ["ShippingNotice", "DuplicateNotice"]
    graph.node("Batch").multi_instance.notification.rules.pop()
    with pytest.raises(ValueError, match="dispatchAgain is still referenced by ExtraFlow"):
        edit_document_graph(selected, graph, "synthetic")


@pytest.mark.asyncio
@pytest.mark.parametrize("invalid", [False, True])
async def test_complex_message_rules_deliver_all_true_rules_after_restart(db, native, invalid):
    owner, _ = native
    document = completion_message_document(second_condition="42" if invalid else "$numberOfCompletedInstances = 1")
    sender = await create(actor_agent_id=owner.id, title="Synthetic multi-instance sender", xml=document, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Synthetic multi-instance receiver", xml=document, process_ref="Receiver")
    _, graph = select_document_process(document, "Sender")
    graph.node("Batch").title = "Updated batch"
    graph.flows[0].id = "enterBatch"
    saved = await update(sender.code, owner.id, expected_revision=1, graph=graph)
    validate_bpmn_schema(saved["xml"], "synthetic-message.bpmn")
    assert compile_bpmn(saved["xml"]).model_dump() == graph.model_dump()
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code,
        input_data={"outgoing": {"type": "string", "value": "Synthetic"}})
    await process_service.process_start_jobs(engine_code="galaris")
    emitted = await finish_run(db, launch.run_id)
    dispatches = list(await db.scalars(select(ProcessMessageDispatch)))
    if invalid:
        assert emitted.status == "error" and "Boolean" in emitted.error_message
        assert dispatches == []
        return
    assert emitted.status == "success", emitted.error_message
    expected = {"Synthetic regular 1", "Synthetic regular 2", "Synthetic extra 1"}
    assert {row.payload["value"] for row in dispatches} == expected and len(dispatches) == 3
    assert len({row.source_occurrence_id for row in dispatches}) == 2
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_messages() == 3 and await deliver_process_messages() == 0
    await process_service.process_start_jobs(engine_code="galaris")
    identities = list(await db.scalars(select(ProcessRun.id).where(ProcessRun.process_id == receiver.id)))
    assert len(identities) == 3
    received = []
    for identity in identities:
        finished = await finish_run(db, identity)
        assert finished.status == "success", finished.error_message
        received.append(finished.output["receivedText"]["value"])
    assert set(received) == expected


@pytest.mark.parametrize(("process", "node"), [("Sender", "dispatch"), ("Receiver", "awaitDispatch")])
def test_bpmn_message_end_and_start_data_round_trip(process, node):
    graph = compile_bpmn(message_event_document(), process_ref=process)
    event = graph.node(node)
    assert (event.end_event, event.start_event) == (("message", None) if process == "Sender" else (None, "message"))
    assert event.message_data is not None
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


@pytest.mark.asyncio
@pytest.mark.parametrize(("terminal", "count"), [(True, 2), (False, 1)], ids=["two-end-tokens", "intermediate"])
async def test_bpmn_message_event_delivers_each_typed_token_after_restart(db, native, terminal, count):
    owner, _ = native
    document = message_event_document(terminal=terminal, parallel=terminal, standalone_start=terminal)
    sender = await create(actor_agent_id=owner.id, title="Dispatch data", xml=document, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Receive data", xml=document, process_ref="Receiver")
    graph = compile_bpmn(receiver.bpmn_xml)
    graph.nodes.append(Node(id="archive", kind="subprocess",
        body=Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn", nodes=[], flows=[])))
    graph.outgoing("awaitDispatch")[0].target = "archive"
    graph.flows.append(Flow(id="completeArchive", source="archive", target="endReceive"))
    saved = await update(receiver.code, owner.id, expected_revision=1, graph=graph)
    saved_events = ET.fromstring(saved["xml"]).findall(f".//{{{BPMN}}}eventDefinitionRef")
    assert [node.text for node in saved_events] == ["tns:DispatchDefinition", "tns:DispatchDefinition"]
    assert compile_bpmn(saved["xml"]).model_dump() == graph.model_dump()

    if not terminal:
        awaiting = await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={})
        await process_service.process_start_jobs(engine_code="galaris")
        await armed(db, awaiting.run_id, "awaitDispatch")
    data = {"type": "string", "value": "Synthetic delivery 456"}
    emission = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": data})
    await process_service.process_start_jobs(engine_code="galaris")
    emitter = await finish_run(db, emission.run_id)
    assert emitter.status == "success", emitter.error_message
    dispatches = list(await db.scalars(select(ProcessMessageDispatch)))
    assert len(dispatches) == count
    assert all(delivery.payload == data for delivery in dispatches)
    assert len({delivery.source_occurrence_id for delivery in dispatches}) == count
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_messages() == count
    assert await deliver_process_messages() == 0
    await process_service.process_start_jobs(engine_code="galaris")
    recipient_ids = list(await db.scalars(select(ProcessRun.id).where(ProcessRun.process_id == receiver.id)))
    assert len(recipient_ids) == count
    for identity in recipient_ids:
        recipient = await finish_run(db, identity)
        assert recipient.status == "success", recipient.error_message
        assert recipient.output == recipient.data == {"receivedText": data}


def test_bpmn_message_end_requires_a_multiple_event_for_multiple_outgoing_message_flows():
    root = ET.fromstring(message_event_document())
    root.set("xmlns:tns", root.get("targetNamespace"))
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    collaboration = root.find(f"{{{BPMN}}}collaboration")
    assert collaboration is not None
    ET.SubElement(collaboration, f"{{{BPMN}}}messageFlow",
        {"id": "AnotherFlow", "sourceRef": "tns:dispatch", "targetRef": "tns:awaitDispatch"})
    xml, graph = select_document_process(ET.tostring(root, encoding="unicode"), "Sender")
    message = graph.node("dispatch").message
    assert message is not None
    with pytest.raises(ValueError, match="require a Multiple End Event"):
        message_routes(xml, "dispatch", message.reference)


@pytest.mark.asyncio
async def test_bpmn_message_start_rejects_incompatible_data_before_creating_a_run(db, native):
    owner, _ = native
    xml = message_event_document()
    sender = await create(actor_agent_id=owner.id, title="Send text", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Expect a boolean", process_ref="Receiver",
        xml=xml.replace('structureRef="xsd:string"', 'structureRef="xsd:boolean"'))
    receiver_id = receiver.id
    emission = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code,
        input_data={"outgoing": {"type": "string", "value": "Synthetic delivery"}})
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, emission.run_id)).status == "success"
    assert await deliver_process_messages() == 0
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.process_id == receiver_id)) is None
    delivery = (await db.scalars(select(ProcessMessageDispatch))).one()
    assert delivery.delivered_at is None and delivery.target_run_id is None
