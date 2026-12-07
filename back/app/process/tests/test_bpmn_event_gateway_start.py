"""Instantiating Event-Based Gateways select and continue their triggered branches."""

import asyncio
from datetime import datetime, timedelta, timezone
import json
from uuid import UUID, uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, Flow, Node, Workflow, compile_bpmn, to_bpmn, validate_graph
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessMessageDispatch, ProcessNodeRun, ProcessRun, ProcessRunEvent, ProcessSignalStartDelivery
from app.process.native_definitions import create, update
from app.process.signal_dispatch import deliver_process_signal_starts
from app.process.values import Variable
from app.process.wait_events import ProcessSignal, signal_run
from core.database import get_db_session

from .test_bpmn_message_data import message_document
from .test_bpmn_message_dispatch import gateway_exchange
from .test_bpmn_message_events import message_event_document
from .test_bpmn_signal_data import data_xml, sender_xml
from .test_bpmn_signal_events import EMITTERS, signal_xml
from .test_native_bpmn import committed_native as committed_native, finish_run, native as native
from .test_wait_events import armed


def event_gateway_exchange(*, catches=False, instantiate="true", parallel=False, hold=False):
    if catches:
        xml = message_event_document(terminal=False, standalone_start=False)
    else:
        xml = message_document()
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(xml)
    root.set("xmlns:tns", root.get("targetNamespace"))
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    root.insert(0, ET.Element(ns + "message", {"id": "BackOrder"}))
    sender = root.find(f"{ns}process[@id='Sender']")
    receiver = root.find(f"{ns}process[@id='Receiver']")
    assert sender is not None and receiver is not None
    ET.SubElement(sender, ns + "startEvent", {"id": "startBackOrder"})
    send_back_order = ET.SubElement(sender, ns + ("intermediateThrowEvent" if catches else "sendTask"), {"id": "sendBackOrder"})
    ET.SubElement(sender, ns + "sequenceFlow", {"id": "toBackOrder", "sourceRef": "startBackOrder", "targetRef": "sendBackOrder"})
    ET.SubElement(sender, ns + "sequenceFlow", {"id": "endBackOrder", "sourceRef": "sendBackOrder", "targetRef": "endSend"})
    receiver.remove(receiver.find(f"{ns}startEvent[@id='startReceive']"))
    receiver.find(f"{ns}sequenceFlow[@id='toWait']").set("sourceRef", "chooseArrival")
    gateway = ET.SubElement(receiver, ns + "eventBasedGateway", {"id": "chooseArrival", "instantiate": instantiate})
    wait_for_back_order = ET.SubElement(receiver, ns + ("intermediateCatchEvent" if catches else "receiveTask"), {"id": "awaitBackOrder"})
    ET.SubElement(receiver, ns + "sequenceFlow", {"id": "backOrder", "sourceRef": "chooseArrival", "targetRef": "awaitBackOrder"})
    ET.SubElement(receiver, ns + "endEvent", {"id": "doneBackOrder"})
    if hold:
        timer = ET.SubElement(receiver, ns + "intermediateCatchEvent", {"id": "hold"})
        definition = ET.SubElement(timer, ns + "timerEventDefinition")
        ET.SubElement(definition, ns + "timeDuration").text = "PT1H"
        ET.SubElement(receiver, ns + "sequenceFlow", {"id": "holdBackOrder", "sourceRef": "awaitBackOrder", "targetRef": "hold"})
    ET.SubElement(receiver, ns + "sequenceFlow",
        {"id": "closeBackOrder", "sourceRef": "hold" if hold else "awaitBackOrder", "targetRef": "doneBackOrder"})
    for event in (send_back_order, wait_for_back_order):
        if catches:
            ET.SubElement(event, ns + "messageEventDefinition", {"messageRef": "tns:BackOrder"})
        else:
            event.set("messageRef", "tns:BackOrder")
    ET.SubElement(root.find(ns + "collaboration"), ns + "messageFlow",
        {"id": "BackOrderNotice", "sourceRef": "tns:sendBackOrder", "targetRef": "tns:awaitBackOrder", "messageRef": "tns:BackOrder"})
    if parallel:
        gateway.set("eventGatewayType", "Parallel")
        ext = f"{{{GALARIS}}}"
        settings = ET.Element(ns + "extensionElements")
        sender.insert(0, settings)
        ET.SubElement(settings, ext + "workflow").text = json.dumps({"schema_version": "galaris.bpmn/v2",
            "token_semantics": "bpmn", "variables": [{"name": "order", "type": "string", "nullable": False}]})
        for identity, field, value in (
            ("startSend", "variables", {"inputs": ["outgoing", "order"]}),
            ("startBackOrder", "variables", {"inputs": ["order"]}),
            ("dispatch", "variables", {"inputs": ["order"]}),
            ("dispatch", "config", {"correlation_variable": "order"}),
            ("sendBackOrder", "variables", {"inputs": ["order"]}),
            ("sendBackOrder", "config", {"correlation_variable": "order"}),
        ):
            node = next(item for item in sender if item.get("id") == identity)
            settings = node.find(ns + "extensionElements")
            if settings is None:
                settings = ET.Element(ns + "extensionElements")
                node.insert(0, settings)
            element = settings.find(ext + field)
            if element is None:
                element = ET.SubElement(settings, ext + field)
            element.text = json.dumps(value)
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize("catches", [False, True], ids=["receive-work_items", "catch-events"])
def test_instantiating_gateway_is_the_entry_for_each_of_its_messages(catches):
    graph = compile_bpmn(event_gateway_exchange(catches=catches, instantiate="1"), process_ref="Receiver")
    assert graph.node("chooseArrival").instantiate
    for identity in ("awaitDispatch", "awaitBackOrder"):
        catch = graph.node(identity)
        assert graph.message_start(catch.id, catch.message.reference) == catch
        assert graph.instantiating_gateway_flow(catch).source == "chooseArrival"
        with pytest.raises(ValueError, match="does not match"):
            graph.message_start(catch.id, None)
    with pytest.raises(ValueError, match="requires a BPMN Message"):
        graph.select_start_event()
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("xml", "error"), [
    (gateway_exchange().replace('id="chooseDelivery"', 'id="chooseDelivery" instantiate="true"'), "cannot have incoming sequence flows"),
    (gateway_exchange().replace('id="chooseDelivery"', 'id="chooseDelivery" instantiate="true" eventGatewayType="Parallel"')
        .replace('targetRef="chooseDelivery"/>', 'targetRef="endReceive"/>'), "require BPMN Message branches"),
], ids=["incoming-flow", "unsupported-parallel-trigger"])
def test_invalid_instantiating_gateway_is_rejected_on_import(xml, error):
    with pytest.raises(ValueError, match=error):
        compile_bpmn(xml, process_ref="Receiver")


