"""Participants see durable evidence; only launchers and Process administrators control runs."""

from app.share import set_grant

from uuid import UUID, uuid4
from datetime import datetime, timedelta, timezone
import json

import pytest
from sqlalchemy import select

from app.agent import Agent
from app.connection import Connection
from app.process import process_service
from app.process.bpmn import Actor, Node
from app.process.wait_events import ProcessSignal, signal_run
from app.process.dbadmin import _backfill_run_participants
from app.process.mcp import process_admin_list_runs
from app.process.resource_facade import read_process_run_resource
from app.process.native_definitions import create, update
from app.process.native_runs import inspect_run, list_runs, control_run, inspect_occurrence, run_metrics, children
from app.process.models import ProcessRun, ProcessNodeRun, ProcessNodeAttempt
from app.services import McpToolContext, ServiceModel
from core.user import UserModel
from core.user import HumanActor

from .test_native_bpmn import native as native, graph, finish_run
from .test_wait_events import armed, delivery_node, workflow


def test_participation_uses_nested_execution_defaults_and_used_roles_only():
    from app.process.run_participants import participant_agents
    snapshot = {"definition": {"graph": {"execution_agent_id": 2, "actors": [], "nodes": [
        {"kind": "for", "body": {"actors": [{"id": "unused", "kind": "agent", "agent_id": 9}],
            "nodes": [{"kind": "task", "config": {}}]}},
        {"kind": "while", "body": {"execution_agent_id": 3, "actors": [
            {"id": "assigned", "kind": "agent", "agent_id": 4}, {"id": "person", "kind": "human", "user_id": 5}],
            "nodes": [{"kind": "task"}, {"kind": "task", "config": {"actor": "assigned"}},
                {"kind": "if", "config": {"actor": "person"}}]}},
    ]}}}
    assert participant_agents(snapshot, 1) == [1, 2, 3, 4]


@pytest.mark.asyncio
async def test_run_list_exposes_bounded_result_and_prioritizes_error(db, native):
    owner, _ = native
    definition = await create(actor_agent_id=owner.id, title="Synthetic result preview", graph=graph())
    identity = (await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})).run_id
    run = await db.get(ProcessRun, identity)
    for output, error_message, error_code, expected in [
        (None, None, None, ""),
        ({"résultat": "Synthetic completed work"}, None, None, '{"résultat": "Synthetic completed work"}'),
        ({"result": "Partial output"}, "Synthetic failure\nRetry later", "synthetic_error", "Synthetic failure\nRetry later"),
        (None, None, "synthetic_error", "synthetic_error"),
        ({"result": "x" * 2000}, None, None, ('{"result": "' + "x" * 2000)[:1199] + "…"),
    ]:
        run.output, run.error_message, run.error_code = output, error_message, error_code
        await db.commit()
        page = await list_runs(owner.id, code=definition.code)
        assert page["total"] == 1
        assert page["items"][0]["id"] == str(identity)
        assert page["items"][0]["result_preview"] == expected
        assert (await inspect_run(identity, owner.id))["output"] == output


@pytest.mark.asyncio
@pytest.mark.parametrize("started", [False, True])
async def test_run_list_exposes_actual_execution_times(db, native, started):
    owner, _ = native
    definition = await create(actor_agent_id=owner.id, title="Synthetic run timing", graph=graph())
    identity = (await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})).run_id
    run = await db.get(ProcessRun, identity)
    start = datetime(2026, 1, 1, 12, 0, tzinfo=timezone.utc)
    run.started_at = start if started else None
    run.finished_at = start + timedelta(seconds=65) if started else None
    run.status = "success" if started else "queued"
    await db.commit()
    item = (await list_runs(owner.id, code=definition.code))["items"][0]
    assert item["started_at"] == (start.isoformat() if started else None)
    assert item["finished_at"] == ((start + timedelta(seconds=65)).isoformat() if started else None)


