from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, Flow, compile_bpmn, signal_catalogue, to_bpmn
from app.process.bpmn_document import edit_document_graph
from app.process.models import ProcessRun, ProcessRunEvent, ProcessSignalDelivery, ProcessSignalStartDelivery
from app.process.native_definitions import create
from app.process.signal_dispatch import deliver_process_signals, deliver_process_signal_starts

from .test_bpmn_signal_events import EMITTERS, RECEIVER, root_signal_start, signal_scope_graph, signal_xml
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed, launch


def data_xml(xml: str, structure: str, variable: str) -> str:
    return (xml.replace('targetNamespace=', f'xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:g="{GALARIS}" targetNamespace=', 1)
        .replace('<signal id="Released" name="Release recorded"/>',
            f'<itemDefinition id="ReleaseData" structureRef="xsd:{structure}"/>'
            '<signal id="Released" name="Release recorded" structureRef="local:ReleaseData"/>')
        .replace('isExecutable="true">', 'isExecutable="true">'
            f'<property id="payload_property" name="{variable}" itemSubjectRef="local:ReleaseData"/>', 1))


def sender_xml(structure: str, *, end: bool) -> str:
    kind = "end" if end else "intermediate"
    tag = "endEvent" if end else "intermediateThrowEvent"
    return (data_xml(signal_xml(EMITTERS[kind]), structure, "outgoing")
        .replace('<startEvent id="begin"/>', '<startEvent id="begin"><extensionElements>'
            '<g:variables>{"inputs":["outgoing"]}</g:variables></extensionElements></startEvent>')
        .replace(f'<{tag} id="publish">', f'<{tag} id="publish">'
            '<dataInput id="port" itemSubjectRef="local:ReleaseData"/>'
            '<dataInputAssociation><sourceRef>payload_property</sourceRef><targetRef>port</targetRef></dataInputAssociation>'))


def recipient_xml(structure: str, destination: str) -> tuple[str, str, str]:
    if destination == "start":
        xml, key, finish = signal_xml(root_signal_start("receive")), "receive", "receive_done"
    elif destination == "intermediate":
        xml, key, finish = signal_xml(RECEIVER), "receive", "done"
    else:
        xml = signal_scope_graph(boundary=destination == "boundary", interrupting=True).replace("PT5S", "PT1H")
        key, finish = "handler_start", "handler_end"
    start = xml.index("<eventDefinitionRef>", xml.index(f'id="{key}"'))
    xml = (xml[:start] + '<dataOutput id="port" itemSubjectRef="local:ReleaseData"/>'
        '<dataOutputAssociation><sourceRef>port</sourceRef><targetRef>payload_property</targetRef></dataOutputAssociation>' + xml[start:])
    xml = xml.replace(f'<endEvent id="{finish}"/>', f'<endEvent id="{finish}"><extensionElements>'
        '<g:variables>{"outputs":["incoming"]}</g:variables></extensionElements></endEvent>')
    return data_xml(xml, structure, "incoming"), key, finish


def test_signal_catalogue_keeps_unused_local_declarations_available():
    xml, key, _ = recipient_xml("integer", "start")
    xml = xml.replace('<signal id="Released"', '<signal id="Spare" name="Spare notification"/>'
        '<signal id="External" structureRef="xsd:date"/><signal id="Released"')
    graph = compile_bpmn(xml)
    namespace, signals = signal_catalogue(xml)
    assert namespace == graph.node(key).signal.reference.namespace
    assert [signal.reference.id for signal in signals] == ["Spare", "Released"]
    assert signals[0].item is None
    assert signals[1] == graph.node(key).signal


def test_signal_data_round_trip_keeps_the_item_definition_and_original_event_reference():
    xml, key, finish = recipient_xml("integer", "start")
    graph = compile_bpmn(xml)
    assert graph.typed and graph.node(key).outputs == ["incoming"] and graph.variables[0].type == "int"
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows[0] = Flow(id="renamed", source=key, target=finish)
    edited = edit_document_graph(xml, graph, "signal_process")
    assert compile_bpmn(edited).model_dump() == graph.model_dump()
    exported = ET.fromstring(edited)
    assert exported.find(f"{{{BPMN}}}signal").get("structureRef") == "local:ReleaseData"
    assert exported.findtext(f".//{{{BPMN}}}eventDefinitionRef") == "local:release_event"
    with pytest.raises(ValueError, match="same ItemDefinition"):
        compile_bpmn(xml.replace('itemSubjectRef="local:ReleaseData"/>', 'itemSubjectRef="local:unknown"/>', 1))
    graph.node(key).signal.item.structure = "double"
    graph.node(key).signal_data.structure = "double"
    graph.variables[0].type = "float"
    with pytest.raises(ValueError, match="Conflicting BPMN ItemDefinition structure"):
        edit_document_graph(xml, graph, "signal_process")


