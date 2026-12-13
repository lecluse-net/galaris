from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.models import ProcessNodeAttempt, ProcessNodeRun
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.process.values import Variable
from app.work import work_service

from .test_bpmn_error_end import add_boundary, business_error_graph, error_node
from .test_bpmn_multi_instance import collection_workflow, integer
from .test_native_bpmn import finish_run, native as native, tick_run


def event_handler(*, rethrow=False):
    start = Node(id="catch", kind="start", start_event="error", config={"error_code": "OUT_OF_STOCK"})
    end = error_node("handler_end") if rethrow else Node(id="handler_end", kind="end", outputs=["recovered"])
    body = Workflow(schema_version="galaris.bpmn/v2", nodes=[start, end],
        flows=[Flow(id="handler_flow", source=start.id, target=end.id)])
    return Node(id="handler", kind="subprocess", event_subprocess=True, body=body)


def handler_workflow(*, nested=False, rethrow=False):
    normal = Workflow(schema_version="galaris.bpmn/v2", nodes=[Node(id="start", kind="start"), error_node("throw"), event_handler(rethrow=rethrow)],
        flows=[Flow(id="raise_error", source="start", target="throw")])
    if nested:
        normal.nodes.append(Node(id="outside_wait", kind="timer", config={"delay_seconds": 1800}))
        normal.flows.extend([Flow(id="long_path", source="start", target="outside_wait"),
            Flow(id="missed_error", source="outside_wait", target="throw")])
        graph = Workflow(schema_version=normal.schema_version, nodes=[Node(id="outer_start", kind="start"),
            Node(id="container", kind="subprocess", body=normal), Node(id="outer_end", kind="end", outputs=["recovered"])],
            flows=[Flow(id="enter_container", source="outer_start", target="container"),
                Flow(id="finish_container", source="container", target="outer_end")])
        add_boundary(graph, "container", "outer_boundary", "OUT_OF_STOCK")
    else:
        graph = normal
    graph.variables = [Variable(name="recovered", type="int", nullable=False, default=integer(7))]
    return graph


def test_error_event_subprocess_round_trips_as_a_disconnected_bpmn_handler():
    xml = to_bpmn(handler_workflow())
    bpmn = f"{{{BPMN}}}"
    root = ET.fromstring(xml)
    subprocess = next(root.iter(bpmn + "subProcess"))
    start = subprocess.find(bpmn + "startEvent")
    assert subprocess.get("triggeredByEvent") == start.get("isInterrupting") == "true"
    assert start.find(bpmn + "errorEventDefinition") is not None
    assert compile_bpmn(xml).model_dump() == handler_workflow().model_dump()
    with pytest.raises(ValueError, match="interrupting Error Start"):
        compile_bpmn(xml.replace('isInterrupting="true"', 'isInterrupting="false"'))
    invalid = handler_workflow()
    invalid.flows.append(Flow(id="connected", source="start", target="handler"))
    with pytest.raises(ValueError, match="Event subprocesses cannot have sequence flows"):
        to_bpmn(invalid)