def signal_gateway() -> str:
    return signal_xml('''
      <eventBasedGateway id="entry" instantiate="true"/>
      <intermediateCatchEvent id="alternative"><eventDefinitionRef>local:release_event</eventDefinitionRef></intermediateCatchEvent>
      <intermediateCatchEvent id="preferred"><eventDefinitionRef>local:release_event</eventDefinitionRef></intermediateCatchEvent>
      <endEvent id="alternative_done"/><endEvent id="preferred_done"/>
      <sequenceFlow id="first" sourceRef="entry" targetRef="preferred"/>
      <sequenceFlow id="second" sourceRef="entry" targetRef="alternative"/>
      <sequenceFlow id="chosen" sourceRef="preferred" targetRef="preferred_done"/>
      <sequenceFlow id="other" sourceRef="alternative" targetRef="alternative_done"/>
    ''')


def test_exclusive_gateway_accepts_a_mixture_of_signal_and_message_triggers():
    xml = signal_gateway().replace('<signal id=', '<message id="Dispatch"/><signal id=', 1).replace(
        'id="alternative"><eventDefinitionRef>local:release_event</eventDefinitionRef>',
        'id="alternative"><messageEventDefinition messageRef="local:Dispatch"/>')
    graph = compile_bpmn(xml)
    signal = graph.node("preferred").signal
    assert graph.signal_start("preferred", signal.reference).id == "preferred"
    assert graph.message_start("alternative", graph.node("alternative").message.reference).id == "alternative"
    with pytest.raises(ValueError, match="requires a BPMN Message or Signal"):
        graph.select_start_event()
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    with pytest.raises(ValueError, match="parallel instantiating Event-Based Gateways require BPMN Message"):
        compile_bpmn(xml.replace('instantiate="true"', 'instantiate="true" eventGatewayType="Parallel"'))


