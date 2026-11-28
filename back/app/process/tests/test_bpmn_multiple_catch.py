"""Multiple intermediate catches consume only their own token and receipts."""

from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph, select_document_process
from app.process.bpmn_schema import validate_bpmn_schema
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessNodeRun
from app.process.native_definitions import create
from app.process.signal_dispatch import deliver_process_signals

from .test_bpmn_message_events import multiple_start_document
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed


def multiple_catch_document(*, parallel, gateway, shared=True):
    source = multiple_start_document(shared=shared, parallel=parallel, with_timer=True)
    ns = f"{{{BPMN}}}"
    root = ET.fromstring(source)
    root.set("xmlns:tns", root.attrib["targetNamespace"])
    root.set("xmlns:xsd", "http://www.w3.org/2001/XMLSchema")
    receiver = root.find(f"{ns}process[@id='Receiver']")
    catch = receiver.find(f"{ns}startEvent[@id='awaitDispatch']")
    catch.tag = ns + "intermediateCatchEvent"
    ET.SubElement(receiver, ns + "startEvent", {"id": "open"})
    if gateway:
        ET.SubElement(receiver, ns + "eventBasedGateway", {"id": "choice"})
        fallback = ET.SubElement(receiver, ns + "intermediateCatchEvent", {"id": "fallback"})
        timer = ET.SubElement(fallback, ns + "timerEventDefinition")
        ET.SubElement(timer, ns + "timeDuration").text = "PT15S"
        ET.SubElement(receiver, ns + "endEvent", {"id": "expired"})
    edges = (("open", "choice"), ("choice", "awaitDispatch"), ("choice", "fallback"), ("fallback", "expired")) if gateway else (
        ("open", "awaitDispatch"),)
    for index, (source_id, target_id) in enumerate(edges):
        ET.SubElement(receiver, ns + "sequenceFlow", {"id": f"additional{index}", "sourceRef": source_id, "targetRef": target_id})
    sender = root.find(f"{ns}process[@id='Sender']")
    for node in list(sender):
        if node.get("id") in {"fork", "auditHandler"} or "fork" in {node.get("sourceRef"), node.get("targetRef")}:
            sender.remove(node)
    ET.SubElement(sender, ns + "sequenceFlow", {"id": "sendDirect", "sourceRef": "startSend", "targetRef": "dispatch"})
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize(("parallel", "shared"), [(False, False), (True, True)])
def test_multiple_intermediate_catch_round_trips_inline_and_shared_triggers(parallel, shared):
    source = multiple_catch_document(parallel=parallel, gateway=True, shared=shared)
    validate_bpmn_schema(source, "multiple-catch.bpmn")
    document, graph = select_document_process(source, "Receiver")
    catch = graph.node("awaitDispatch")
    assert catch.parallel_multiple is parallel
    assert len(catch.catch_triggers) == 3 and not catch.start_triggers
    graph.flows[0].id = "edited"
    for xml in (to_bpmn(graph), edit_document_graph(document, graph, "multiple-catch")):
        validate_bpmn_schema(xml, "multiple-catch.bpmn")
        assert compile_bpmn(xml) == graph


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", ["alternative", "parallel", "gateway-parallel", "gateway-timeout"])
async def test_multiple_catch_releases_one_token_only_after_the_required_receipts(db, native, monkeypatch, scenario):
    owner, _ = native
    actor = owner.id
    now = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: now)
    parallel, gateway = scenario != "alternative", scenario.startswith("gateway")
    xml = multiple_catch_document(parallel=parallel, gateway=gateway)
    receiver = await create(actor_agent_id=actor, title="Synthetic Multiple Catch receiver", xml=xml, process_ref="Receiver")
    sender = await create(actor_agent_id=actor, title="Synthetic Multiple Catch sender", xml=xml, process_ref="Sender")
    sender_code = sender.code
    launched = await process_service.start_process(agent_id=actor, workflow_id=receiver.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, launched.run_id, "choice" if gateway else "awaitDispatch")
    if parallel:
        now += timedelta(seconds=6)
        await process_service.refresh_run(launched.run_id)
        await armed(db, launched.run_id, "choice" if gateway else "awaitDispatch")
        registry.register(native_engine.NativeProcessEngine())
        db.expire_all()
    if scenario == "gateway-timeout":
        now += timedelta(seconds=10)
        assert (await finish_run(db, launched.run_id)).status == "success"
        keys = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == launched.run_id)
            .order_by(ProcessNodeRun.admission_order)))
        assert keys == ["open", "choice", "fallback", "expired"]
        return

    values = {"outgoing": {"type": "string", "value": "Shipping label"},
        "audit": {"type": "string", "value": "Audit label"}}
    emission = await process_service.start_process(agent_id=actor, workflow_id=sender_code, input_data=values)
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, emission.run_id)).status == "success"

    assert await deliver_process_signals() == 1
    if parallel:
        await process_service.refresh_run(launched.run_id)
        await armed(db, launched.run_id, "choice" if gateway else "awaitDispatch")
    assert await deliver_process_messages() == int(parallel)
    assert await deliver_process_messages() == await deliver_process_signals() == 0
    run = await finish_run(db, launched.run_id)
    assert run.status == "success", run.error_message
    assert run.data["receivedAudit"] == values["audit"]
    if parallel:
        assert run.data["receivedText"] == values["outgoing"]
    else:
        assert run.data.get("receivedText", {}).get("value") is None
    catch, = await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id, ProcessNodeRun.node_key == "awaitDispatch"))
    events = catch.output["triggers"]
    assert [part["kind"] for part in events] == (["timer", "event", "event"] if parallel else ["event"])
    assert datetime.fromisoformat(catch.output["at"]) == max(datetime.fromisoformat(part["at"]) for part in events)
    messages = {part["event"]["message_ref"]["id"] for part in events if part.get("event", {}).get("message_ref")}
    assert messages == ({"Dispatched"} if parallel else set())
