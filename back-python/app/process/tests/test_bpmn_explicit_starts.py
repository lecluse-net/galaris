from xml.etree import ElementTree as ET

import pytest

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, compile_bpmn, to_bpmn
from app.process.models import ProcessRun
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.process.values import Variable

from .test_bpmn_implicit_events import process_xml
from .test_native_bpmn import finish_run, native as native


MULTIPLE_STARTS = """
    <startEvent id="new_request" name="New request"/>
    <startEvent id="reopened_request" name="Reopened request"/>
    <endEvent id="recorded"/><endEvent id="notified"/><endEvent id="reassigned"/>
    <sequenceFlow id="record" sourceRef="new_request" targetRef="recorded"/>
    <sequenceFlow id="notify" sourceRef="new_request" targetRef="notified"/>
    <sequenceFlow id="reassign" sourceRef="reopened_request" targetRef="reassigned"/>
"""


def test_multiple_start_events_round_trip_with_each_outgoing_sequence():
    graph = compile_bpmn(process_xml(MULTIPLE_STARTS))
    exported = to_bpmn(graph)
    process = ET.fromstring(exported).find(f"{{{BPMN}}}process")
    assert process is not None
    assert {node.get("id") for node in process.findall(f"{{{BPMN}}}startEvent")} == {"new_request", "reopened_request"}
    assert compile_bpmn(exported).model_dump() == graph.model_dump()


@pytest.mark.asyncio
async def test_each_start_admits_only_its_own_tokens_and_is_frozen_before_worker_restart(db, native):
    owner, _ = native
    owner_id = owner.id
    graph = compile_bpmn(process_xml(MULTIPLE_STARTS))
    definition = await create(actor_agent_id=owner_id, title="Synthetic distinct starts", graph=graph)

    async def launch(identity=None, **kwargs):
        return await process_service.start_process(agent_id=owner_id, workflow_id=definition.code,
            input_data={}, start_event_id=identity, **kwargs)

    with pytest.raises(ValueError, match="Select a Start Event"):
        await launch()
    with pytest.raises(ValueError, match="Unknown manual Start Event"):
        await launch("recorded")
    created = await launch("new_request", idempotency_key="synthetic-delivery")
    replay = await launch("new_request", idempotency_key="synthetic-delivery")
    assert replay.deduplicated and replay.run_id == created.run_id
    with pytest.raises(ValueError, match="different Start Event"):
        await launch("reopened_request", idempotency_key="synthetic-delivery")
    reopened = await launch("reopened_request")
    assert reopened.run_id != created.run_id

    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    await process_service.process_start_jobs(engine_code="galaris")
    for receipt, entry, expected in (
        (created, "new_request", {"new_request", "recorded", "notified"}),
        (reopened, "reopened_request", {"reopened_request", "reassigned"}),
    ):
        result = await finish_run(db, receipt.run_id)
        assert result.status == "success", result.error_message
        trace = await inspect_run(receipt.run_id, owner_id)
        assert trace["start_event_id"] == entry
        assert {node["node_key"] for node in trace["nodes"]} == expected
        assert len(trace["nodes"]) == len(expected)


@pytest.mark.asyncio
async def test_entry_inputs_and_retry_follow_the_selected_start(db, native):
    owner, _ = native
    owner_id = owner.id
    graph = compile_bpmn(process_xml(MULTIPLE_STARTS))
    graph.schema_version = "galaris.bpmn/v2"
    graph.variables = [Variable(name=name, type="string", nullable=False) for name in ("customer", "record")]
    graph.node("new_request").inputs = ["customer"]
    graph.node("reopened_request").inputs = ["record"]
    graph.node("reassigned").outputs = ["record"]
    definition = await create(actor_agent_id=owner_id, title="Synthetic entry input contract", graph=graph)

    async def launch(values):
        return await process_service.start_process(agent_id=owner_id, workflow_id=definition.code,
            input_data=values, external_input=True, start_event_id="reopened_request")

    with pytest.raises(ValueError, match="undeclared variable"):
        await launch({"customer": "Synthetic customer"})
    with pytest.raises(ValueError, match="missing selected process inputs: record"):
        await launch({})
    receipt = await launch({"record": "Synthetic case"})
    await process_service.process_start_jobs(engine_code="galaris")
    finished = await finish_run(db, receipt.run_id)
    assert finished.output == {"record": {"type": "string", "value": "Synthetic case"}}
    stored = await db.get(ProcessRun, receipt.run_id)
    assert process_service.retry_input(stored) == finished.output
