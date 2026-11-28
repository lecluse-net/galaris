"""A combined boundary belongs to one activity, even with concurrent tokens."""

from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph, select_document_process
from app.process.bpmn_schema import validate_bpmn_schema
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessMessageDispatch, ProcessNodeRun
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.process.signal_dispatch import deliver_process_signals
from app.process.wait_events import ProcessSignal, signal_run

from .test_bpmn_message_boundary import message_boundary_exchange
from .test_bpmn_message_events import multiple_start_document
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed


def multiple_boundary_exchange(*, parallel, interrupting, shared=True):
    ns = f"{{{BPMN}}}"
    source = multiple_start_document(parallel=parallel, shared=shared, with_timer=True)
    root = ET.fromstring(message_boundary_exchange(interrupting=interrupting, source=source))
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    sender = root.find(f"{ns}process[@id='Sender']")
    for node in list(sender):
        if node.get("id") in {"fork", "auditHandler"} or "fork" in {node.get("sourceRef"), node.get("targetRef")}:
            sender.remove(node)
    ET.SubElement(sender, ns + "sequenceFlow", {"id": "sendDirect", "sourceRef": "startSend", "targetRef": "dispatch"})
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize(("parallel", "interrupting", "shared"), [(True, True, True), (True, False, False), (False, False, True)])
def test_multiple_boundary_keeps_attachment_mode_and_payload_bindings_on_xml_edit(parallel, interrupting, shared):
    source = multiple_boundary_exchange(parallel=parallel, interrupting=interrupting, shared=shared)
    validate_bpmn_schema(source, "multiple-boundary.bpmn")
    document, graph = select_document_process(source, "Receiver")
    boundary = graph.node("awaitDispatch")
    assert boundary.kind == "multiple_boundary" and boundary.cancel_activity is interrupting
    assert boundary.parallel_multiple is parallel and len(boundary.catch_triggers) == 3
    assert graph.incoming(boundary.id)[0].source == "work"
    graph.outgoing(boundary.id)[0].id = "editedHandling"
    for xml in (to_bpmn(graph), edit_document_graph(document, graph, "multiple-boundary")):
        validate_bpmn_schema(xml, "multiple-boundary.bpmn")
        restored = compile_bpmn(xml)
        # An exported diagram positions newly imported boundary markers at their host.
        restored.node(boundary.id).x, restored.node(boundary.id).y = boundary.x, boundary.y
        assert restored == graph


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", ["multiple", "interrupting", "non-interrupting", "expires-with-activity"])
async def test_multiple_boundary_preserves_partial_receipts_and_the_activity_scope(db, native, monkeypatch, scenario):
    owner, _ = native
    actor = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    parallel, interrupting = scenario != "multiple", scenario != "non-interrupting"
    source = multiple_boundary_exchange(parallel=parallel, interrupting=interrupting)
    sender = await create(actor_agent_id=actor, title="Synthetic combined boundary sender", xml=source, process_ref="Sender")
    receiver = await create(actor_agent_id=actor, title="Synthetic combined boundary receiver", xml=source, process_ref="Receiver")
    sender_code = sender.code
    start = await process_service.start_process(agent_id=actor, workflow_id=receiver.code, input_data={})
    run_id = start.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, run_id, "workWait")
    await armed(db, run_id, "otherWait")
    if parallel:
        clock += timedelta(seconds=6)
        await process_service.refresh_run(run_id)
        await armed(db, run_id, "workWait")
        registry.register(native_engine.NativeProcessEngine())
        db.expire_all()

    payloads = {"outgoing": {"type": "string", "value": "Synthetic review notice"},
        "audit": {"type": "string", "value": "Synthetic audit notice"}}
    if scenario != "expires-with-activity":
        sent = await process_service.start_process(agent_id=actor, workflow_id=sender_code, input_data=payloads)
        await process_service.process_start_jobs(engine_code="galaris")
        assert (await finish_run(db, sent.run_id)).status == "success"
        assert await deliver_process_messages() == 1
        dispatch, = await db.scalars(select(ProcessMessageDispatch))
        assert dispatch.route["scope_message"]
        ack = await signal_run(run_id, actor, ProcessSignal(event_id=dispatch.id,
            message_ref=dispatch.route["message_ref"], payload=payloads["outgoing"]))
        assert ack["occurrence_id"] == str(dispatch.target_occurrence_id)
        assert ack.get("pending_scope_start", False) is parallel
        if parallel:
            waiting = await inspect_run(run_id, actor)
            assert waiting["node_statuses"]["workWait"] == "waiting"
            assert "awaitDispatch" not in waiting["node_statuses"]
        assert await deliver_process_signals() == int(parallel)
        for _ in range(12):
            await process_service.refresh_run(run_id)
        active = await inspect_run(run_id, actor)
        assert active["node_statuses"]["workWait"] == ("cancelled" if interrupting else "waiting")
        assert active["node_statuses"]["otherWait"] == "waiting"
        boundary, = [node for node in active["nodes"] if node["node_key"] == "awaitDispatch"]
        assert {trigger["kind"] for trigger in boundary["output"]["triggers"]} == (
            {"message", "signal", "timer"} if parallel else {"message"})
        run = await process_service.get_run(run_id)
        assert run.data["receivedText"] == payloads["outgoing"]
        if parallel:
            assert run.data["receivedAudit"] == payloads["audit"]
        else:
            assert run.data.get("receivedAudit", {}).get("value") is None

    clock += timedelta(hours=1, seconds=1)
    for _ in range(12):
        await process_service.refresh_run(run_id)
    progressed = await inspect_run(run_id, actor)
    assert progressed["node_statuses"]["otherWait"] == "waiting"
    if scenario == "expires-with-activity":
        assert progressed["node_statuses"]["normalEnd"] == "success"
        assert "awaitDispatch" not in progressed["node_statuses"]
        assert "scope_parallel_starts" not in (await process_service.get_run(run_id)).engine_metadata["native"]
    elif interrupting:
        assert "normalEnd" not in progressed["node_statuses"]
    else:
        assert progressed["node_statuses"]["normalEnd"] == "success"
        assert progressed["node_statuses"]["handlerWait"] == "waiting"
    clock += timedelta(hours=4)
    assert (await finish_run(db, run_id)).status == "success"