@pytest.mark.parametrize(("destination", "structure", "value", "send_at_end"), [
    ("intermediate", "string", {"type": "string", "value": "Synthetic release"}, False),
    ("start", "integer", {"type": "int", "value": 0}, True),
    ("boundary", "boolean", {"type": "bool", "value": False}, False),
    ("subprocess", "double", {"type": "float", "value": 1.25}, True),
])
@pytest.mark.asyncio
async def test_signal_data_is_persisted_and_written_to_each_receiving_event(db, native, destination, structure, value, send_at_end):
    owner, _ = native
    xml, key, _ = recipient_xml(structure, destination)
    target = await create(actor_agent_id=owner.id, title="Synthetic Signal data receiver", xml=xml)
    recipient_id = None
    if destination != "start":
        recipient = await process_service.start_process(agent_id=owner.id, workflow_id=target.code, input_data={})
        recipient_id = recipient.run_id
        await process_service.process_start_jobs(engine_code="galaris")
        await armed(db, recipient_id, key if destination == "intermediate" else "work_wait")
    sender = await create(actor_agent_id=owner.id, title="Synthetic Signal data source", xml=sender_xml(structure, end=send_at_end))
    emission = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": value})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, emission.run_id)
    assert result.status == "success", result.error_message
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    if destination == "start":
        assert await deliver_process_signal_starts() == 1
        assert await deliver_process_signal_starts() == 0
        delivery = (await db.scalars(select(ProcessSignalStartDelivery))).one()
        assert delivery.payload == value and delivery.target_run_id is not None
        recipient_id = delivery.target_run_id
        await process_service.process_start_jobs(engine_code="galaris")
    else:
        assert await deliver_process_signals() == 1
        assert await deliver_process_signals() == 0
        assert (await db.scalars(select(ProcessSignalDelivery))).one().payload == value
    result = await finish_run(db, recipient_id)
    assert result.status == "success", result.error_message
    assert result.data == {"incoming": value}
    assert result.output == {"incoming": value}
    receipt = await db.scalar(select(ProcessRunEvent).where(ProcessRunEvent.run_id == recipient_id,
        ProcessRunEvent.event_type == ("run.signal.started" if destination == "start" else "run.signal.received")))
    assert receipt is not None and receipt.payload["event"]["payload"] == value


@pytest.mark.asyncio
async def test_wrong_signal_payload_type_leaves_wait_armed_and_does_not_start_a_run(db, native):
    owner, _ = native
    for mode in ("start", "intermediate"):
        xml, key, _ = recipient_xml("integer", mode)
        definition = await create(actor_agent_id=owner.id, title=f"Synthetic {mode} receiver", xml=xml)
        if mode == "start":
            start_definition = definition.id
        else:
            wait = await launch(owner, compile_bpmn(xml))
            await armed(db, wait, key)
    sender = await create(actor_agent_id=owner.id, title="Another data type", xml=sender_xml("boolean", end=True))
    emission = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code,
        input_data={"outgoing": {"type": "bool", "value": False}})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, emission.run_id)
    assert result.status == "success", result.error_message
    assert await deliver_process_signals() == 0
    assert await deliver_process_signal_starts() == 0
    await armed(db, wait, key)
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.process_id == start_definition)) is None


@pytest.mark.asyncio
async def test_signal_throw_with_an_unavailable_assignment_source_fails_without_waiting(db, native):
    owner, _ = native
    xml = (sender_xml("string", end=False)
        .replace('<property id="payload_property"', '<property id="code" name="code" itemSubjectRef="local:ReleaseData"/>'
            '<property id="payload_property"', 1)
        .replace('<targetRef>port</targetRef>', f'''
          <sourceRef>code</sourceRef><targetRef>port</targetRef>
          <assignment xmlns:bpmn="{BPMN}">
            <from>concat(bpmn:getProcessProperty('outgoing'), bpmn:getProcessProperty('code'))</from>
            <to>bpmn:getDataInput('port')</to>
          </assignment>
        ''', 1))
    receiver_xml, key, _ = recipient_xml("string", "intermediate")
    listener = await launch(owner, compile_bpmn(receiver_xml))
    await armed(db, listener, key)
    sender = await create(actor_agent_id=owner.id, title="Signal needs a release code", xml=xml)
    run = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code,
        input_data={"outgoing": {"type": "string", "value": "Release"}})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, run.run_id)
    assert result.status == "error"
    assert "unavailable Signal data association source" in result.error_message
    assert await deliver_process_signals() == 0
    await armed(db, listener, key)
