from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.work import work_service

from .test_bpmn_multi_instance import integer
from .test_bpmn_terminate import stop_workflow
from .test_native_bpmn import finish_run, native as native, tick_run


def error_node(identity, code="OUT_OF_STOCK"):
    return Node(id=identity, kind="end", end_event="error", config={"error_code": code})


def add_boundary(graph, source, identity, code=None):
    graph.nodes.extend([Node(id=identity, kind="error_boundary", config={"error_code": code} if code else {}),
        Node(id=f"{identity}_end", kind="end")])
    graph.flows.extend([Flow(id=f"attach_{identity}", source=source, target=identity),
        Flow(id=f"route_{identity}", source=identity, target=f"{identity}_end")])


def business_error_graph(caught=True):
    graph = stop_workflow(True)
    outer = graph.node("embedded").body
    outer.nodes[3] = error_node("left_end")
    if caught:
        inner = Node(id="inner", kind="subprocess", body=outer)
        graph.node("embedded").body = Workflow(schema_version=graph.schema_version,
            nodes=[Node(id="wrap_start", kind="start"), inner, Node(id="wrap_end", kind="end")],
            flows=[Flow(id="in_wrap", source="wrap_start", target="inner"), Flow(id="out_wrap", source="inner", target="wrap_end")])
        add_boundary(graph.node("embedded").body, "inner", "wrong", "OTHER")
        add_boundary(graph, "embedded", "generic")
        add_boundary(graph, "embedded", "specific", "OUT_OF_STOCK")
    return graph


def test_error_end_and_boundary_share_the_standard_error_reference():
    graph = business_error_graph()
    xml = to_bpmn(graph)
    bpmn = f"{{{BPMN}}}"
    root = ET.fromstring(xml)
    errors = {element.get("errorCode"): element.get("id") for element in root.findall(bpmn + "error")}
    throw = next(element for element in root.iter(bpmn + "endEvent") if element.get("id") == "left_end")
    catch = next(element for element in root.iter(bpmn + "boundaryEvent") if element.get("id") == "specific")
    assert throw.find(bpmn + "errorEventDefinition").get("errorRef") == errors["OUT_OF_STOCK"]
    assert catch.find(bpmn + "errorEventDefinition").get("errorRef") == errors["OUT_OF_STOCK"]
    qualified = xml.replace("<bpmn:definitions ", '<bpmn:definitions xmlns:tns="https://galaris.ai/bpmn/v1" ')
    qualified = qualified.replace(f'errorRef="{errors["OUT_OF_STOCK"]}"', f'errorRef="tns:{errors["OUT_OF_STOCK"]}"')
    qualified = qualified.replace('attachedToRef="embedded"', 'attachedToRef="tns:embedded"')
    assert compile_bpmn(qualified).model_dump() == compile_bpmn(xml).model_dump()


@pytest.mark.asyncio
@pytest.mark.parametrize("caught", [True, False])
async def test_error_propagates_to_the_matching_enclosing_scope_after_restart(db, native, caught):
    owner, _ = native
    owner_id = owner.id
    definition = await create(actor_agent_id=owner_id, title="Synthetic modeled error", xml=to_bpmn(business_error_graph(caught)))
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(20):
        await process_service.refresh_run(run_id)
        attempts = dict((await db.execute(select(ProcessNodeRun.node_key, ProcessNodeAttempt).join(ProcessNodeAttempt)
            .where(ProcessNodeRun.run_id == run_id, ProcessNodeAttempt.work_id.is_not(None)))).all())
        if set(attempts) == {"left", "right", "unrelated"}:
            break
    else:
        pytest.fail("The three activities must be admitted")
    left = attempts["left"].id
    right_work = attempts["right"].work_id
    held = await work_service.get_by_id(right_work)
    held.lease_token = uuid4()
    await db.commit()
    await tick_run(db, run_id, result={"a": integer(3)}, complete_attempt=lambda attempt: attempt.id == left)
    for _ in range(10):
        await process_service.refresh_run(run_id)
        statuses = (await inspect_run(run_id, owner_id))["node_statuses"]
        if statuses.get("left_end") == "waiting" and statuses.get("right") == "cancelling":
            break
    else:
        pytest.fail("The error must wait for confirmation of the interrupted activity")
    if caught:
        assert statuses["embedded"] == "cancelling"
        assert "specific" not in statuses
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    held = await work_service.get_by_id(right_work)
    held.lease_token = None
    await db.commit()
    for _ in range(10):
        await process_service.refresh_run(run_id)
        statuses = (await inspect_run(run_id, owner_id))["node_statuses"]
        if statuses.get("right") == "cancelled":
            break
    assert statuses["right"] == "cancelled"
    if caught:
        assert statuses["unrelated"] == "waiting"
        assert statuses["embedded"] == "error"
    else:
        assert statuses["unrelated"] == "cancelled"

    finished = await finish_run(db, run_id, result={})
    assert finished.status == ("success" if caught else "error"), finished.error_message
    final = await inspect_run(run_id, owner_id)
    assert "end" not in final["node_statuses"]
    if caught:
        assert final["node_statuses"]["specific_end"] == "success"
        assert {"wrong", "generic"}.isdisjoint(final["node_statuses"])
    else:
        assert finished.error_code == "OUT_OF_STOCK"


@pytest.mark.asyncio
async def test_error_from_a_called_process_reaches_the_callers_enclosing_handler(db, native):
    owner, _ = native
    owner_id = owner.id
    child = Workflow(schema_version="galaris.bpmn/v2", nodes=[Node(id="child_start", kind="start"), error_node("throw")],
        flows=[Flow(id="child_flow", source="child_start", target="throw")])
    called = await create(actor_agent_id=owner_id, title="Synthetic throwing process", graph=child)
    body = Workflow(schema_version="galaris.bpmn/v2", nodes=[Node(id="body_start", kind="start"),
        Node(id="call", kind="call", config={"process_code": called.code}), Node(id="body_end", kind="end")],
        flows=[Flow(id="call_in", source="body_start", target="call"), Flow(id="call_out", source="call", target="body_end")])
    graph = Workflow(schema_version="galaris.bpmn/v2", nodes=[Node(id="start", kind="start"),
        Node(id="wrapper", kind="subprocess", body=body), Node(id="end", kind="end")],
        flows=[Flow(id="in_wrapper", source="start", target="wrapper"), Flow(id="out_wrapper", source="wrapper", target="end")])
    add_boundary(graph, "wrapper", "recovery", "OUT_OF_STOCK")
    parent = await create(actor_agent_id=owner_id, title="Synthetic caller catching an error", graph=graph)
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=parent.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(12):
        await process_service.refresh_run(launched.run_id)
        child_id = await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == launched.run_id))
        if child_id is not None:
            break
    else:
        pytest.fail("The call must admit the child process")
    await process_service.process_start_jobs(engine_code="galaris")
    failure = await finish_run(db, child_id)
    assert failure.status == "error" and failure.error_code == "OUT_OF_STOCK"
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    result = await finish_run(db, launched.run_id)
    assert result.status == "success", result.error_message
    states = (await inspect_run(launched.run_id, owner_id))["node_statuses"]
    assert states["call"] == "error" and states["recovery_end"] == "success"
    assert "end" not in states