@pytest.mark.asyncio
@pytest.mark.parametrize("with_payload", [False, True], ids=["incompatible-catch", "matching-catches"])
async def test_signal_starts_only_one_gateway_branch_and_can_replay_after_restart(db, native, with_payload):
    owner, _ = native
    xml = data_xml(signal_gateway(), "boolean", "released").replace(
        '<intermediateCatchEvent id="preferred">', '<intermediateCatchEvent id="preferred">'
        '<dataOutput id="port" itemSubjectRef="local:ReleaseData"/>'
        '<dataOutputAssociation><sourceRef>port</sourceRef><targetRef>payload_property</targetRef></dataOutputAssociation>')
    xml = xml.replace('<endEvent id="preferred_done"/>', '<endEvent id="preferred_done"><extensionElements>'
        '<g:variables>{"outputs":["released"]}</g:variables></extensionElements></endEvent>')
    receiver = await create(actor_agent_id=owner.id, title="Gateway accepting a release", xml=xml)
    owner_id, receiver_code = owner.id, receiver.code
    with pytest.raises(ValueError, match="requires a BPMN Signal"):
        await process_service.start_process(agent_id=owner_id, workflow_id=receiver_code, input_data={})
    sender = await create(actor_agent_id=owner_id, title="Signal emitter",
        xml=sender_xml("boolean", end=True) if with_payload else signal_xml(
            '<startEvent id="send"/><endEvent id="publish"><eventDefinitionRef>local:release_event</eventDefinitionRef></endEvent>'
            '<sequenceFlow id="publish_path" sourceRef="send" targetRef="publish"/>'))
    payload = {"type": "bool", "value": False}
    emitted = await process_service.start_process(agent_id=owner_id, workflow_id=sender.code,
        input_data={"outgoing": payload} if with_payload else {})
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, emitted.run_id)).status == "success"
    expected = "preferred" if with_payload else "alternative"
    queued = (await db.scalars(select(ProcessSignalStartDelivery))).one()
    assert queued.target_node_key == expected
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_signal_starts() == 1
    assert await deliver_process_signal_starts() == 0
    await process_service.process_start_jobs(engine_code="galaris")

    run = await finish_run(db, queued.target_run_id)
    assert run.status == "success", run.error_message
    assert run.output == ({"released": payload} if with_payload else {})
    assert run.launch_snapshot["start_event_id"] == expected
    keys = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run.id)
        .order_by(ProcessNodeRun.admission_order)))
    assert keys == ["entry", expected, expected + "_done"]
    retry = await process_service.launch_retry(run, agent_id=owner_id, workflow_id=receiver_code)
    await process_service.process_start_jobs(engine_code="galaris")
    replay = await finish_run(db, retry.run_id)
    assert replay.status == "success" and replay.output == run.output


@pytest.mark.asyncio
@pytest.mark.parametrize("catches", [False, True], ids=["receive-work_items", "catch-events"])
async def test_message_starts_only_its_branch_after_restart_and_revision_edit(db, native, catches):
    owner, _ = native
    xml = event_gateway_exchange(catches=catches)
    sender = await create(actor_agent_id=owner.id, title="Send dispatch or back order", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Start on first message", xml=xml, process_ref="Receiver")
    graph = compile_bpmn(receiver.bpmn_xml)
    graph.nodes.append(Node(id="archive", kind="subprocess",
        body=Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn", nodes=[], flows=[])))
    graph.outgoing("awaitDispatch")[0].target = "archive"
    graph.flows.append(Flow(id="completeArchive", source="archive", target="endReceive"))
    saved = await update(receiver.code, owner.id, expected_revision=1, graph=graph)
    assert compile_bpmn(saved["xml"]).node("chooseArrival").instantiate
    with pytest.raises(ValueError, match="requires a BPMN Message"):
        await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={})

    data = {"type": "string", "value": "Synthetic delivery 456"}
    dispatch = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, start_event_id="startSend",
        input_data={"outgoing": data})
    back_order = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, start_event_id="startBackOrder", input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    for emission in (dispatch, back_order):
        producer = await finish_run(db, emission.run_id)
        assert producer.status == "success", producer.error_message
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_messages() == 2
    assert await deliver_process_messages() == 0
    await process_service.process_start_jobs(engine_code="galaris")
    deliveries = (await db.scalars(select(ProcessMessageDispatch))).all()
    assert len({delivery.target_run_id for delivery in deliveries}) == 2
    for delivery in deliveries:
        assert delivery.route["instantiates"] and delivery.target_run_id is not None
        result = await finish_run(db, delivery.target_run_id)
        assert result.status == "success", result.error_message
        primary = delivery.route["target_node"] == "awaitDispatch"
        assert result.output == ({"receivedText": data} if primary else {})
        nodes = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == result.id)
            .order_by(ProcessNodeRun.admission_order)))
        assert nodes == (
            ["chooseArrival", "awaitDispatch", "archive", "endReceive"] if primary
            else ["chooseArrival", "awaitBackOrder", "doneBackOrder"])


