from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, DI, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.models import ProcessNodeAttempt, ProcessNodeRun
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.process.values import Variable

from .test_bpmn_multi_instance import integer, subprocess_xml
from .test_native_bpmn import finish_run, native as native, tick_run


def test_embedded_subprocess_round_trips_without_loop_characteristics():
    graph = compile_bpmn(subprocess_xml(""))
    assert graph.node("Repeat").kind == "subprocess"
    xml = to_bpmn(graph)
    root = ET.fromstring(xml)
    subprocess = next(root.iter(f"{{{BPMN}}}subProcess"))
    assert set(child.tag for child in subprocess) >= {f"{{{BPMN}}}startEvent", f"{{{BPMN}}}endEvent"}
    assert not any(child.tag.endswith("LoopCharacteristics") for child in subprocess)
    shape = next(shape for shape in root.iter(f"{{{DI}}}BPMNShape") if shape.get("bpmnElement") == "Repeat")
    assert shape.get("isExpanded") == "false"
    assert compile_bpmn(xml).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("old", "new", "diagnostic"), [
    ('<subProcess id="Repeat">', '<subProcess id="Repeat" triggeredByEvent="true">', "event|subprocess"),
    ('<startEvent id="BodyStart"/>', '<startEvent id="BodyStart"><timerEventDefinition/></startEvent>', "event|subprocess"),
    ('<endEvent id="BodyEnd"/>', '<endEvent id="BodyEnd"><signalEventDefinition/></endEvent>',
     "requires a local BPMN Signal declaration"),
])
def test_embedded_subprocess_rejects_invalid_event_declarations(old, new, diagnostic):
    with pytest.raises(ValueError, match=diagnostic):
        compile_bpmn(subprocess_xml("").replace(old, new))


def embedded_workflow(*, implicit=False, nested=False):
    left = Node(id="left", kind="task", outputs=["a"], config={"prompt": "Produce the synthetic left value"})
    right = Node(id="right", kind="task", outputs=["b"], config={"prompt": "Produce the synthetic right value"})
    if nested:
        left = Node.model_validate({"id": "nested", "kind": "subprocess", "body": {
            "schema_version": "galaris.bpmn/v2", "nodes": [left], "flows": [],
        }})
    body_nodes = [left, right]
    body_flows = []
    if not implicit:
        body_nodes.extend([Node(id="body_start", kind="start"), Node(id="left_end", kind="end"), Node(id="right_end", kind="end")])
        body_flows.extend([Flow(id="left_path", source="body_start", target=left.id), Flow(id="right_path", source="body_start", target=right.id),
            Flow(id="left_exit", source=left.id, target="left_end"), Flow(id="right_exit", source=right.id, target="right_end")])
    embedded = Node.model_validate({"id": "embedded", "kind": "subprocess", "body": {
        "schema_version": "galaris.bpmn/v2", "nodes": body_nodes, "flows": body_flows,
    }})
    return Workflow(schema_version="galaris.bpmn/v2", variables=[Variable(name=name, type="int", nullable=False) for name in ("a", "b")],
        nodes=[Node(id="start", kind="start"), embedded, Node(id="end", kind="end", outputs=["a", "b"])],
        flows=[Flow(id="enter", source="start", target="embedded"), Flow(id="finish", source="embedded", target="end")])


@pytest.mark.asyncio
@pytest.mark.parametrize(("implicit", "nested"), [(False, False), (True, False), (True, True)])
async def test_embedded_subprocess_waits_for_all_paths_and_continues_once_after_restart(db, native, implicit, nested):
    owner, _ = native
    owner_id = owner.id
    graph = embedded_workflow(implicit=implicit, nested=nested)
    xml = to_bpmn(graph)
    assert compile_bpmn(xml).node("embedded").body.model_dump() == graph.node("embedded").body.model_dump()
    definition = await create(actor_agent_id=owner_id, title="Synthetic embedded paths", xml=xml)
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(12):
        await process_service.refresh_run(run_id)
        attempts = dict((await db.execute(select(ProcessNodeRun.node_key, ProcessNodeAttempt.id).join(ProcessNodeAttempt)
            .where(ProcessNodeRun.run_id == run_id, ProcessNodeAttempt.work_id.is_not(None)))).all())
        if set(attempts) == {"left", "right"}:
            break
    else:
        pytest.fail("The two embedded paths did not start in parallel")

    for _ in range(8):
        await tick_run(db, run_id, result={"a": integer(3)}, complete_attempt=lambda attempt: attempt.id == attempts["left"])
        inspection = await inspect_run(run_id, owner_id)
        if inspection["node_statuses"].get("left") == "success":
            break
    assert inspection["node_statuses"]["left"] == "success"
    assert inspection["node_statuses"]["embedded"] == "waiting"
    assert "end" not in inspection["node_statuses"]
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()

    result = await finish_run(db, run_id, result={"b": integer(7)})
    assert result.status == "success", result.error_message
    assert result.output == {"a": integer(3), "b": integer(7)}
    completed = await inspect_run(run_id, owner_id)
    assert sum(node["node_key"] == "end" for node in completed["nodes"]) == 1
    assert completed["node_statuses"]["embedded"] == "success"


@pytest.mark.asyncio
async def test_empty_embedded_subprocess_continues_without_synthetic_events(db, native):
    owner, _ = native
    graph = embedded_workflow(implicit=True)
    graph.node("embedded").body.nodes = []
    definition = await create(actor_agent_id=owner.id, title="Synthetic empty subprocess", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    assert result.status == "success", result.error_message
    inspected = await inspect_run(launched.run_id, owner.id)
    assert [node["node_key"] for node in inspected["nodes"]] == ["start", "embedded", "end"]
