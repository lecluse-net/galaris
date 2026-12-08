from datetime import datetime, timedelta, timezone
from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, DC, DI, Flow, MultiInstanceCardinality, Node, Workflow, compile_bpmn, to_bpmn
from app.process.models import ProcessNodeAttempt, ProcessNodeRun
from app.process.native_runs import inspect_run
from app.work import work_service

from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed, launch


PURE_TIMER_BOUNDARY = f"""<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:boundary">
  <process id="ticket" isExecutable="true">
    <startEvent id="start"/>
    <subProcess id="activity">
      <startEvent id="inner_start"/>
      <intermediateCatchEvent id="inner_wait">
        <timerEventDefinition><timeDuration>PT10S</timeDuration></timerEventDefinition>
      </intermediateCatchEvent>
      <endEvent id="inner_end"/>
      <sequenceFlow id="inner_begin" sourceRef="inner_start" targetRef="inner_wait"/>
      <sequenceFlow id="inner_finish" sourceRef="inner_wait" targetRef="inner_end"/>
    </subProcess>
    <boundaryEvent id="reminder" attachedToRef="activity" cancelActivity="false">
      <timerEventDefinition><timeCycle>R3/PT4S</timeCycle></timerEventDefinition>
    </boundaryEvent>
    <endEvent id="expired"/>
    <endEvent id="complete"/>
    <sequenceFlow id="begin" sourceRef="start" targetRef="activity"/>
    <sequenceFlow id="finish" sourceRef="activity" targetRef="complete"/>
    <sequenceFlow id="remind" sourceRef="reminder" targetRef="expired"/>
  </process>
</definitions>"""


def boundary_workflow(*, work=False, parallel=False):
    graph = compile_bpmn(PURE_TIMER_BOUNDARY.replace('cancelActivity="false"', 'cancelActivity="true"'))
    graph.schema_version = "galaris.bpmn/v2"
    activity = graph.node("activity")
    activity.body.schema_version = graph.schema_version
    if parallel:
        activity.kind = "for"
        activity.multi_instance = MultiInstanceCardinality(cardinality=2, is_sequential=False)
    elif work:
        graph.nodes[1] = Node(id="activity", kind="task", config={"prompt": "Process a synthetic ticket"})
    return graph


@pytest.mark.parametrize("cancel", ["true", "false"])
def test_timer_boundary_exports_an_attachment_and_standard_shape(cancel):
    graph = compile_bpmn(PURE_TIMER_BOUNDARY.replace('cancelActivity="false"', f'cancelActivity="{cancel}"'))
    xml = to_bpmn(graph)
    root = ET.fromstring(xml)
    boundary = next(root.iter(f"{{{BPMN}}}boundaryEvent"))
    assert boundary.get("attachedToRef") == "activity" and boundary.get("cancelActivity") == cancel
    assert boundary.find(f"{{{BPMN}}}timerEventDefinition/{{{BPMN}}}timeCycle").text == "R3/PT4S"
    assert not any(flow.get("targetRef") == "reminder" for flow in root.iter(f"{{{BPMN}}}sequenceFlow"))
    bounds = {shape.get("bpmnElement"): shape.find(f"{{{DC}}}Bounds")
        for shape in root.iter(f"{{{DI}}}BPMNShape")}
    event = bounds["reminder"]
    assert event.get("width") == event.get("height")
    center = float(event.get("y")) + float(event.get("height")) / 2
    assert center == float(bounds["activity"].get("y")) + float(bounds["activity"].get("height"))
    assert compile_bpmn(xml).node("reminder").config == {"time_cycle": "R3/PT4S"}
    graph.flows.append(Flow(id="wrong", source="start", target="reminder"))
    with pytest.raises(ValueError, match="exactly one activity"):
        to_bpmn(graph)


@pytest.mark.asyncio
async def test_non_interrupting_boundary_repeats_and_disarms_on_normal_completion(db, native, monkeypatch):
    owner, _ = native
    owner_id = owner.id
    begins = clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = compile_bpmn(PURE_TIMER_BOUNDARY)
    run_id = await launch(owner, graph)
    await armed(db, run_id, "inner_wait")
    for seconds in (3, 4, 8):
        clock = begins + timedelta(seconds=seconds)
        for _ in range(12):
            run = await process_service.refresh_run(run_id)
        assert run.status == "running"
        inspected = await inspect_run(run_id, owner_id)
        assert inspected["node_statuses"]["inner_wait"] == "waiting"
        hits = [item for item in inspected["nodes"] if item["node_key"] == "reminder"]
        assert len(hits) == seconds // 4
        if seconds == 4:
            registry.register(native_engine.NativeProcessEngine())
            db.expire_all()
    clock = begins + timedelta(seconds=10)
    result = await finish_run(db, run_id)
    assert result.status == "success" and "scope_timers" not in result.engine_metadata["native"]
    inspected = await inspect_run(run_id, owner_id)
    assert inspected["node_statuses"]["complete"] == "success"
    assert [datetime.fromisoformat(item["output"]["at"]) for item in inspected["nodes"] if item["node_key"] == "reminder"] == [
        begins + timedelta(seconds=4), begins + timedelta(seconds=8)]