@pytest.mark.asyncio
async def test_parallel_boundaries_do_not_mix_receipts_between_two_occurrences(db, native, monkeypatch):
    owner, _ = native
    actor = owner.id
    at = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: at)
    xml = f'''<definitions xmlns="{BPMN}" xmlns:t="urn:synthetic:parallel-boundaries" targetNamespace="urn:synthetic:parallel-boundaries">
      <signal id="Release"/>
      <process id="Emitter" isExecutable="true">
        <startEvent id="prepare"/><endEvent id="broadcast"><signalEventDefinition signalRef="t:Release"/></endEvent>
        <sequenceFlow id="fire" sourceRef="prepare" targetRef="broadcast"/>
      </process>
      <process id="Receiver" isExecutable="true">
        <startEvent id="open"/>
        <intermediateCatchEvent id="delay"><timerEventDefinition><timeDuration>PT10S</timeDuration></timerEventDefinition></intermediateCatchEvent>
        <subProcess id="work">
          <startEvent id="begin"/>
          <intermediateCatchEvent id="working"><timerEventDefinition><timeDuration>PT2H</timeDuration></timerEventDefinition></intermediateCatchEvent>
          <endEvent id="completed"/>
          <sequenceFlow id="workIn" sourceRef="begin" targetRef="working"/>
          <sequenceFlow id="workOut" sourceRef="working" targetRef="completed"/>
        </subProcess>
        <boundaryEvent id="boundary" attachedToRef="work" parallelMultiple="true">
          <timerEventDefinition><timeDuration>PT15S</timeDuration></timerEventDefinition>
          <signalEventDefinition signalRef="t:Release"/>
        </boundaryEvent>
        <endEvent id="normal"/><endEvent id="caught"/>
        <sequenceFlow id="first" sourceRef="open" targetRef="work"/>
        <sequenceFlow id="defer" sourceRef="open" targetRef="delay"/>
        <sequenceFlow id="second" sourceRef="delay" targetRef="work"/>
        <sequenceFlow id="complete" sourceRef="work" targetRef="normal"/>
        <sequenceFlow id="stop" sourceRef="boundary" targetRef="caught"/>
      </process>
    </definitions>'''
    emitter = await create(actor_agent_id=actor, title="Synthetic Signal emitter", xml=xml, process_ref="Emitter")
    receiver = await create(actor_agent_id=actor, title="Synthetic simultaneous activities", xml=xml, process_ref="Receiver")
    start = await process_service.start_process(agent_id=actor, workflow_id=receiver.code, input_data={})
    run_id = start.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, run_id, "working")
    at += timedelta(seconds=10)
    for _ in range(10):
        await process_service.refresh_run(run_id)
    query = select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "work").order_by(ProcessNodeRun.admission_order)
    assert [item.status for item in await db.scalars(query.execution_options(populate_existing=True))] == ["waiting", "waiting"]
    at += timedelta(seconds=6)
    await process_service.refresh_run(run_id)
    signal = await process_service.start_process(agent_id=actor, workflow_id=emitter.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, signal.run_id)).status == "success"
    assert await deliver_process_signals() == 2
    for _ in range(12):
        await process_service.refresh_run(run_id)
    assert [item.status for item in await db.scalars(query.execution_options(populate_existing=True))] == ["cancelled", "waiting"]
    at += timedelta(seconds=10)
    assert (await finish_run(db, run_id)).status == "success"
    assert [item.status for item in await db.scalars(query.execution_options(populate_existing=True))] == ["cancelled", "cancelled"]
    completed = await inspect_run(run_id, actor)
    assert sum(item["node_key"] == "caught" and item["status"] == "success" for item in completed["nodes"]) == 2
