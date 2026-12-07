from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, Flow, MessageEventAlternative, MultipleEndTerminate, Node, Workflow, compile_bpmn, to_bpmn
from app.process.models import ProcessMessageDispatch, ProcessNodeAttempt, ProcessNodeRun
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.process.wait_events import MessageDefinition, MessageReference
from app.work import WorkStatus, work_service

from .test_bpmn_multi_instance import integer, subprocess_result_workflow
from .test_bpmn_subprocess import embedded_workflow
from .test_native_bpmn import finish_run, native as native, tick_run


@pytest.mark.parametrize("reference", [False, True])
def test_terminate_end_event_uses_the_bpmn_definition(reference):
    definition = '<terminateEventDefinition id="StopDefinition"/>'
    declaration = definition if reference else ''
    event = '<eventDefinitionRef>tns:StopDefinition</eventDefinitionRef>' if reference else definition
    xml = f'''<definitions xmlns="{BPMN}" xmlns:tns="urn:test" targetNamespace="urn:test">{declaration}
      <process id="Process" isExecutable="true"><startEvent id="Start"/><endEvent id="Stop">{event}</endEvent>
        <sequenceFlow id="Flow" sourceRef="Start" targetRef="Stop"/>
      </process></definitions>'''
    graph = compile_bpmn(xml)
    assert graph.node("Stop").end_event == "terminate"
    exported = to_bpmn(graph)
    assert next(ET.fromstring(exported).iter(f"{{{BPMN}}}terminateEventDefinition")) is not None
    assert compile_bpmn(exported).model_dump() == graph.model_dump()


def terminate_node(identity):
    return Node.model_validate({"id": identity, "kind": "end", "end_event": "terminate"})


def stop_workflow(embedded):
    graph = embedded_workflow()
    body = graph.node("embedded").body
    body.nodes[3] = terminate_node("left_end")
    # Either incoming path can reach the same Terminate without waiting for the other.
    body.flows[-1].target = "left_end"
    body.nodes.pop(4)
    if embedded:
        graph.nodes.extend([Node(id="unrelated", kind="task", config={"prompt": "Independent synthetic activity"}),
            Node(id="other_end", kind="end")])
        graph.flows.extend([Flow(id="outer_split", source="start", target="unrelated"),
            Flow(id="outer_end", source="unrelated", target="other_end")])
    else:
        graph.nodes, graph.flows = body.nodes, body.flows
    return graph


def stop_workflow_with_notice(graph, embedded):
    ns = f"{{{BPMN}}}"
    namespace = "urn:synthetic:termination"
    scope = graph.node("embedded").body if embedded else graph
    end = scope.node("left_end")
    end.end_event = "multiple"
    end.end_results = [MessageEventAlternative(message=MessageDefinition(reference=MessageReference(namespace=namespace, id="Notice"))),
        MultipleEndTerminate(terminate=True)]
    root = ET.fromstring(to_bpmn(graph))
    root.set("xmlns:message", namespace)
    sender = root.find(ns + "process")
    recipient = ET.Element(ns + "process", {"id": "Recipient", "isExecutable": "true"})
    start = ET.SubElement(recipient, ns + "startEvent", {"id": "receiveNotice"})
    ET.SubElement(start, ns + "messageEventDefinition", {"messageRef": "message:Notice"})
    ET.SubElement(recipient, ns + "endEvent", {"id": "received"})
    ET.SubElement(recipient, ns + "sequenceFlow", {"id": "record", "sourceRef": "receiveNotice", "targetRef": "received"})
    index = list(root).index(sender)
    root.insert(index + 1, recipient)
    collaboration = ET.Element(ns + "collaboration", {"id": "Exchange"})
    ET.SubElement(collaboration, ns + "participant", {"id": "Shipping", "processRef": f"message:{sender.attrib['id']}"})
    ET.SubElement(collaboration, ns + "participant", {"id": "Tracking", "processRef": "message:Recipient"})
    ET.SubElement(collaboration, ns + "messageFlow", {"id": "dispatchNotice", "sourceRef": "message:left_end",
        "targetRef": "message:receiveNotice", "messageRef": "message:Notice"})
    root.insert(index + 2, collaboration)
    return ET.tostring(root, encoding="unicode"), sender.attrib["id"]