def keyed_parallel_exchange(*, hold=False, conflicting_keys=False):
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(event_gateway_exchange(parallel=True, hold=hold))
    root.set("xmlns:tns", root.get("targetNamespace"))
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    root.find(f"{ns}message[@id='BackOrder']").set("itemRef", "tns:NoticeText")
    sender = root.find(f"{ns}process[@id='Sender']")
    primary = sender.find(f"{ns}startEvent[@id='startSend']")
    primary.find(f"{ns}extensionElements/{{{GALARIS}}}variables").text = '{"inputs":["outgoing"]}'
    for identity in ("dispatch", "sendBackOrder"):
        work = sender.find(f"{ns}sendTask[@id='{identity}']")
        work.remove(work.find(ns + "extensionElements"))
    back_order = sender.find(f"{ns}sendTask[@id='sendBackOrder']")
    sender.insert(2, ET.Element(ns + "property", {"id": "backOrderNumber", "name": "order", "itemSubjectRef": "tns:NoticeText"}))
    io = ET.SubElement(back_order, ns + "ioSpecification")
    ET.SubElement(io, ns + "dataInput", {"id": "backOrderPayload", "itemSubjectRef": "tns:NoticeText"})
    ET.SubElement(ET.SubElement(io, ns + "inputSet"), ns + "dataInputRefs").text = "backOrderPayload"
    ET.SubElement(io, ns + "outputSet")
    link = ET.SubElement(back_order, ns + "dataInputAssociation")
    ET.SubElement(link, ns + "sourceRef").text = "backOrderNumber"
    ET.SubElement(link, ns + "targetRef").text = "backOrderPayload"
    collaboration = root.find(ns + "collaboration")
    retrievals = {
        "Order": {"Dispatched": "substring-after($payload, 'Shipment ')", "BackOrder": "$payload"},
        "ShipmentText": {"Dispatched": "$payload"},
        "BackOrderText": {"BackOrder": "concat('Back order ', $payload)"},
    }
    if conflicting_keys:
        retrievals["Origin"] = {"Dispatched": "'Warehouse'", "BackOrder": "'Store'"}
    for key_id, rules in retrievals.items():
        prop = ET.Element(ns + "correlationProperty", {"id": f"{key_id}Property", "type": "xsd:string"})
        for message, expression in rules.items():
            rule = ET.SubElement(prop, ns + "correlationPropertyRetrievalExpression", {"messageRef": f"tns:{message}"})
            ET.SubElement(rule, ns + "messagePath").text = expression
        root.insert(0, prop)
        key = ET.SubElement(collaboration, ns + "correlationKey", {"id": f"{key_id}Key"})
        ET.SubElement(key, ns + "correlationPropertyRef").text = f"tns:{key_id}Property"
    return ET.tostring(root, encoding="unicode")


def test_parallel_event_gateway_preserves_its_type_and_requires_instantiation():
    value = event_gateway_exchange(parallel=True)
    graph = compile_bpmn(value, process_ref="Receiver")
    assert graph.node("chooseArrival").parallel_event_gateway
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    with pytest.raises(ValueError, match="must instantiate"):
        compile_bpmn(event_gateway_exchange(parallel=True, instantiate="false"), process_ref="Receiver")


