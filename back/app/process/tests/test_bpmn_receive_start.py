"""An instantiating Receive Task admits a process on its first Message."""

from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessMessageDispatch, ProcessNodeRun, ProcessRun
from app.process.native_definitions import create, update

from .test_bpmn_message_data import message_document
from .test_native_bpmn import finish_run, native as native


def receive_start_exchange(*, flag="true", incoming=False, alternative=False):
    xml = message_document().replace('id="awaitDispatch" messageRef=', f'id="awaitDispatch" instantiate="{flag}" messageRef=')
    if not incoming:
        xml = (xml.replace('<bpmn:startEvent id="startReceive"/>', '')
            .replace('<bpmn:sequenceFlow id="toWait" sourceRef="startReceive" targetRef="awaitDispatch"/>', ''))
    if alternative:
        xml = xml.replace('<bpmn:endEvent id="endReceive">', '''
          <bpmn:startEvent id="manual"/>
          <bpmn:endEvent id="manualEnd"/>
          <bpmn:sequenceFlow id="manualPath" sourceRef="manual" targetRef="manualEnd"/>
          <bpmn:endEvent id="endReceive">''')
    return xml


def test_instantiating_receive_round_trip_and_separate_manual_entry():
    graph = compile_bpmn(receive_start_exchange(flag="1", alternative=True), process_ref="Receiver")
    receive = graph.node("awaitDispatch")
    assert receive.instantiate and receive.kind == "receive_task" and graph.select_start_event().id == "manual"
    assert graph.message_start(receive.id, receive.message.reference) == receive
    with pytest.raises(ValueError, match="Unknown manual Start Event"):
        graph.select_start_event(receive.id)
    rendered = to_bpmn(graph)
    task = ET.fromstring(rendered).find(f".//{{{BPMN}}}receiveTask")
    assert task is not None and task.get("instantiate") == "true"
    assert compile_bpmn(rendered).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("options", "error"), [
    ({"incoming": True}, "cannot have incoming sequence flows"),
    ({"flag": "sometimes"}, "invalid Receive Task instantiate attribute"),
], ids=["incoming-flow", "invalid-boolean"])
def test_instantiating_receive_validates_xml(options, error):
    with pytest.raises(ValueError, match=error):
        compile_bpmn(receive_start_exchange(**options), process_ref="Receiver")


@pytest.mark.asyncio
async def test_receive_task_starts_once_with_data_after_definition_edit_and_worker_restart(db, native):
    owner, _ = native
    xml = receive_start_exchange()
    sender = await create(actor_agent_id=owner.id, title="Dispatch order", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Receive and initialize", xml=xml, process_ref="Receiver")
    graph = compile_bpmn(receiver.bpmn_xml)
    graph.nodes.extend([Node(id="archive", kind="subprocess",
        body=Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn", nodes=[], flows=[])),
        Node(id="alternate", kind="receive_task", instantiate=True, message=graph.node("awaitDispatch").message)])
    graph.outgoing("awaitDispatch")[0].target = "archive"
    graph.flows.extend([Flow(id="completeArchive", source="archive", target="endReceive"),
        Flow(id="alternatePath", source="alternate", target="endReceive")])
    saved = await update(receiver.code, owner.id, expected_revision=1, graph=graph)
    assert compile_bpmn(saved["xml"]).model_dump() == graph.model_dump()
    with pytest.raises(ValueError, match="requires a BPMN Message"):
        await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={})

    data = {"type": "string", "value": "Synthetic delivery 456"}
    emitted = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": data})
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, emitted.run_id)).status == "success"
    delivery = (await db.scalars(select(ProcessMessageDispatch))).one()
    assert delivery.route["instantiates"] and delivery.target_run_id is None
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    assert delivery.target_run_id is not None
    assert list(await db.scalars(select(ProcessRun.id).where(ProcessRun.process_id == receiver.id))) == [delivery.target_run_id]
    receiver_id = delivery.target_run_id
    await process_service.process_start_jobs(engine_code="galaris")
    recipient = await finish_run(db, receiver_id)
    assert recipient.status == "success", recipient.error_message
    assert recipient.output == {"receivedText": data}
    nodes = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == receiver_id)
        .order_by(ProcessNodeRun.admission_order)))
    assert [node.node_key for node in nodes] == ["awaitDispatch", "archive", "endReceive"]
    assert nodes[0].started_at is not None
    assert nodes[0].output["event"]["event_id"] == str(delivery.id)
