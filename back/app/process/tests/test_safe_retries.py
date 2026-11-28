"""Qualify continuation and simulation at their durable admission boundaries."""

from uuid import UUID

import pytest
from sqlalchemy import func, select

from app.lab import process_evaluation as lab
from app.process import process_service
from app.process.bpmn import MANAGER_ACTOR, Flow, Node, Workflow
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_definitions import create, delete_revision, update
from app.process.retry_planning import retry_plan
from app.process.values import Variable

from .test_native_bpmn import finish_run, native as native


@pytest.mark.asyncio
async def test_resume_completed_work_from_failed_calculation_on_reviewed_revision(db, native):
    owner, _ = native
    stage = Variable(name="stage", type="int", nullable=False)
    answer = Variable(name="answer", type="int", nullable=False)
    graph = Workflow(schema_version="galaris.bpmn/v2", variables=[stage, answer], nodes=[
        Node(id="begin", kind="start"), Node(id="prepare", kind="task", outputs=["stage"],
            config={"prompt": "Prepare synthetic work"}), Node(id="calculate", kind="code", inputs=["stage"],
            outputs=["answer"], config={"code": "return 1 / 0", "dataset_code": True}),
        Node(id="end", kind="end", outputs=["answer"])], flows=[Flow(id=f"next_{source}", source=source, target=target)
            for source, target in [("begin", "prepare"), ("prepare", "calculate"), ("calculate", "end")]])
    definition = await create(actor_agent_id=owner.id, title="Calculate a synthetic result", graph=graph)
    started = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    source = await finish_run(db, started.run_id, result={"stage": {"type": "int", "value": 9}})
    assert source.status == "error", source.error_message
    repeated, stale = await retry_plan(source, owner.id)
    assert repeated == ["prepare"] and stale is not None and stale.node_key == "calculate"

    graph.nodes[2].config["code"] = 'return {"answer": stage + 1}'
    await update(definition.code, owner.id, expected_revision=1, graph=graph)
    with pytest.raises(ValueError, match="revision changed"):
        await process_service.launch_retry(source, agent_id=owner.id, workflow_id=definition.code,
            idempotency_key="synthetic-stale-continuation", checkpoint=stale)
    _, checkpoint = await retry_plan(source, owner.id)
    assert checkpoint is not None and checkpoint.revision == 2
    retry = await process_service.launch_retry(source, agent_id=owner.id, workflow_id=definition.code,
        idempotency_key="synthetic-continuation", checkpoint=checkpoint)
    graph.nodes[2].config["code"] = 'return {"answer": stage + 2}'
    assert (await update(definition.code, owner.id, expected_revision=2, graph=graph))["revision"] == 3
    assert await process_service.admitted_retry_checkpoint(source, "synthetic-continuation") == checkpoint
    replay = await process_service.launch_retry(source, agent_id=owner.id, workflow_id=definition.code,
        idempotency_key="synthetic-continuation", checkpoint=checkpoint)
    assert replay.run_id == retry.run_id != source.id
    await process_service.process_start_jobs(engine_code="galaris")
    completed = await finish_run(db, retry.run_id)
    assert completed.status == "success", completed.error_message
    assert completed.output == {"answer": {"type": "int", "value": 10}}
    nodes = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == retry.run_id)
        .order_by(ProcessNodeRun.admission_order)))
    assert nodes == ["calculate", "end"]
    assert (await db.get(ProcessRun, source.id)).status == "error"