@pytest.mark.asyncio
@pytest.mark.parametrize("standard", [False, True], ids=["configured-correlation", "BPMN-keys"])
async def test_parallel_gateway_correlates_messages_across_workers_and_resume(inference_db, committed_native, standard):
    db = inference_db
    owner, _ = committed_native
    xml = keyed_parallel_exchange() if standard else event_gateway_exchange(parallel=True)
    sender = await create(actor_agent_id=owner.id, title="Send correlated messages", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Start in parallel", xml=xml, process_ref="Receiver")

    async def emit(event, correlation):
        data = {} if standard and event == "startSend" else {"order": {"type": "string", "value": correlation}}
        if event == "startSend":
            data["outgoing"] = {"type": "string", "value": f"Shipment {correlation}"}
        response = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code,
            start_event_id=event, input_data=data)
        await process_service.process_start_jobs(engine_code="galaris")
        run = await finish_run(db, response.run_id)
        assert run.status == "success", run.error_message

    await emit("startSend", "batch-A")
    await emit("startBackOrder", "batch-A")
    await emit("startBackOrder", "batch-B")

    async def worker():
        async with get_db_session():
            return await deliver_process_messages(batch_size=1)

    assert sum(await asyncio.wait_for(asyncio.gather(worker(), worker(), worker()), 10)) == 2
    rows = list(await db.scalars(select(ProcessRun).where(ProcessRun.process_id == receiver.id)))
    assert len(rows) == 2
    targets = {(row.execution_state["bpmn_correlation"]["OrderKey"][0][1] if standard
        else row.launch_snapshot["start_message"]["correlation"]): row.id for row in rows}
    await process_service.process_start_jobs(engine_code="galaris")
    for row in rows:
        unreceived = "awaitDispatch" if row.launch_snapshot["start_event_id"] == "awaitBackOrder" else "awaitBackOrder"
        wait = await armed(db, row.id, unreceived)
        assert wait.context["pending_waits"][0]["correlation"] == row.launch_snapshot["start_message"].get("correlation")
        if standard:
            expected = ProcessSignal.model_validate({"event_id": str(uuid4()),
                "message_ref": wait.context["pending_waits"][0]["message_ref"],
                "payload": {"type": "string", "value": "Unrelated"}})
            with pytest.raises(ValueError, match="one active wait"):
                await signal_run(row.id, owner.id, expected)
    registry.register(native_engine.NativeProcessEngine())
    pending = (await db.scalars(select(ProcessMessageDispatch).where(ProcessMessageDispatch.delivered_at.is_(None)))).one()
    pending.available_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    assert await deliver_process_messages() == 1
    assert (await finish_run(db, targets["batch-A"])).output == {"receivedText": {"type": "string", "value": "Shipment batch-A"}}
    unrelated_wait = await armed(db, targets["batch-B"], "awaitDispatch")
    assert "wake_receipt" not in unrelated_wait.context

    await emit("startSend", "batch-B")
    assert await deliver_process_messages() == 1
    assert (await finish_run(db, targets["batch-B"])).output == {"receivedText": {"type": "string", "value": "Shipment batch-B"}}
    assert await deliver_process_messages() == 0
    receipts = list(await db.scalars(select(ProcessMessageDispatch).execution_options(populate_existing=True)))
    assert len(receipts) == 4
    for receipt in receipts:
        correlation = receipt.payload["value"].removeprefix("Shipment ") if standard else receipt.correlation
        assert receipt.target_run_id == targets[correlation]
    if standard:
        refreshed = list(await db.scalars(select(ProcessRun).where(ProcessRun.process_id == receiver.id)
            .execution_options(populate_existing=True)))
        assert all(set(run.execution_state["bpmn_correlation"]) == {"OrderKey", "BackOrderTextKey", "ShipmentTextKey"}
            for run in refreshed)


@pytest.mark.asyncio
async def test_parallel_gateway_leaves_conflicting_key_pending_without_starting_a_duplicate(db, native):
    owner, _ = native
    xml = keyed_parallel_exchange(conflicting_keys=True)
    sender = await create(actor_agent_id=owner.id, title="Send conflicting keys", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Receive conflicting keys", xml=xml, process_ref="Receiver")
    for entry, field, value in (
        ("startSend", "outgoing", "Shipment batch-conflict"),
        ("startBackOrder", "order", "batch-conflict"),
    ):
        run = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code,
            start_event_id=entry, input_data={field: {"type": "string", "value": value}})
        await process_service.process_start_jobs(engine_code="galaris")
        assert (await finish_run(db, run.run_id)).status == "success"
        assert await deliver_process_messages() == (1 if entry == "startSend" else 0)
    target = (await db.scalars(select(ProcessRun).where(ProcessRun.process_id == receiver.id))).one()
    wait = await armed(db, target.id, "awaitBackOrder")
    assert "wake_receipt" not in wait.context
    delayed = (await db.scalars(select(ProcessMessageDispatch).where(ProcessMessageDispatch.delivered_at.is_(None)))).one()
    assert delayed.flow_key == "BackOrderNotice" and delayed.target_run_id is None
    assert target.execution_state["bpmn_correlation"]["OriginKey"] == [["string", "Warehouse"]]


