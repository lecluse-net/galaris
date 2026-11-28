"""A Message boundary subscribes for the lifetime of its attached activity."""

from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, compile_bpmn, to_bpmn
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessMessageDispatch, ProcessNodeRun
from app.process.native_definitions import create
from app.process.wait_events import ProcessSignal, signal_run

from .test_bpmn_message_events import message_event_document
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed


def message_boundary_exchange(*, interrupting=True, source=None):
    root = ET.fromstring(source if source is not None else message_event_document())
    root.set("xmlns:tns", root.get("targetNamespace"))
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    ns = f"{{{BPMN}}}"
    receiver = root.find(f"{ns}process[@id='Receiver']")
    assert receiver is not None
    event = receiver.find(ns + "startEvent")
    assert event is not None
    event.tag = ns + "boundaryEvent"
    event.set("attachedToRef", "work")
    event.set("cancelActivity", "true" if interrupting else "false")

    def add_flow(parent, key, source, target):
        return ET.SubElement(parent, ns + "sequenceFlow", {"id": key, "sourceRef": source, "targetRef": target})

    def add_timer(parent, key, duration):
        waiting = ET.SubElement(parent, ns + "intermediateCatchEvent", {"id": key})
        timer = ET.SubElement(waiting, ns + "timerEventDefinition")
        ET.SubElement(timer, ns + "timeDuration").text = duration

    ET.SubElement(receiver, ns + "startEvent", {"id": "start"})
    work = ET.SubElement(receiver, ns + "subProcess", {"id": "work"})
    ET.SubElement(work, ns + "startEvent", {"id": "workStart"})
    add_timer(work, "workWait", "PT1H")
    ET.SubElement(work, ns + "endEvent", {"id": "workEnd"})
    add_flow(work, "beginWork", "workStart", "workWait")
    add_flow(work, "endWork", "workWait", "workEnd")
    ET.SubElement(receiver, ns + "endEvent", {"id": "normalEnd"})
    add_flow(receiver, "workPath", "start", "work")
    add_flow(receiver, "normalPath", "work", "normalEnd")
    add_timer(receiver, "otherWait", "PT3H")
    ET.SubElement(receiver, ns + "endEvent", {"id": "otherEnd"})
    add_flow(receiver, "otherPath", "start", "otherWait")
    add_flow(receiver, "finishOther", "otherWait", "otherEnd")
    if not interrupting:
        continuation = receiver.find(f"{ns}sequenceFlow[@id='received']")
        assert continuation is not None
        continuation.set("targetRef", "handlerWait")
        add_timer(receiver, "handlerWait", "PT2H")
        add_flow(receiver, "finishMessageHandler", "handlerWait", "endReceive")
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize("interrupting", [True, False])
def test_message_boundary_exports_the_attachment_and_interrupting_mode(interrupting):
    graph = compile_bpmn(message_boundary_exchange(interrupting=interrupting), process_ref="Receiver")
    event = graph.node("awaitDispatch")
    assert event.kind == "message_boundary" and event.cancel_activity is interrupting
    assert graph.incoming(event.id)[0].source == "work"
    rendered = to_bpmn(graph)
    boundary = ET.fromstring(rendered).find(f".//{{{BPMN}}}boundaryEvent")
    assert boundary is not None and boundary.get("attachedToRef") == "work"
    assert boundary.get("cancelActivity") == ("true" if interrupting else "false")
    restored = compile_bpmn(rendered)
    attached = restored.node(event.id)
    owner = restored.node("work")
    assert attached.x > owner.x and attached.y > owner.y
    # The import has no diagram. Export supplies the boundary's position on the activity.
    attached.x, attached.y = event.x, event.y
    assert restored.model_dump() == graph.model_dump()


@pytest.mark.asyncio
@pytest.mark.parametrize("interrupting", [True, False])
async def test_message_boundary_routes_during_work_and_disarms_at_completion(db, native, monkeypatch, interrupting):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    xml = message_boundary_exchange(interrupting=interrupting)
    sender = await create(actor_agent_id=owner.id, title="Send notice during work", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Handle notice on the boundary", xml=xml, process_ref="Receiver")
    response = await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, response.run_id, "workWait")
    await armed(db, response.run_id, "otherWait")

    async def emit(text):
        value = {"type": "string", "value": text}
        outgoing = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": value})
        await process_service.process_start_jobs(engine_code="galaris")
        assert (await finish_run(db, outgoing.run_id)).status == "success"
        return value

    value = await emit("Synthetic boundary payload")
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    dispatch = (await db.scalars(select(ProcessMessageDispatch))).one()
    assert dispatch.route["scope_message"] and not dispatch.route.get("instantiates")
    receipt = await signal_run(response.run_id, owner.id, ProcessSignal(event_id=dispatch.id, message_ref=dispatch.route["message_ref"], payload=value))
    assert receipt["occurrence_id"] == str(dispatch.target_occurrence_id)
    if not interrupting:
        await armed(db, response.run_id, "handlerWait")
        clock += timedelta(hours=1, seconds=1)
    for _ in range(10):
        await process_service.refresh_run(response.run_id)
    occurrences = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == response.run_id)
        .execution_options(populate_existing=True)))
    assert next(node.status for node in occurrences if node.node_key == "workWait") == ("cancelled" if interrupting else "success")
    assert next(node.status for node in occurrences if node.node_key == "otherWait") == "waiting"
    if not interrupting:
        assert next(node.status for node in occurrences if node.node_key == "handlerWait") == "waiting"
        assert next(node.status for node in occurrences if node.node_key == "normalEnd") == "success"
    await emit("Late synthetic boundary payload")
    assert await deliver_process_messages() == 0
    clock += timedelta(hours=4)
    result = await finish_run(db, response.run_id)
    assert result.status == "success" and result.output == {"receivedText": value}