@pytest.mark.asyncio
async def test_activity_waits_for_admitted_boundary_handlers_and_disarms_while_completing(db, native, monkeypatch):
    owner, _ = native
    owner_id = owner.id
    begins = clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = compile_bpmn(PURE_TIMER_BOUNDARY)
    graph.nodes.append(Node(id="handler_wait", kind="timer", config={"delay_seconds": 12}))
    graph.flows[-1].target = "handler_wait"
    graph.flows.append(Flow(id="finish_handler", source="handler_wait", target="expired"))
    run_id = await launch(owner, graph)
    await armed(db, run_id, "inner_wait")
    for seconds in (4, 8, 10, 12):
        clock = begins + timedelta(seconds=seconds)
        for _ in range(14):
            run = await process_service.refresh_run(run_id)
        assert run.status == "running"
    pending = await inspect_run(run_id, owner_id)
    assert pending["node_statuses"]["inner_end"] == "success"
    assert pending["node_statuses"]["activity"] == "waiting" and "complete" not in pending["node_statuses"]
    assert [item["status"] for item in pending["nodes"] if item["node_key"] == "handler_wait"] == ["waiting", "waiting"]
    assert "scope_timers" not in run.engine_metadata["native"]
    clock = begins + timedelta(seconds=16)
    for _ in range(12):
        await process_service.refresh_run(run_id)
    assert "complete" not in (await inspect_run(run_id, owner_id))["node_statuses"]
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock = begins + timedelta(seconds=20)
    result = await finish_run(db, run_id)
    assert result.status == "success"
    final = await inspect_run(run_id, owner_id)
    assert final["node_statuses"]["complete"] == "success"
    assert [item["node_key"] for item in final["nodes"]].count("reminder") == 2


@pytest.mark.asyncio
async def test_boundary_branch_can_rejoin_the_normal_path_without_blocking_its_activity(db, native, monkeypatch):
    owner, _ = native
    begins = clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = boundary_workflow()
    graph.node("reminder").cancel_activity = False
    graph.node("reminder").config = {"delay_seconds": 4}
    graph.nodes.remove(graph.node("expired"))
    graph.flows[-1].target = "complete"
    run_id = await launch(owner, graph)
    await armed(db, run_id, "inner_wait")
    clock = begins + timedelta(seconds=4)
    for _ in range(8):
        run = await process_service.refresh_run(run_id)
    assert run.status == "running"
    clock = begins + timedelta(seconds=10)
    result = await finish_run(db, run_id)
    assert result.status == "success"
    inspected = await inspect_run(run_id, owner.id)
    assert inspected["node_statuses"]["activity"] == inspected["node_statuses"]["complete"] == "success"


@pytest.mark.asyncio
async def test_repeated_boundary_arrivals_do_not_disappear_at_a_typed_join(db, native, monkeypatch):
    owner, _ = native
    owner_id = owner.id
    begins = clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = boundary_workflow()
    graph.token_semantics = "galaris"
    reminder = graph.node("reminder")
    reminder.cancel_activity = False
    reminder.config = {"time_cycle": "R2/PT2S"}
    graph.nodes.remove(graph.node("expired"))
    graph.nodes.append(Node(id="review", kind="task", config={"prompt": "Review a synthetic occurrence"}))
    graph.flows[-2].target = graph.flows[-1].target = "review"
    graph.flows.append(Flow(id="reviewed", source="review", target="complete"))
    run_id = await launch(owner, graph)
    await armed(db, run_id, "inner_wait")
    for seconds in (2, 4):
        clock = begins + timedelta(seconds=seconds)
        for _ in range(12):
            run = await process_service.refresh_run(run_id)
        assert run.status == "running"
    attempts = select(ProcessNodeAttempt).join(ProcessNodeRun).where(
        ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "review")
    assert await db.scalar(attempts.limit(1)) is None
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock = begins + timedelta(seconds=10)
    result = await finish_run(db, run_id)
    assert result.status == "success", result.error_message
    assert len(list(await db.scalars(attempts))) == 2
    inspected = await inspect_run(run_id, owner_id)
    assert [item["node_key"] for item in inspected["nodes"]].count("reminder") == 2
    assert [item["node_key"] for item in inspected["nodes"]].count("complete") == 2