@pytest.mark.asyncio
async def test_lab_simulates_human_reply_and_service_effect_on_current_graph(db, native, monkeypatch):
    from unittest.mock import AsyncMock
    from app.connection import Connection
    from app.connection.facade import set_connection_function_state
    from app.services import ServiceModel

    owner, _ = native
    service = await db.scalar(select(ServiceModel).where(ServiceModel.code == "process"))
    connection = Connection(agent_id=owner.id, service_id=service.id, active=True)
    db.add(connection)
    await db.flush()
    await set_connection_function_state(connection.id, "process_start", "enabled")
    graph = Workflow(schema_version="galaris.bpmn/v2", variables=[Variable(name="result", type="string", nullable=False,
        default={"type": "string", "value": "approved"})], nodes=[Node(id="start", kind="start"),
        Node(id="approve", kind="if", config={"mode": "human", "actor": MANAGER_ACTOR, "prompt": "Approve the synthetic case?"}),
        Node(id="effect", kind="tool_call", config={"tool": "file_create"}), Node(id="approved", kind="end", outputs=["result"]),
        Node(id="declined", kind="end")], flows=[Flow(id="review", source="start", target="approve"),
            Flow(id="positive", source="approve", target="effect", condition="decision"), Flow(id="negative", source="approve", target="declined"),
            Flow(id="confirmed", source="effect", target="approved")])
    definition = await create(actor_agent_id=owner.id, title="Synthetic approval", graph=graph)
    dataset = await lab.create_synthetic_dataset(owner.id, agent_id=owner.id, title="Synthetic responses", invocation_key="simulation-data", cases=[
        lab.ProcessCaseInput(input={}, responses={"approve": {"decision": True}},
            simulation_context=lab.EditorSimulationContext(start_event_id="start"),
            expected={"result": {"type": "string", "value": "newer"}}),
        lab.ProcessCaseInput(input={}, responses={"approve": {"decision": {"type": "bool", "value": False}}}, expected={}),
    ])
    campaign = await lab.start_campaign(owner.id, agent_id=owner.id, code=definition.code, dataset_id=UUID(dataset["dataset_id"]),
        title="Synthetic campaign", invocation_key="simulation-campaign", mode="simulation")
    campaign.execution_profile = {"mode": "simulation", "revisions": {definition.code: 1}}
    graph.variables[0].default = graph.variables[0].default.model_copy(update={"value": "newer"})
    await update(definition.code, owner.id, expected_revision=1, graph=graph)
    await delete_revision(definition.code, owner.id, 1)
    live = AsyncMock(side_effect=AssertionError("Simulation dispatched a real Process"))
    monkeypatch.setattr(lab, "launch_current", live)
    await lab.tick()
    observed = await lab.inspect_campaign(campaign.id, owner.id)
    assert observed["status"] == "completed" and observed["mode"] == "simulation" and observed["definition_revision"] == 2
    first, second = observed["items"]
    assert first["run_id"] is None and second["run_id"] is None
    assert first["evidence"]["exact_check"] is True and second["evidence"]["exact_check"] is True
    assert [step["node"] for step in first["evidence"]["steps"]] == ["start", "approve", "effect", "approved"]
    assert [step["node"] for step in second["evidence"]["steps"]] == ["start", "approve", "declined"]
    live.assert_not_awaited()


@pytest.mark.asyncio
async def test_resume_after_confirmed_service_refusal_never_replays_the_previous_task(db, native):
    from app.connection import Connection
    from app.connection.facade import set_connection_function_state
    from app.document import Document
    from app.services import ServiceModel

    owner, _ = native
    service = await db.scalar(select(ServiceModel).where(ServiceModel.code == "file_sharing"))
    connection = Connection(agent_id=owner.id, service_id=service.id, active=True)
    db.add(connection)
    await db.flush()
    await set_connection_function_state(connection.id, "file_create", "disabled")
    stage = Variable(name="stage", type="int", nullable=False)
    title = "Synthetic result of resumed Service"
    graph = Workflow(schema_version="galaris.bpmn/v2", variables=[stage], nodes=[
        Node(id="begin", kind="start"),
        Node(id="prepare", kind="task", outputs=["stage"], config={"prompt": "Prepare a synthetic number"}),
        Node(id="write", kind="tool_call", config={"tool": "file_create", "external_output": {}, "tool_arguments": {
            "path": "data://", "name": title, "content": '{"synthetic": true}'}}),
        Node(id="end", kind="end", outputs=["stage"]),
    ], flows=[Flow(id=f"next_{source}", source=source, target=target)
        for source, target in [("begin", "prepare"), ("prepare", "write"), ("write", "end")]])
    definition = await create(actor_agent_id=owner.id, title="Synthetic Service workflow", graph=graph)
    started = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    failed = await finish_run(db, started.run_id, result={"stage": {"type": "int", "value": 7}})
    assert failed.status == "error"
    attempt = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
        ProcessNodeRun.run_id == failed.id, ProcessNodeRun.node_key == "write"))
    assert attempt.status == "failed" and attempt.receipt["status"] == "rejected"
    count = select(func.count()).select_from(Document).where(Document.title == title)
    assert await db.scalar(count) == 0
    repeated, checkpoint = await retry_plan(failed, owner.id)
    assert repeated == ["prepare"] and checkpoint is not None and checkpoint.node_key == "write"
    await set_connection_function_state(connection.id, "file_create", "enabled")
    retry = await process_service.launch_retry(failed, agent_id=owner.id, workflow_id=definition.code, checkpoint=checkpoint)
    await process_service.process_start_jobs(engine_code="galaris")
    resumed = await finish_run(db, retry.run_id)
    assert resumed.status == "success", resumed.error_message
    assert resumed.output == {"stage": {"type": "int", "value": 7}}
    assert await db.scalar(count) == 1
    nodes = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == resumed.id)
        .order_by(ProcessNodeRun.admission_order)))
    assert nodes == ["write", "end"] and failed.status == "error"