@pytest.mark.asyncio
@pytest.mark.parametrize("embedded", [False, True])
@pytest.mark.parametrize("sends_message", [False, True], ids=["terminate", "message-and-terminate"])
async def test_terminate_fences_its_scope_until_real_effects_stop_and_survives_restart(db, native, embedded, sends_message):
    owner, _ = native
    owner_id = owner.id
    graph = stop_workflow(embedded)
    xml, process_ref = stop_workflow_with_notice(graph, embedded) if sends_message else (to_bpmn(graph), None)
    definition = await create(actor_agent_id=owner_id, title="Synthetic termination scope", xml=xml, process_ref=process_ref)
    code = definition.code
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    expected = {"left", "right", "unrelated"} if embedded else {"left", "right"}
    for _ in range(12):
        await process_service.refresh_run(run_id)
        attempts = dict((await db.execute(select(ProcessNodeRun.node_key, ProcessNodeAttempt).join(ProcessNodeAttempt)
            .where(ProcessNodeRun.run_id == run_id, ProcessNodeAttempt.work_id.is_not(None)))).all())
        if set(attempts) == expected:
            break
    else:
        pytest.fail("All parallel work_items must be admitted")
    left, right = attempts["left"].id, attempts["right"].work_id
    unrelated = attempts["unrelated"].work_id if embedded else None
    held = await work_service.get_by_id(right)
    held.lease_token = uuid4()
    await db.commit()
    await tick_run(db, run_id, result={"a": integer(3)}, complete_attempt=lambda attempt: attempt.id == left)
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    for _ in range(8):
        running = await process_service.refresh_run(run_id)
    assert running.status not in process_service.TERMINAL_STATUSES
    inspection = await inspect_run(run_id, owner_id)
    assert inspection["node_statuses"]["left_end"] == "waiting"
    assert inspection["node_statuses"]["right"] == "cancelling"
    assert "end" not in inspection["node_statuses"]
    notices = select(ProcessMessageDispatch.id).join(ProcessNodeRun, ProcessMessageDispatch.source_occurrence_id == ProcessNodeRun.id)
    notices = notices.where(ProcessNodeRun.run_id == run_id)
    assert len((await db.scalars(notices)).all()) == int(sends_message)
    if unrelated is not None:
        assert (await work_service.get_by_id(unrelated)).status == WorkStatus.DISPATCH
    with pytest.raises(PermissionError, match="calling activity has stopped"):
        await process_service.start_process(agent_id=owner_id, workflow_id=code, input_data={}, work_id=right)
    await db.rollback()

    held = await work_service.get_by_id(right)
    held.lease_token = None
    await db.commit()
    if unrelated is not None:
        for _ in range(8):
            await process_service.refresh_run(run_id)
        inspection = await inspect_run(run_id, owner_id)
        assert inspection["node_statuses"]["embedded"] == "success"
        assert (await work_service.get_by_id(unrelated)).status == WorkStatus.DISPATCH
    finished = await finish_run(db, run_id, result={})
    assert finished.status == "success", finished.error_message
    inspection = await inspect_run(run_id, owner_id)
    assert inspection["node_statuses"]["right"] == "cancelled"
    assert [node["node_key"] for node in inspection["nodes"]].count("end") == int(embedded)
    assert len((await db.scalars(notices)).all()) == int(sends_message)


@pytest.mark.asyncio
@pytest.mark.parametrize("sequential", [True, False])
async def test_terminate_aborts_only_the_current_multi_instance_and_produces_no_item(db, native, sequential):
    owner, _ = native
    graph = subprocess_result_workflow([1, 2], sequential, threshold=1)
    body = graph.node("repeat").body
    body.nodes.extend([Node(id="choose", kind="if", inputs=["current"]), terminate_node("stop_item")])
    body.flows[0].target = "choose"
    body.flows.extend([Flow(id="abort_first", source="choose", target="stop_item", condition="data.current.value == 1"),
        Flow(id="process_other", source="choose", target="produce")])
    definition = await create(actor_agent_id=owner.id, title="Synthetic multi-instance termination", graph=graph)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")

    def result(attempt):
        if "current" in attempt.input:
            assert attempt.input["current"] == integer(2)
            return {"item_result": integer(20)}
        return {"item_result": integer(21)}

    finished = await finish_run(db, launched.run_id, result=result)
    assert finished.status == "success", finished.error_message
    assert finished.output == {"batch_results": {"type": "array", "value": [integer(21)]}}