@pytest.mark.asyncio
@pytest.mark.parametrize("standard", [False, True], ids=["configured-correlation", "BPMN-keys"])
async def test_parallel_retry_reuses_received_messages_and_leaves_original_delivery_intact(db, native, standard):
    owner, outsider = native
    xml = keyed_parallel_exchange(hold=True) if standard else event_gateway_exchange(parallel=True, hold=True)
    sender = await create(actor_agent_id=owner.id, title="Dispatch with review", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Receive with review", xml=xml, process_ref="Receiver")
    order = {"type": "string", "value": "batch-retry"}
    data = {"type": "string", "value": "Shipment batch-retry" if standard else "Synthetic delivery"}

    async def emit(start, inputs):
        data = inputs if standard and start == "startSend" else {"order": order, **inputs}
        result = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, start_event_id=start,
            input_data=data)
        await process_service.process_start_jobs(engine_code="galaris")
        assert (await finish_run(db, result.run_id)).status == "success"
        assert await deliver_process_messages() == 1

    await emit("startSend", {"outgoing": data})
    initial = (await db.scalars(select(ProcessRun).where(ProcessRun.process_id == receiver.id))).one()
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, initial.id, "awaitBackOrder")
    assert (await process_service.cancel_run(initial.id)).status == "cancelled"
    partial = await process_service.retry_run(initial.id)
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, partial.run_id, "awaitBackOrder")
    await emit("startBackOrder", {})
    await armed(db, partial.run_id, "hold")
    assert (await process_service.cancel_run(partial.run_id)).status == "cancelled"
    delivery = (await db.scalars(select(ProcessMessageDispatch).where(ProcessMessageDispatch.target_run_id == partial.run_id))).one()
    original_receipt = (await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == partial.run_id,
        ProcessRunEvent.event_type == "run.signal.received"))).one()
    assert original_receipt.payload["event"]["event_id"] == str(delivery.id)

    from app.process.mcp import process_run_retry
    from app.services import McpToolContext

    graph = compile_bpmn(receiver.bpmn_xml)
    graph.node("chooseArrival").parallel_event_gateway = False
    await update(receiver.code, owner.id, expected_revision=1, graph=graph)
    with pytest.raises(ValueError, match="previous parallel start"):
        await process_service.retry_run(partial.run_id)
    assert len(list(await db.scalars(select(ProcessRun.id).where(ProcessRun.process_id == receiver.id)))) == 2

    graph.node("chooseArrival").parallel_event_gateway = True
    graph.nodes = [node for node in graph.nodes if node.id != "hold"]
    graph.flows = [flow for flow in graph.flows if flow.id != "holdBackOrder"]
    graph.outgoing("hold")[0].source = "awaitBackOrder"
    await update(receiver.code, owner.id, expected_revision=2, graph=graph)
    with pytest.raises(PermissionError):
        await process_run_retry(McpToolContext(agent_id=outsider.id, runtime="internal"), str(partial.run_id), "synthetic-retry")
    retry = await process_run_retry(McpToolContext(agent_id=owner.id, runtime="internal"), str(partial.run_id), "synthetic-retry")
    with pytest.raises(ValueError, match="different run to replay"):
        await process_run_retry(McpToolContext(agent_id=owner.id, runtime="internal"), str(initial.id), "synthetic-retry")
    restored_id = retry["run_id"]
    registry.register(native_engine.NativeProcessEngine())
    await process_service.process_start_jobs(engine_code="galaris")
    restored = await finish_run(db, UUID(str(restored_id)))
    assert restored.status == "success" and restored.output == {"receivedText": data}
    replay = (await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == restored.id,
        ProcessRunEvent.event_type == "run.signal.received"))).one()
    assert replay.event_id == original_receipt.event_id
    assert replay.payload["replayed_from"] == str(partial.run_id)
    if standard:
        assert replay.payload["message_route"] == delivery.route
        assert restored.execution_state["bpmn_correlation"]["BackOrderTextKey"] == [["string", "Back order batch-retry"]]
    assert delivery.target_run_id == partial.run_id and await deliver_process_messages() == 0