PARALLEL_TIMER_GATEWAY = PURE_TIMER_BOUNDARY.replace(
    "<timeCycle>R3/PT4S</timeCycle>", "<timeCycle>R2/PT1S</timeCycle>",
).replace(
    '<endEvent id="expired"/>',
    '''<boundaryEvent id="second" attachedToRef="activity" cancelActivity="false">
      <timerEventDefinition><timeCycle>R2/PT2S</timeCycle></timerEventDefinition>
    </boundaryEvent>
    <parallelGateway id="pair" gatewayDirection="Mixed"/>
    <endEvent id="expired"/>
    <endEvent id="also_expired"/>''',
).replace(
    'sourceRef="reminder" targetRef="expired"/>',
    '''sourceRef="reminder" targetRef="pair"/>
    <sequenceFlow id="second_join" sourceRef="second" targetRef="pair"/>
    <sequenceFlow id="pair_done" sourceRef="pair" targetRef="expired"/>
    <sequenceFlow id="pair_audit" sourceRef="pair" targetRef="also_expired"/>''',
)


@pytest.mark.asyncio
@pytest.mark.parametrize("second_count", [1, 2])
async def test_explicit_bpmn_gateway_consumes_one_token_per_incoming_flow(db, native, monkeypatch, second_count):
    owner, _ = native
    owner_id = owner.id
    begins = clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = compile_bpmn(PARALLEL_TIMER_GATEWAY.replace("R2/PT2S", f"R{second_count}/PT2S"))
    root = ET.fromstring(to_bpmn(graph))
    assert next(root.iter(f"{{{BPMN}}}parallelGateway")).get("gatewayDirection") == "Mixed"
    shape = next(shape for shape in root.iter(f"{{{DI}}}BPMNShape") if shape.get("bpmnElement") == "pair")
    bounds = shape.find(f"{{{DC}}}Bounds")
    assert bounds.get("width") == bounds.get("height")
    run_id = await launch(owner, graph)
    await armed(db, run_id, "inner_wait")

    async def counts():
        inspected = await inspect_run(run_id, owner_id)
        return {key: [item["node_key"] for item in inspected["nodes"] if item["status"] == "success"].count(key)
            for key in ("expired", "also_expired")}

    for seconds, completed in ((1, 0), (2, 1), (3, 1), (4, second_count)):
        clock = begins + timedelta(seconds=seconds)
        for _ in range(14):
            run = await process_service.refresh_run(run_id)
        assert run.status == "running"
        assert await counts() == {"expired": completed, "also_expired": completed}
        if seconds == 2:
            pending = await db.scalar(select(ProcessNodeRun).where(
                ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "pair", ProcessNodeRun.status == "waiting"))
            assert pending is not None and pending.context["incoming_flow"] == "remind"
            assert datetime.fromisoformat(pending.context["values"]["output"]["at"]) == begins + timedelta(seconds=2)
            registry.register(native_engine.NativeProcessEngine())
            db.expire_all()
    clock = begins + timedelta(seconds=10)
    if second_count == 2:
        assert (await finish_run(db, run_id)).status == "success"
    else:
        for _ in range(14):
            run = await process_service.refresh_run(run_id)
        assert run.status == "running"
        statuses = (await inspect_run(run_id, owner_id))["node_statuses"]
        assert statuses["inner_end"] == "success" and statuses["activity"] == "waiting"
        assert "complete" not in statuses
    assert await counts() == {"expired": second_count, "also_expired": second_count}


@pytest.mark.asyncio
async def test_joined_boundary_branches_keep_both_activity_completion_dependencies(db, native, monkeypatch):
    owner, _ = native
    begins = clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    schema = "galaris.bpmn/v2"
    graph = Workflow(schema_version=schema, nodes=[Node(id="start", kind="start"),
        Node(id="pair", kind="parallel", config={"join_mode": "all"}),
        Node(id="handled", kind="timer", config={"delay_seconds": 10}), Node(id="finished", kind="end")],
        flows=[Flow(id="wait_handler", source="pair", target="handled"),
            Flow(id="finish_handler", source="handled", target="finished")])
    for key in ("left", "right"):
        graph.nodes.extend([
            Node(id=key, kind="subprocess", body=Workflow(schema_version=schema,
                nodes=[Node(id=f"{key}_work", kind="timer", config={"delay_seconds": 5})], flows=[])),
            Node(id=f"{key}_timer", kind="timer_boundary", cancel_activity=False, config={"delay_seconds": 2}),
            Node(id=f"{key}_end", kind="end")])
        graph.flows.extend([
            Flow(id=f"{key}_start", source="start", target=key),
            Flow(id=f"{key}_attachment", source=key, target=f"{key}_timer"),
            Flow(id=f"{key}_handle", source=f"{key}_timer", target="pair"),
            Flow(id=f"{key}_finish", source=key, target=f"{key}_end")])
    run_id = await launch(owner, graph)
    await armed(db, run_id, "left_work")
    await armed(db, run_id, "right_work")
    clock = begins + timedelta(seconds=2)
    await armed(db, run_id, "handled")
    clock = begins + timedelta(seconds=5)
    for _ in range(12):
        await process_service.refresh_run(run_id)
    before = (await inspect_run(run_id, owner.id))["node_statuses"]
    assert before["left"] == before["right"] == "waiting"
    assert "left_end" not in before and "right_end" not in before
    clock = begins + timedelta(seconds=12)
    assert (await finish_run(db, run_id)).status == "success"
    after = (await inspect_run(run_id, owner.id))["node_statuses"]
    assert after["left_end"] == after["right_end"] == "success"


