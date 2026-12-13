"""Message starts run inside their active scope with durable correlation and interruptions."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, compile_bpmn, to_bpmn
from app.process.bpmn_schema import validate_bpmn_schema
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessMessageDispatch, ProcessNodeRun, ProcessSignalDelivery
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.process.signal_dispatch import deliver_process_signals
from app.process.wait_events import ProcessSignal, signal_run

from .test_bpmn_message_events import message_event_document, multiple_start_document
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed


def message_subprocess_exchange(*, interrupting=True, nested=False, prolonged_handler=False, source=None):
    root = ET.fromstring(source if source is not None else message_event_document())
    root.set("xmlns:tns", root.get("targetNamespace"))
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    ns = f"{{{BPMN}}}"
    receiver = root.find(f"{ns}process[@id='Receiver']")
    assert receiver is not None
    original = list(receiver)
    containing = ET.SubElement(receiver, ns + "subProcess", {"id": "main"}) if nested else receiver
    handler = ET.SubElement(containing, ns + "subProcess", {"id": "handler", "triggeredByEvent": "true"})
    for element in original:
        if element.tag != ns + "property":
            receiver.remove(element)
            handler.append(element)
    handler.find(ns + "startEvent").set("isInterrupting", "true" if interrupting else "false")
    if prolonged_handler:
        wait = ET.SubElement(handler, ns + "intermediateCatchEvent", {"id": "handlerWait"})
        definition = ET.SubElement(wait, ns + "timerEventDefinition")
        ET.SubElement(definition, ns + "timeDuration").text = "PT2H"
        handler.find(ns + "sequenceFlow").set("targetRef", "handlerWait")
        ET.SubElement(handler, ns + "sequenceFlow", {"id": "finishHandler", "sourceRef": "handlerWait", "targetRef": "endReceive"})

    def add_main_flow(parent, prefix, delay):
        ET.SubElement(parent, ns + "startEvent", {"id": prefix + "Start"})
        wait = ET.SubElement(parent, ns + "intermediateCatchEvent", {"id": prefix + "Wait"})
        definition = ET.SubElement(wait, ns + "timerEventDefinition")
        ET.SubElement(definition, ns + "timeDuration").text = delay
        ET.SubElement(parent, ns + "endEvent", {"id": prefix + "End"})
        ET.SubElement(parent, ns + "sequenceFlow",
            {"id": prefix + "Enter", "sourceRef": prefix + "Start", "targetRef": prefix + "Wait"})
        ET.SubElement(parent, ns + "sequenceFlow",
            {"id": prefix + "Finish", "sourceRef": prefix + "Wait", "targetRef": prefix + "End"})

    add_main_flow(containing, "main", "PT1H")
    if nested:
        add_main_flow(receiver, "outer", "PT2H")
        ET.SubElement(receiver, ns + "sequenceFlow", {"id": "enterMain", "sourceRef": "outerStart", "targetRef": "main"})
        ET.SubElement(receiver, ns + "sequenceFlow", {"id": "exitMain", "sourceRef": "main", "targetRef": "outerEnd"})
    return ET.tostring(root, encoding="unicode")


def multiple_subprocess_exchange(*, parallel, interrupting):
    source = multiple_start_document(parallel=parallel, shared=True, with_timer=True)
    ns = f"{{{BPMN}}}"
    xml = message_subprocess_exchange(interrupting=interrupting, nested=True, source=source)
    root = ET.fromstring(xml)
    root.set("xmlns:tns", root.get("targetNamespace"))
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    receiver = root.find(f"{ns}process[@id='Receiver']")
    start = receiver.find(f".//{ns}startEvent[@id='awaitDispatch']")
    timer = start.find(f"{ns}timerEventDefinition/{ns}timeDuration")
    timer.tag = ns + "timeCycle"
    timer.text = "R2/PT5S"
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize(("parallel", "interrupting"), [(True, True), (True, False), (False, False)])
def test_multiple_event_subprocess_round_trip(parallel, interrupting):
    xml = multiple_subprocess_exchange(parallel=parallel, interrupting=interrupting)
    validate_bpmn_schema(xml, "multiple-event-subprocess.bpmn")
    graph = compile_bpmn(xml, process_ref="Receiver")
    start = graph.node("main").body.node("handler").body.node("awaitDispatch")
    assert start.start_interrupting is interrupting and start.parallel_multiple is parallel
    assert len(start.start_triggers) == 3
    exported = to_bpmn(graph)
    validate_bpmn_schema(exported, "multiple-event-subprocess.bpmn")
    assert compile_bpmn(exported) == graph


@pytest.mark.asyncio
@pytest.mark.parametrize(("parallel", "interrupting"), [(True, True), (True, False), (False, False)])
async def test_multiple_event_subprocess_uses_only_its_active_scope(db, native, monkeypatch, parallel, interrupting):
    owner, _ = native
    actor = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    xml = multiple_subprocess_exchange(parallel=parallel, interrupting=interrupting)
    sender = await create(actor_agent_id=actor, title="Synthetic scope trigger sender", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=actor, title="Synthetic scope trigger receiver", xml=xml, process_ref="Receiver")
    launch = await process_service.start_process(agent_id=actor, workflow_id=receiver.code, input_data={})
    run_id = launch.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, run_id, "mainWait")

    values = {"outgoing": {"type": "string", "value": "Shipping label"},
        "audit": {"type": "string", "value": "Audit label"}}
    emitter = await process_service.start_process(agent_id=actor, workflow_id=sender.code, input_data=values)
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(18):
        await process_service.refresh_run(emitter.run_id)
        deliveries = list(await db.scalars(select(ProcessSignalDelivery.id)))
        if len(deliveries) == 4:
            break
    else:
        pytest.fail("Signal broadcast must reach the sender and receiver twice")
    assert await deliver_process_messages() == 2
    assert await deliver_process_signals() == 4
    assert await deliver_process_messages() == await deliver_process_signals() == 0
    assert (await finish_run(db, emitter.run_id)).status == "success"
    before = await inspect_run(run_id, actor)
    assert before["node_statuses"]["mainWait"] == "waiting"
    assert sum(node["node_key"] == "handler" for node in before["nodes"]) == (0 if parallel else 4)
    if parallel:
        dispatch = await db.scalar(select(ProcessMessageDispatch).where(ProcessMessageDispatch.delivered_at.is_not(None)).limit(1))
        repeat = await signal_run(run_id, actor, ProcessSignal(event_id=dispatch.id,
            message_ref=dispatch.route["message_ref"], payload=values["outgoing"]))
        assert repeat["pending_scope_start"] and repeat["occurrence_id"] == str(dispatch.target_occurrence_id)

    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    await process_service.refresh_run(run_id)
    if not interrupting:
        clock += timedelta(seconds=5)
        await process_service.refresh_run(run_id)
    for _ in range(25):
        await process_service.refresh_run(run_id)
    observed = await inspect_run(run_id, actor)
    starts = [node["output"]["triggers"] for node in observed["nodes"]
        if node["node_key"] == "awaitDispatch" and node["status"] == "success"]
    kinds = {"message", "signal", "timer"}
    if parallel:
        assert [{event["kind"] for event in batch} for batch in starts] == [kinds] * (1 if interrupting else 2)
    else:
        assert {kind: sum(batch[0]["kind"] == kind for batch in starts) for kind in kinds} == dict.fromkeys(kinds, 2)
        assert all(len(batch) == 1 for batch in starts)
    assert observed["node_statuses"]["mainWait"] == ("cancelled" if interrupting else "waiting")
    run = await process_service.get_run(run_id)
    assert run.data["receivedText"] == values["outgoing"] and run.data["receivedAudit"] == values["audit"]

    clock += timedelta(hours=3)
    run = await finish_run(db, run_id)
    assert run.status == "success" and "scope_parallel_starts" not in run.engine_metadata["native"]
    assert (await inspect_run(run_id, actor))["node_statuses"]["outerEnd"] == "success"


@pytest.mark.parametrize("interrupting", [False, True], ids=["parallel", "interrupting"])
def test_message_subprocess_event_definition_and_mode_round_trip(interrupting):
    graph = compile_bpmn(message_subprocess_exchange(interrupting=interrupting, nested=True), process_ref="Receiver")
    start = graph.node("main").body.node("handler").body.node("awaitDispatch")
    assert start.message.reference.id == "Dispatched"
    assert start.start_interrupting is interrupting
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("interrupting", "nested"), [(False, False), (True, False), (True, True)])
@pytest.mark.asyncio
async def test_delivery_opens_only_the_active_scope_and_preserves_message_receipts(db, native, monkeypatch, interrupting, nested):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    xml = message_subprocess_exchange(interrupting=interrupting, nested=nested, prolonged_handler=not interrupting)
    sender = await create(actor_agent_id=owner.id, title="Send business notice", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Handle notice in scope", xml=xml, process_ref="Receiver")
    recipient = await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, recipient.run_id, "mainWait")
    registry.register(native_engine.NativeProcessEngine())
    count = 1 if interrupting else 2
    for index in range(count):
        value = {"type": "string", "value": f"Synthetic notice {index}"}
        emitter = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": value})
        await process_service.process_start_jobs(engine_code="galaris")
        assert (await finish_run(db, emitter.run_id)).status == "success"
        assert await deliver_process_messages() == 1
        assert await deliver_process_messages() == 0
        dispatch = (await db.scalars(select(ProcessMessageDispatch).order_by(ProcessMessageDispatch.delivered_at.desc()).limit(1))).one()
        assert dispatch.route["scope_message"] and not dispatch.route.get("instantiates")
        receipt = await signal_run(recipient.run_id, owner.id, ProcessSignal(event_id=dispatch.id,
            message_ref=dispatch.route["message_ref"], payload=value))
        assert receipt["occurrence_id"] == str(dispatch.target_occurrence_id)
        for _ in range(10):
            result = await process_service.refresh_run(recipient.run_id)
            if result.data.get("receivedText") == value:
                break
        assert result.data["receivedText"] == value
        if not interrupting:
            for _ in range(10):
                await process_service.refresh_run(recipient.run_id)
                waits = list(await db.scalars(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == recipient.run_id,
                    ProcessNodeRun.node_key == "handlerWait", ProcessNodeRun.status == "waiting")))
                if len(waits) == index + 1:
                    break
            else:
                pytest.fail("The event subprocess timer did not start")
        if not interrupting and index == 0:
            await armed(db, recipient.run_id, "mainWait")
            clock += timedelta(hours=1, seconds=1)
            for _ in range(10):
                await process_service.refresh_run(recipient.run_id)
                if await db.scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == recipient.run_id,
                        ProcessNodeRun.node_key == "mainEnd", ProcessNodeRun.status == "success")) is not None:
                    break
            else:
                pytest.fail("The main flow did not finish while its non-interrupting handler was active")
    if nested:
        await armed(db, recipient.run_id, "outerWait")
    clock += timedelta(hours=3)
    assert (await finish_run(db, recipient.run_id)).status == "success"
    nodes = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == recipient.run_id)
        .execution_options(populate_existing=True)))
    assert sum(node.node_key == "awaitDispatch" and node.status == "success" for node in nodes) == count
    assert next(node.status for node in nodes if node.node_key == "mainWait") == ("cancelled" if interrupting else "success")
    if nested:
        assert next(node.status for node in nodes if node.node_key == "outerWait") == "success"