@pytest.mark.asyncio
async def test_process_sharing_and_revocable_dedicated_admin_apply_to_every_run_read(db, native, tmp_path):
    from app.file_share import ResourceContext, resource_info, resource_list, resource_read, resource_write, resource_move, materialize_resource, list_schemes
    owner, participant = native
    observer = Agent(title_id=owner.title_id, code=f"observer-{uuid4().hex}", first_name="Observer", last_name="Example", agent_driver="internal")
    human = UserModel(email=f"synthetic-launcher-{uuid4().hex}@example.invalid", hashed_password="synthetic", is_active=True)
    db.add_all([observer, human]); await db.flush()
    owner.user_id = participant.user_id = human.id
    value = graph()
    value.actors = [Actor(id="worker", name="Assigned role", kind="agent", agent_id=participant.id),
        Actor(id="unused", name="Unused role", kind="agent", agent_id=observer.id)]
    value.nodes[1].config["actor"] = "worker"
    definition = await create(actor_agent_id=owner.id, title="Synthetic scoped progress", graph=value)
    await set_grant(definition.share_id, "agent", participant.id, False)
    await db.commit()
    run_id = (await process_service.start_process(agent_id=owner.id, workflow_id=definition.code,
        input_data={}, requester_user_id=human.id)).run_id
    run = await db.get(ProcessRun, run_id)
    assert run.launch_snapshot["participant_agents"] == sorted([owner.id, participant.id])
    uri = f"galaris://processes/runs/{run_id}"
    runs_uri = "galaris://processes/runs/"
    file_ctx = ResourceContext(agent_id=participant.id, runtime="internal")
    schemes = [scheme.scheme for scheme in await list_schemes(file_ctx)]
    assert "processus" not in schemes and schemes.count("galaris") == 1
    info = await resource_info(file_ctx, uri)
    assert info.uri == uri and set(info.capabilities) == {"info", "read", "copy"}
    snapshot = json.loads((await resource_read(file_ctx, uri, max_chars=200_000)).content)
    assert snapshot["id"] == str(run_id) and snapshot["resource_uri"] == uri and snapshot["status"] == "queued"
    partial = await resource_read(file_ctx, uri, max_chars=20)
    assert partial.next_offset == 20 and partial.total > partial.end
    first_nodes = json.loads((await resource_read(file_ctx, uri, selector="/nodes/1")).content)
    assert first_nodes["nodes"] == snapshot["nodes"]
    later_events = json.loads((await resource_read(file_ctx, uri,
        selector=f"/events/{snapshot['event_cursor']}")).content)
    assert all(event["id"] > snapshot["event_cursor"] for event in later_events["events"])
    with pytest.raises(PermissionError, match="read-only"):
        await resource_write(file_ctx, uri, b"{}")
    with pytest.raises(PermissionError, match="cannot be moved"):
        await resource_move(file_ctx, uri, "file://")
    exported = await materialize_resource(file_ctx, uri, tmp_path / "run.json", max_bytes=200_000)
    assert exported.uri == uri and json.loads((tmp_path / "run.json").read_text())["id"] == str(run_id)
    with pytest.raises(ValueError, match="byte limit"):
        await materialize_resource(file_ctx, uri, tmp_path / "oversized.json", max_bytes=1)
    assert not (tmp_path / "oversized.json").exists()
    assert snapshot["operational"]["phase"] == "queued"
    assert (await list_runs(participant.id))["total"] == 1
    assert [item.uri for item in (await resource_list(file_ctx, runs_uri)).entries] == [uri]
    assert not (await inspect_run(run_id, participant.id))["can_control"]
    with pytest.raises(PermissionError):
        await control_run(run_id, participant.id, "pause")
    # Changing the definition cannot grant another agent access to an existing run.
    value.nodes[1].config["actor"] = "unused"
    await update(definition.code, owner.id, expected_revision=1, graph=value)
    await process_service.process_start_jobs(engine_code="galaris")
    await process_service.refresh_run(run_id)
    await db.refresh(run)
    occurrence = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id).order_by(ProcessNodeRun.admission_order.desc()))
    assert (await list_runs(observer.id))["total"] == 0
    denied_ctx = ResourceContext(agent_id=observer.id, runtime="internal")
    assert (await resource_list(denied_ctx, runs_uri)).entries == []
    for operation in (lambda: resource_read(denied_ctx, uri), lambda: resource_read(denied_ctx, uri, selector="/nodes/1"),
                      lambda: resource_info(denied_ctx, uri),
                      lambda: inspect_run(run_id, observer.id), lambda: inspect_occurrence(run_id, occurrence.id, observer.id),
                      lambda: run_metrics(run_id, observer.id), lambda: children(run_id, observer.id)):
        with pytest.raises(PermissionError):
            await operation()
    global_tool = await db.scalar(select(ServiceModel).where(ServiceModel.code == "service"))
    global_connection = Connection(agent_id=observer.id, service_id=global_tool.id, active=True)
    db.add(global_connection)
    await db.flush()
    from app.connection.facade import set_management_scope
    await set_management_scope(global_connection.id, "all", authorized=True)
    with pytest.raises(PermissionError):
        await resource_read(denied_ctx, uri)
    tool = await db.scalar(select(ServiceModel).where(ServiceModel.code == "process"))
    connection = Connection(agent_id=observer.id, service_id=tool.id, active=True)
    db.add(connection); await db.commit()
    with pytest.raises(PermissionError):
        await inspect_run(run_id, observer.id)
    await set_management_scope(connection.id, "all", authorized=True)
    assert (await inspect_run(run_id, observer.id))["can_control"]
    assert (await resource_read(denied_ctx, uri)).uri == uri
    assert (await list_runs(observer.id))["total"] == 1
    admin_ctx = McpToolContext(agent_id=observer.id, runtime="internal")
    assert [item.uri for item in (await resource_list(denied_ctx, runs_uri)).entries] == [uri]
    assert [item["id"] for item in await process_admin_list_runs(admin_ctx)] == [str(run_id)]
    await control_run(run_id, observer.id, "pause")
    connection.active = False
    await db.commit()
    with pytest.raises(PermissionError):
        await inspect_run(run_id, observer.id)
    with pytest.raises(PermissionError):
        await resource_read(denied_ctx, uri)
    assert (await resource_list(denied_ctx, runs_uri)).entries == []
    with pytest.raises(PermissionError):
        await process_admin_list_runs(admin_ctx)
    # Legacy runs get the same frozen projection, without altering their graph.
    frozen = run.launch_snapshot["definition"]
    run.launch_snapshot = {key: item for key, item in run.launch_snapshot.items() if key != "participant_agents"}
    await db.commit()
    await _backfill_run_participants(db); await db.commit()
    await _backfill_run_participants(db); await db.commit()
    assert run.launch_snapshot["participant_agents"] == sorted([owner.id, participant.id])
    assert run.launch_snapshot["definition"] == frozen