@pytest.mark.asyncio
async def test_unused_boundary_attachment_is_not_a_predecessor_of_an_implicit_join(db, native, monkeypatch):
    owner, _ = native
    begins = clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = boundary_workflow()
    reminder = graph.node("reminder")
    reminder.cancel_activity = False
    reminder.config = {"delay_seconds": 2}
    graph.nodes.append(Node(id="peer", kind="timer", config={"delay_seconds": 3}))
    graph.flows.extend([Flow(id="start_peer", source="start", target="peer"),
        Flow(id="finish_peer", source="peer", target="expired")])
    run_id = await launch(owner, graph)
    await armed(db, run_id, "inner_wait")
    await armed(db, run_id, "peer")
    for seconds in (2, 3):
        clock = begins + timedelta(seconds=seconds)
        for _ in range(14):
            await process_service.refresh_run(run_id)
    statuses = (await inspect_run(run_id, owner.id))["node_statuses"]
    assert statuses["activity"] == "waiting" and statuses["expired"] == "success"
    clock = begins + timedelta(seconds=10)
    assert (await finish_run(db, run_id)).status == "success"


@pytest.mark.asyncio
async def test_interrupting_boundary_stops_every_instance_then_takes_its_own_flow(db, native, monkeypatch):
    owner, _ = native
    begins = clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = boundary_workflow(parallel=True)
    graph.nodes.extend([Node(id="unrelated", kind="timer", config={"delay_seconds": 8}), Node(id="unrelated_end", kind="end")])
    graph.flows.extend([Flow(id="start_unrelated", source="start", target="unrelated"),
        Flow(id="finish_unrelated", source="unrelated", target="unrelated_end")])
    run_id = await launch(owner, graph)

    async def state():
        return await inspect_run(run_id, owner.id)

    for _ in range(18):
        await process_service.refresh_run(run_id)
        pending = [node for node in (await state())["nodes"] if node["node_key"] == "inner_wait"]
        if len(pending) == 2 and all(node["status"] == "waiting" for node in pending):
            break
    else:
        pytest.fail("Both instances must be active before the boundary triggers")
    clock = begins + timedelta(seconds=4)
    for _ in range(18):
        await process_service.refresh_run(run_id)
        statuses = (await state())["node_statuses"]
        if statuses.get("expired") == "success":
            break
    assert statuses["activity"] == "cancelled"
    assert statuses["expired"] == "success" and "complete" not in statuses
    assert statuses["unrelated"] == "waiting"
    assert [node["status"] for node in (await state())["nodes"] if node["node_key"] == "inner_wait"] == ["cancelled", "cancelled"]
    clock = begins + timedelta(seconds=8)
    assert (await finish_run(db, run_id)).status == "success"
    assert (await state())["node_statuses"]["unrelated_end"] == "success"


@pytest.mark.asyncio
async def test_interrupting_boundary_waits_for_attached_work_to_stop_across_restart(db, native, monkeypatch):
    owner, _ = native
    owner_id = owner.id
    begins = clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    run_id = await launch(owner, boundary_workflow(work=True))
    for _ in range(12):
        await process_service.refresh_run(run_id)
        work_id = await db.scalar(select(ProcessNodeAttempt.work_id).join(ProcessNodeRun)
            .where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "activity"))
        if work_id is not None:
            break
    assert work_id is not None
    work = await work_service.get_by_id(work_id)
    work.lease_token = uuid4()
    await db.commit()
    clock = begins + timedelta(seconds=4)
    for _ in range(8):
        await process_service.refresh_run(run_id)
    pending = (await inspect_run(run_id, owner_id))["node_statuses"]
    assert pending["activity"] == "cancelling" and pending["reminder"] == "waiting"
    assert "expired" not in pending
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    work = await work_service.get_by_id(work_id)
    work.lease_token = None
    await db.commit()
    result = await finish_run(db, run_id, complete_attempt=lambda _: False)
    assert result.status == "success"
    final = (await inspect_run(run_id, owner_id))["node_statuses"]
    assert final["activity"] == "cancelled" and final["expired"] == "success"
    assert "complete" not in final