@pytest.mark.asyncio
@pytest.mark.parametrize("nested", [False, True])
async def test_error_event_subprocess_interrupts_its_scope_and_completes_once(db, native, nested):
    owner, _ = native
    owner_id = owner.id
    graph = handler_workflow(nested=nested)
    definition = await create(actor_agent_id=owner_id, title="Synthetic error start", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    assert result.status == "success", result.error_message
    assert result.output == {"recovered": integer(7)}
    inspected = await inspect_run(launched.run_id, owner_id)
    assert inspected["node_statuses"]["handler"] == "success"
    assert [node["node_key"] for node in inspected["nodes"]].count("handler") == 1
    caught = next(node for node in inspected["nodes"] if node["node_key"] == "catch")
    assert caught["output"]["code"] == "OUT_OF_STOCK"
    if nested:
        assert "outer_boundary" not in inspected["node_statuses"]
        assert inspected["node_statuses"]["outside_wait"] == "cancelled"
        assert inspected["node_statuses"]["outer_end"] == "success"


@pytest.mark.asyncio
async def test_error_event_subprocess_remains_dormant_without_an_error(db, native):
    owner, _ = native
    graph = handler_workflow()
    graph.nodes[1] = Node(id="throw", kind="end")
    definition = await create(actor_agent_id=owner.id, title="Synthetic inactive error handler", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    assert result.status == "success" and result.output == {}
    inspected = await inspect_run(launched.run_id, owner.id)
    assert {"handler", "catch", "handler_end"}.isdisjoint(inspected["node_statuses"])


@pytest.mark.asyncio
@pytest.mark.parametrize("nested", [False, True])
async def test_event_subprocess_does_not_recatch_its_own_propagated_error(db, native, nested):
    owner, _ = native
    owner_id = owner.id
    definition = await create(actor_agent_id=owner_id, title="Synthetic rethrown error",
        graph=handler_workflow(nested=nested, rethrow=True))
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    inspected = await inspect_run(launched.run_id, owner_id)
    assert [node["node_key"] for node in inspected["nodes"]].count("handler") == 1
    if nested:
        assert result.status == "success", result.error_message
        assert inspected["node_statuses"]["outer_boundary"] == "success"
        assert "outer_end" not in inspected["node_statuses"]
    else:
        assert result.status == "error" and result.error_code == "OUT_OF_STOCK"


@pytest.mark.asyncio
async def test_event_subprocess_waits_for_interrupted_effects_across_engine_restart(db, native):
    owner, _ = native
    owner_id = owner.id
    graph = business_error_graph(caught=False)
    graph.nodes.append(event_handler())
    graph.variables.append(Variable(name="recovered", type="int", nullable=False, default=integer(7)))
    definition = await create(actor_agent_id=owner_id, title="Synthetic delayed error handler", graph=graph)
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(12):
        await process_service.refresh_run(run_id)
        attempts = dict((await db.execute(select(ProcessNodeRun.node_key, ProcessNodeAttempt).join(ProcessNodeAttempt)
            .where(ProcessNodeRun.run_id == run_id, ProcessNodeAttempt.work_id.is_not(None)))).all())
        if {"left", "right", "unrelated"} <= attempts.keys():
            break
    else:
        pytest.fail("The parallel work_items must start before the error is thrown")
    right_work = attempts["right"].work_id
    held = await work_service.get_by_id(right_work)
    held.lease_token = uuid4()
    await db.commit()
    left = attempts["left"].id
    await tick_run(db, run_id, result={"a": integer(3)}, complete_attempt=lambda attempt: attempt.id == left)
    for _ in range(8):
        await process_service.refresh_run(run_id)
        states = (await inspect_run(run_id, owner_id))["node_statuses"]
        if states.get("right") == "cancelling":
            break
    assert states["right"] == "cancelling"
    assert "handler" not in states
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    held = await work_service.get_by_id(right_work)
    held.lease_token = None
    await db.commit()
    result = await finish_run(db, run_id)
    assert result.status == "success" and result.output == {"recovered": integer(7)}
    final = (await inspect_run(run_id, owner_id))["node_statuses"]
    assert final["right"] == final["unrelated"] == "cancelled"
    assert final["handler"] == "success"


@pytest.mark.asyncio
async def test_event_subprocess_in_a_later_instance_inherits_that_instances_data(db, native):
    owner, _ = native
    graph = collection_workflow([1, 2])
    graph.variables.append(Variable(name="recovered", type="int", nullable=False))
    graph.node("end").outputs = ["recovered"]
    body = graph.node("repeat").body
    handler = event_handler()
    handler.body.nodes.append(Node(id="recover", kind="task", inputs=["current"], outputs=["recovered"],
        config={"prompt": "Record the current synthetic item"}))
    handler.body.flows[0].target = "recover"
    handler.body.flows.append(Flow(id="recover_done", source="recover", target="handler_end"))
    body.nodes[1] = Node(id="choose", kind="if", inputs=["current"])
    body.nodes.extend([error_node("throw"), handler])
    body.flows[0].target = "choose"
    body.flows[1].source = "choose"
    body.flows.append(Flow(id="failed_item", source="choose", target="throw", condition="data.current.value == 2"))
    definition = await create(actor_agent_id=owner.id, title="Synthetic iteration handler", graph=graph)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id, result=lambda attempt: {"recovered": attempt.input["current"]})
    assert result.status == "success", result.error_message
    assert result.output == {"recovered": integer(2)}