@pytest.mark.asyncio
async def test_agent_run_resource_shows_the_latest_reached_milestone_and_wait(db, native):
    from app.file_share import ResourceContext, resource_read

    owner, _ = native
    value = workflow(
        Node(id="received", kind="event_none", title="Request received"),
        Node(id="reviewed", kind="event_none", title="Request reviewed"), delivery_node(),
        edges=(("start", "received"), ("received", "reviewed"), ("reviewed", "delivery"), ("delivery", "end")),
    )
    definition = await create(actor_agent_id=owner.id, title="Synthetic milestone workflow", graph=value)
    run_id = (await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})).run_id
    ctx = ResourceContext(agent_id=owner.id, runtime="internal")
    uri = f"galaris://processes/runs/{run_id}"

    async def read_operational():
        result = await resource_read(ctx, uri, max_chars=20_000)
        return json.loads(result.content)["operational"]

    assert (await read_operational())["last_milestone"] is None
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, run_id, "delivery")
    occurrence = await db.scalar(select(ProcessNodeRun).where(
        ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "reviewed"))

    value.node("reviewed").title = "Title in a future revision"
    await update(definition.code, owner.id, expected_revision=1, graph=value)

    waiting = await read_operational()
    milestone = {"node_key": "reviewed", "title": "Request reviewed", "occurrence_id": str(occurrence.id),
        "reached_at": occurrence.finished_at.isoformat(), "body_path": []}
    assert waiting["last_milestone"] == milestone
    assert waiting["phase"] == "waiting"
    assert waiting["activities"][0]["node_key"] == "delivery"
    first_page = await inspect_run(run_id, owner.id, page_size=1)
    assert first_page["nodes"][0]["node_key"] == "start"
    assert first_page["operational"]["last_milestone"] == milestone

    await signal_run(run_id, owner.id, ProcessSignal(
        event_id=uuid4(), name="order.delivered", correlation="order-42"))
    assert (await finish_run(db, run_id)).status == "success"
    completed = await read_operational()
    assert completed["last_milestone"] == milestone
    assert completed["activities"] == []


@pytest.mark.asyncio
async def test_operational_progress_explains_human_wait_pause_resume_and_complete_stop(db, native):
    owner, _ = native
    definition = await create(actor_agent_id=owner.id, title="Synthetic observable workflow", graph=graph())
    run_id = (await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})).run_id
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(4):
        await process_service.refresh_run(run_id)
    occurrence = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "work"))
    attempt = await db.scalar(select(ProcessNodeAttempt).where(ProcessNodeAttempt.node_run_id == occurrence.id))
    from app.work import work_service
    work = await work_service.get_by_id(attempt.work_id)
    work_service.suspend(work, work_service.PAUSE_APPROVAL)
    await db.commit()
    async def read_progress():
        return await read_process_run_resource(run_id, actor_agent_id=owner.id)

    authorized_view = await read_progress()
    assert authorized_view["operational"]["activities"][0]["kind"] == "authorization"
    work_service.release(work, work_service.PAUSE_APPROVAL)
    occurrence.context = {**occurrence.context, "activity_question": {"status": "pending", "question": "Which invented value?", "user_id": 17}}
    await db.commit()
    snapshot = await read_progress()
    assert snapshot["operational"]["phase"] == "waiting"
    assert snapshot["operational"]["activities"][0]["question"] == "Which invented value?"
    assert snapshot["operational"]["progress"]["completed"] >= 1
    key = uuid4()
    paused = await control_run(run_id, owner.id, "pause", command_key=key)
    assert await control_run(run_id, owner.id, "pause", command_key=key) == paused
    assert (await read_progress())["operational"]["phase"] == "paused"
    await control_run(run_id, owner.id, "resume")
    assert (await read_progress())["operational"]["phase"] == "waiting"
    await process_service.cancel_run(run_id)
    for _ in range(4):
        await process_service.refresh_run(run_id)
    stopped = await read_progress()
    assert stopped["status"] == "cancelled"
    assert stopped["operational"]["available_actions"] == []
    assert stopped["operational"]["activities"] == []
    with pytest.raises(ValueError, match="terminal"):
        await control_run(run_id, owner.id, "resume")
