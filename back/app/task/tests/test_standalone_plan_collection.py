"""Transfer a produced, authoritative collection inventory to the Rust scheduler."""

import asyncio
import json
from datetime import UTC, datetime, timedelta
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.contracts import ExecutionResult
from app.document.data import service as datasets
from app.document.models import Document, DocumentRevision
from app.file_share import ResourceContext, resource_create
from app.llm.models import LLMCall
from app.task import native_plan, task_service
from app.task.file_links import complete_task_file_link
from app.task.models import Task, TaskAttempt, TaskFileLinkRepair, TaskStatus
from app.task.task_service import submission_identity
from app.task.tests.test_standalone_plan import ledger, scheduler, settled, submit
from app.task.tests.test_standalone_task_worker import SyntheticAgent, configure_agent, event
from core.database import get_db_session
from core.http.tests.test_native_http import _standalone
from core.settings import settings

FLAG = "GALARIS_QUALIFY_STANDALONE_COLLECTION_PLAN"
SECOND_WAVE_JOURNEYS = {"second_wave", "second_wave_owner_revoked", "second_wave_revision_changed",
                        "second_wave_workset_missing", "closure_requires_file"}
OBJECTIVE = "Summarize the known entries in the activity inventory."
SPEC = {"inventory_objective": "<p>Capture all known entries.</p>", "inventory_tools": ["file_create", "file_read"],
        "item_objective": "<p>Describe exactly one entry in plain text.</p>"}
ITEMS = [
    {"key": "alpha", "label": "Alpha", "inputs": {"detail": "A bird seed exchange"}},
    {"key": "beta", "label": "Beta", "inputs": {"detail": "A community tree walk"}},
    {"key": "gamma", "label": "Gamma", "inputs": {"detail": "A flower swap"}},
    {"key": "delta", "label": "Delta", "inputs": {"detail": "A seedling workshop"}},
]


async def historical_discovery(
    factory: async_sessionmaker[AsyncSession], agent: SyntheticAgent, journey: str,
) -> tuple[UUID, UUID, UUID, str, dict[str, object]]:
    async with _standalone(settings.POSTGRES_DB) as http:
        root = await submit(http, agent, OBJECTIVE)
    group, discovery, lease, operation = uuid4(), uuid4(), uuid4(), uuid4()
    step = {"label": "Activities", "objective": "<p>Summarize the finite collection.</p>", "collection": SPEC,
            "steps": [], "tools": [], "organization": "direct", "effort": "standard"}
    discovery_step = {"label": "Collect the inventory", "objective": SPEC["inventory_objective"],
                      "tools": SPEC["inventory_tools"], "steps": [], "effort": "standard"}
    clock = datetime.now(UTC)
    async with factory.begin() as db:
        current = await db.get(Task, root)
        assert current and current.data
        scope, objective = current.data["execution_scope"], current.objective
        current.status, current.lease_token, current.lease_expires_at = TaskStatus.PLAN, lease, clock + timedelta(minutes=2)
        current.lease_owner, current.attempt_count = "historical-collection-worker", 1
        db.add(TaskAttempt(task_id=root, attempt_number=1, phase="PLAN", status="CLAIMED", lease_token=lease,
                           worker_id="historical-collection-worker", started_at=clock, data={"base_cost": 0.0}))
        await db.flush()
        revision = current.revision
        await db.execute(text("UPDATE params SET value='2' WHERE name='TASK_PLAN_MAX_LEAVES'"))
    assert await native_plan.install(root, lease, revision, objective, 0.0, 0.0,
                                     {"steps": [step], "cursor": 0, "brief": {"objective": objective}},
                                     {"version": 2, "requires_document": False, "requires_file": False,
                                      "requires_delivery": False}) == "installed"
    async with factory.begin() as db:
        current = await db.get(Task, root)
        assert current and current.data
        current.paused = True
        current.data = {**current.data, "pause_reasons": ["plan"]}
        current.lease_token = current.lease_expires_at = current.lease_owner = None
        attempt = (await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == root))).one()
        assert attempt.data and attempt.data["native_plan_graph"]
        attempt.status, attempt.finished_at = "WAITING_CHILDREN", clock
        fields = {"agent_id": agent.agent, "requester_user_id": agent.owner, "created_by": agent.owner,
                  "ai": True, "objective_media_type": "text/html", "effort": "standard"}
        db.add(Task(id=group, parent_id=root, label=step["label"], objective=step["objective"], **fields,
                    status=TaskStatus.PLAN, paused=True, data={"plan_step": 0, "pause_reasons": ["plan"],
                    "execution_scope": scope}, plan={"steps": [discovery_step], "cursor": 0, "collection": SPEC,
                                                     "item_tools": [], "item_organization": "direct"}))
        await db.flush()
        db.add(Task(id=discovery, parent_id=group, label=discovery_step["label"], objective=discovery_step["objective"],
                    **fields, status=TaskStatus.EXEC, data={"plan_step": 0, "plan_tools": SPEC["inventory_tools"],
                                                          "execution_scope": scope}))

    entries = [] if journey.startswith("empty_") else ITEMS[:2] if journey == "lost_item_ack" else ITEMS
    manifest = {"schema_version": "galaris.collection/v1", "collection_task": f"galaris://task/{group}",
                "complete": True, "item_count": len(entries), "items": entries}
    async with get_db_session():
        result = await resource_create(ResourceContext(agent.agent, "internal", discovery), "data://",
                                       json.dumps(manifest).encode(), name="Activities", operation_id=operation)
    assert result.uri.startswith("data://") and result.revision == 1
    async with factory() as db:
        repair = (await db.scalars(select(TaskFileLinkRepair).where(TaskFileLinkRepair.task_id == discovery))).one()
        assert repair.operation_uuid == operation
    if journey != "missing_workset":
        await complete_task_file_link(discovery, result.uri, "Activities", result.revision, "internal",
                                      operation_id=operation)
    if journey == "changed_revision":
        async with get_db_session() as db:
            await datasets.replace(UUID(result.uri.removeprefix("data://")), agent.agent,
                                   content=json.dumps({**manifest, "items": list(reversed(ITEMS))}), expected_revision=1)
            await db.commit()
    if journey == "owner_revoked":
        async with factory.begin() as db:
            await db.execute(text("UPDATE documents SET owner_agent_id=NULL, owner_user_id=:owner WHERE id=:dataset"),
                             {"owner": agent.owner, "dataset": UUID(result.uri.removeprefix("data://"))})
    async with factory.begin() as db:
        finished = await db.get(Task, discovery)
        assert finished and finished.data
        finished.status = TaskStatus.SUCCESS
        finished.attempt_count = 1
        finished.set_execution_result(ExecutionResult(prompt=SPEC["inventory_objective"],
            result=json.dumps({"inventory_uri": result.uri}), success=True, tools_used=["file_create"]))
        db.add(TaskAttempt(task_id=discovery, attempt_number=1, phase="EXEC", status="SUCCESS", lease_token=uuid4(),
                           worker_id="historical-collection-worker", started_at=clock, finished_at=clock))
        ready = await db.get(Task, group)
        assert ready and task_service.is_paused_for(ready, task_service.PAUSE_PLAN)
        assert not task_service.release(ready, task_service.PAUSE_PLAN)
        # Older Python Task rows encode the absence of chat messages as
        # JSON null, not SQL NULL. Leave the persisted shape untouched.
        assert await db.scalar(text("SELECT count(*) FROM tasks WHERE id IN (:group,:discovery)"
                                    " AND messages = 'null'::jsonb"), {"group": group, "discovery": discovery}) == 2
    return root, group, discovery, result.uri, manifest


@pytest.mark.asyncio
@pytest.mark.parametrize("journey", ["lost_item_ack", "missing_workset", "changed_revision", "owner_revoked",
                                     *sorted(SECOND_WAVE_JOURNEYS)])
async def test_standalone_runs_bounded_verified_collection_waves(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, monkeypatch: pytest.MonkeyPatch,
    journey: str,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    root, group, discovery, uri, manifest = await historical_discovery(committed_database, agent, journey)
    unrelated = None
    if journey == "second_wave":
        async with _standalone(settings.POSTGRES_DB) as http:
            unrelated = await submit(http, agent, "Keep the separate activity list for later.")
        async with committed_database.begin() as db:
            held = await db.get(Task, unrelated)
            assert held
            held.status = TaskStatus.PLAN
            task_service.suspend(held, task_service.PAUSE_USER)
    monkeypatch.setenv("APP_ENV", "test")
    if journey == "lost_item_ack":
        monkeypatch.setenv(FLAG, "1")
    else:
        monkeypatch.delenv(FLAG, raising=False)
    seen: list[str] = []
    reached = asyncio.Event()
    release = asyncio.Event()
    third_reached = asyncio.Event()
    third_release = asyncio.Event()
    root_synthesis_reached = asyncio.Event()
    root_synthesis_release = asyncio.Event()

    async def responses(request: web.Request) -> web.Response:
        assert request.headers.get("Authorization") == "Bearer synthetic-standalone-key"
        body = await request.json()
        assert body["stream"] is True and "tools" not in body
        index = len(seen)
        objective = body["input"][-1]["content"]
        seen.append(objective)
        if index == 0:
            reached.set()
            await release.wait()
        if index == 2:
            third_reached.set()
            await third_release.wait()
        answer = f"Verified activity {index + 1}."
        if "Completed leaf results:" in objective:
            if OBJECTIVE in objective:
                root_synthesis_reached.set()
                await root_synthesis_release.wait()
                answer = "The complete activity inventory has four verified entries."
            else:
                answer = "The four collection reports have been grouped."
        return web.Response(body=event({"type": "response.output_text.delta", "output_index": 0,
                                       "delta": answer}) + event({
            "type": "response.completed",
            "response": {"id": f"resp_synthetic_collection_{index}", "status": "completed", "output": [],
                         "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12,
                                   "input_tokens_details": {"cached_tokens": 3}}},
        }), content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(app)
    await runner.setup()
    checkpoint_barrier = committed_database()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        keys = [submission_identity(agent.agent, f"collection:{group}:item:{item['key']}") for item in ITEMS]
        dataset = UUID(uri.removeprefix("data://"))
        async with scheduler() as (worker, _http):
            if journey != "lost_item_ack" and journey not in SECOND_WAVE_JOURNEYS:
                await asyncio.sleep(.8)
                async with committed_database() as db:
                    current = await db.get(Task, group)
                    assert current and current.plan and "inventory" not in current.plan
                    assert list(await db.scalars(select(Task.id).where(Task.parent_id == group))) == [discovery]
                assert not seen
                return

            try:
                async with asyncio.timeout(8):
                    await reached.wait()
            except TimeoutError:
                async with committed_database() as db:
                    old = await db.get(Task, group)
                    children = list(await db.scalars(select(Task.id).where(Task.parent_id == group)))
                assert old and old.plan
                raise AssertionError(f"No native item request: collection cursor={old.plan['cursor']}, "
                                     f"items={len(children) - 1}, provider requests={len(seen)}") from None
            # First-wave calls use the frozen inventory. Any next allocation
            # or settlement must lock the live Document again. Keep its exact
            # persisted first-wave checkpoint observable before restart.
            await checkpoint_barrier.execute(text("SELECT id FROM documents WHERE id=:dataset FOR UPDATE"),
                                             {"dataset": dataset})
            async with committed_database.begin() as db:
                await db.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": root})
                release.set()
                saved = await ledger(committed_database, keys[0], True, "agent.exec")
                worker.kill()
                await worker.wait()
            async with committed_database.begin() as db:
                initial = await db.get(Task, group)
                assert initial and initial.plan and initial.plan["inventory"] == manifest
                assert initial.plan["inventory_uri"] == uri and initial.plan["inventory_revision"] == 1
                first = await db.get(Task, keys[0])
                assert first and first.lease_token and first.execution_result is None
                await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                      " WHERE id=:id"), {"id": keys[0]})

        # A previously leased item must also resume after the operator removes the discovery flag.
        monkeypatch.delenv(FLAG, raising=False)
        async with scheduler() as (worker, _http):
            try:
                async with asyncio.timeout(10):
                    while True:
                        async with committed_database() as db:
                            current = await db.get(Task, group)
                            if current and current.plan and current.plan["cursor"] == 3:
                                break
                        await asyncio.sleep(.02)
            except TimeoutError:
                async with committed_database() as db:
                    current = await db.get(Task, group)
                    assert current and current.plan
                    raise AssertionError(f"No continuation without discovery flag. Cursor {current.plan['cursor']}, "
                                         f"provider requests {len(seen)}.") from None
            async with committed_database() as db:
                originals = [await db.get(Task, key) for key in keys]
                assert [item.status if item else None for item in originals] == [
                    TaskStatus.SUCCESS, TaskStatus.SUCCESS, None, None,
                ]
                calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id.in_(keys))
                                          .order_by(LLMCall.started_at))).all()
                assert len(seen) == len(calls) == 2 and calls[0].id == saved.id
                assert calls[0].task_attempt_id == saved.task_attempt_id
                assert all(call.status == "completed" for call in calls)
                paused_root = await db.get(Task, root)
                assert paused_root and paused_root.status == TaskStatus.PLAN and paused_root.paused
                assert current.status == TaskStatus.PLAN and current.paused and current.lease_token is None
                assert current.execution_result is None and len(current.plan["steps"]) == 3
                assert [step["collection_key"] for step in current.plan["steps"][1:]] == ["alpha", "beta"]
            assert ITEMS[0]["inputs"]["detail"] in seen[0] and ITEMS[1]["inputs"]["detail"] in seen[1]
            worker.kill()
            await worker.wait()
        if journey not in SECOND_WAVE_JOURNEYS:
            return

        await checkpoint_barrier.rollback()
        first_wave_calls = [(call.id, call.task_attempt_id) for call in calls]
        if journey == "second_wave_owner_revoked":
            async with committed_database.begin() as db:
                await db.execute(text("UPDATE documents SET owner_agent_id=NULL, owner_user_id=:owner WHERE id=:dataset"),
                                 {"owner": agent.owner, "dataset": dataset})
        if journey == "second_wave_revision_changed":
            async with get_db_session() as db:
                await datasets.replace(dataset, agent.agent,
                                       content=json.dumps({**manifest, "items": list(reversed(ITEMS))}), expected_revision=1)
                await db.commit()
        if journey == "second_wave_workset_missing":
            async with committed_database.begin() as db:
                await db.execute(text("UPDATE tasks SET data=data-'working_set' WHERE id=:id"), {"id": root})
        async with scheduler() as (worker, _http):
            if journey not in {"second_wave", "closure_requires_file"}:
                await asyncio.sleep(.8)
                async with committed_database() as db:
                    current = await db.get(Task, group)
                    assert current and current.plan and current.plan["cursor"] == 3
                    assert current.plan["inventory"] == manifest and await db.get(Task, keys[2]) is None
                assert len(seen) == 2
                return
            try:
                async with asyncio.timeout(8):
                    await third_reached.wait()
            except TimeoutError:
                async with committed_database() as db:
                    pending = await db.get(Task, group)
                    assert pending and pending.plan
                    cursor = pending.plan["cursor"]
                raise AssertionError(f"No native second wave after first-wave restart. Cursor {cursor}, "
                                     f"provider requests {len(seen)}.") from None
            async with committed_database.begin() as db:
                await db.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": root})
                third_release.set()
                third = await ledger(committed_database, keys[2], True, "agent.exec")
                worker.kill()
                await worker.wait()
            async with committed_database.begin() as db:
                first_in_wave = await db.get(Task, keys[2])
                assert first_in_wave and first_in_wave.lease_token and first_in_wave.execution_result is None
                await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                      " WHERE id=:id"), {"id": keys[2]})

        if journey == "closure_requires_file":
            async with committed_database.begin() as db:
                # A pre-existing artifact obligation is not waived by a
                # successful set of text items, even if they cover the inventory.
                waiting_root = await db.get(Task, root)
                assert waiting_root and waiting_root.data
                waiting_root.data = {**waiting_root.data, "result_contract": {
                    **waiting_root.data["result_contract"], "requires_file": True,
                }}
            async with scheduler() as (_worker, _http):
                async with asyncio.timeout(10):
                    while True:
                        async with committed_database() as db:
                            waiting = await db.get(Task, group)
                            if waiting and waiting.plan and waiting.plan["cursor"] == 5:
                                break
                        await asyncio.sleep(.02)
                await asyncio.sleep(.8)
                async with committed_database() as db:
                    held_root = await db.get(Task, root)
                    assert held_root and held_root.paused and held_root.execution_result is None
                    assert waiting.status is TaskStatus.PLAN and waiting.paused and waiting.execution_result is None
                    assert not list(await db.scalars(select(LLMCall.id).where(LLMCall.task_id.in_([group, root]))))
                assert len(seen) == 4
            return

        async with scheduler() as (worker, _http):
            try:
                async with asyncio.timeout(8):
                    await root_synthesis_reached.wait()
            except TimeoutError:
                async with committed_database() as db:
                    waiting = await db.get(Task, group)
                    assert waiting and waiting.plan
                    cursor = waiting.plan["cursor"]
                raise AssertionError(f"No root synthesis after collection was exhausted. Cursor {cursor}, "
                                     f"provider requests {len(seen)}.") from None
            async with committed_database.begin() as db:
                await db.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": root})
                terminal_group = await db.get(Task, group)
                assert terminal_group and terminal_group.status is TaskStatus.SUCCESS and terminal_group.lease_token is None
                group_revision = terminal_group.revision
                group_outcome = terminal_group.execution_result
                assert group_outcome and group_outcome["result"] == "The four collection reports have been grouped."
                root_synthesis_release.set()
                root_receipt = await ledger(committed_database, root, True, "agent.plan.synthesis")
                worker.kill()
                await worker.wait()
            async with committed_database.begin() as db:
                unfinished_root = await db.get(Task, root)
                assert unfinished_root and unfinished_root.lease_token and unfinished_root.execution_result is None
                await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                      " WHERE id=:id"), {"id": root})
        async with scheduler() as (_worker, _http):
            async with asyncio.timeout(10):
                while True:
                    async with committed_database() as db:
                        final_root = await db.get(Task, root)
                        if final_root and final_root.status is TaskStatus.SUCCESS:
                            break
                    await asyncio.sleep(.02)
        async with scheduler() as (_worker, http):
            await asyncio.sleep(.8)
            async with committed_database() as db:
                current = await db.get(Task, group)
                members = [await db.get(Task, key) for key in keys]
                assert all(item and item.status is TaskStatus.SUCCESS for item in members)
                calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id.in_(keys))
                                          .order_by(LLMCall.started_at))).all()
                assert [(call.id, call.task_attempt_id) for call in calls[:3]] == [
                    *first_wave_calls, (third.id, third.task_attempt_id),
                ]
                assert len(seen) == 6 and len(calls) == 4
                assert [call.task_id for call in calls] == keys and all(call.status == "completed" for call in calls)
                assert ITEMS[2]["inputs"]["detail"] in seen[2] and ITEMS[3]["inputs"]["detail"] in seen[3]
                assert current and current.plan and current.status is TaskStatus.SUCCESS
                assert not current.paused and not current.lease_token and current.revision == group_revision
                assert current.execution_result == group_outcome
                assert current.plan["cursor"] == 5 and current.plan["accounted_child_cost"] == sum(
                    item.cost for item in members if item is not None
                )
                assert current.plan["inventory"] == manifest
                assert current.plan["inventory_uri"] == uri and current.plan["inventory_revision"] == 1
                assert [step["collection_key"] for step in current.plan["steps"][1:]] == ["alpha", "beta", "gamma", "delta"]
                published = await db.get(Task, root)
                assert published and published.plan and published.status is TaskStatus.SUCCESS
                assert not published.paused and not published.lease_token
                assert published.execution_result and published.execution_result["result"] == (
                    "The complete activity inventory has four verified entries."
                )
                assert published.execution_result["tools_used"] == ["file_create"]
                assert published.execution_result["metadata"]["child_task_ids"] == [str(group)]
                assert group_outcome["tools_used"] == ["file_create"]
                assert group_outcome["metadata"]["child_task_ids"] == [str(discovery), *(str(key) for key in keys)]
                assert published.plan["cursor"] == 1 and published.plan["accounted_child_cost"] == current.cost
                summary_calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id.in_([group, root]))
                                                   .order_by(LLMCall.started_at))).all()
                assert [call.task_id for call in summary_calls] == [group, root]
                assert all(call.status == "completed" and call.purpose == "agent.plan.synthesis" for call in summary_calls)
                assert (summary_calls[-1].id, summary_calls[-1].task_attempt_id) == (root_receipt.id, root_receipt.task_attempt_id)
                assert published.cost == pytest.approx(sum(call.cost for call in [*calls, *summary_calls]))
                assert list(await db.scalars(select(Document.id).where(Document.owner_agent_id == agent.agent))) == [dataset]
                revisions = (await db.scalars(select(DocumentRevision.revision).where(
                    DocumentRevision.document_id == dataset,
                ))).all()
                assert revisions == [1]
                assert "Verified activity 4." in seen[4] and group_outcome["result"] in seen[5]
                assert unrelated
                other = await db.get(Task, unrelated)
                assert other and other.status is TaskStatus.PLAN and other.paused
                assert task_service.is_paused_for(other, task_service.PAUSE_USER)
                assert not other.lease_token and other.attempt_count == 0 and other.execution_result is None
            detail = await http.get(f"/api/tasks/{root}", headers=agent.headers)
            assert detail.status_code == 200 and detail.json()["status"] == "SUCCESS"
    finally:
        release.set()
        third_release.set()
        root_synthesis_release.set()
        await checkpoint_barrier.close()
        await runner.cleanup()


@pytest.mark.asyncio
@pytest.mark.parametrize("journey", ["empty_lost_group_ack", "empty_owner_revoked"])
async def test_standalone_closes_a_verified_empty_collection_without_item_tasks(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
    monkeypatch: pytest.MonkeyPatch, journey: str,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    root, group, discovery, uri, manifest = await historical_discovery(committed_database, agent, journey)
    dataset = UUID(uri.removeprefix("data://"))
    monkeypatch.setenv("APP_ENV", "test")
    monkeypatch.delenv(FLAG, raising=False)
    group_seen, release = asyncio.Event(), asyncio.Event()
    calls: list[str] = []
    group_answer = "The verified inventory contains no remaining entries."
    root_answer = "There is no remaining activity to summarize."

    async def responses(request: web.Request) -> web.Response:
        assert request.headers.get("Authorization") == "Bearer synthetic-standalone-key"
        body = await request.json()
        assert body["stream"] is True and "tools" not in body
        objective = body["input"][-1]["content"]
        assert "Completed leaf results:" in objective
        calls.append(objective)
        if len(calls) == 1:
            assert uri in objective
            group_seen.set()
            await release.wait()
        else:
            assert len(calls) == 2 and group_answer in objective
        answer = group_answer if len(calls) == 1 else root_answer
        return web.Response(body=event({"type": "response.output_text.delta", "output_index": 0, "delta": answer}) + event({
            "type": "response.completed",
            "response": {"id": f"resp_synthetic_empty_collection_{len(calls)}", "status": "completed", "output": [],
                         "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12}},
        }), content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with scheduler() as (worker, _http):
            try:
                await asyncio.wait_for(group_seen.wait(), 8)
            except TimeoutError:
                async with committed_database() as db:
                    held = await db.get(Task, group)
                    assert held is not None and held.plan is not None
                    raise AssertionError(
                        f"Verified empty collection did not reach group synthesis. "
                        f"Cursor={held.plan['cursor']}, frozen={'inventory' in held.plan}, provider calls={len(calls)}."
                    ) from None
            async with committed_database.begin() as db:
                await db.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": root})
                release.set()
                saved = await ledger(committed_database, group, True, "agent.plan.synthesis")
                worker.kill()
                await worker.wait()
            async with committed_database.begin() as db:
                pending = await db.get(Task, group)
                assert pending and pending.plan and pending.lease_token and pending.execution_result is None
                assert pending.plan["inventory"] == manifest and pending.plan["cursor"] == 1
                await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                      " WHERE id=:id"), {"id": group})
                if journey == "empty_owner_revoked":
                    await db.execute(text("UPDATE documents SET owner_agent_id=NULL, owner_user_id=:owner WHERE id=:dataset"),
                                     {"owner": agent.owner, "dataset": dataset})

        async with scheduler() as (_worker, http):
            if journey == "empty_owner_revoked":
                await asyncio.sleep(.8)
            else:
                await settled(committed_database, root, TaskStatus.SUCCESS)
                result = await http.get(f"/api/tasks/{root}", headers=agent.headers)
                assert result.status_code == 200 and result.json()["status"] == "SUCCESS"
            async with committed_database() as db:
                held = await db.get(Task, group)
                published = await db.get(Task, root)
                children = list(await db.scalars(select(Task.id).where(Task.parent_id == group)))
                journal = (await db.scalars(select(LLMCall).where(LLMCall.task_id.in_([group, root, discovery]))
                                            .order_by(LLMCall.started_at))).all()
                inventory = (await db.execute(text("SELECT revision,content FROM documents WHERE id=:dataset"),
                                               {"dataset": dataset})).one()
                assert held and held.plan and published
                assert children == [discovery]
                assert inventory.revision == 1 and json.loads(inventory.content) == manifest
                assert held.plan["inventory_uri"] == uri and held.plan["inventory"] == manifest
                assert (journal[0].id, journal[0].task_attempt_id) == (saved.id, saved.task_attempt_id)
                if journey == "empty_owner_revoked":
                    assert held.status == published.status == TaskStatus.PLAN
                    assert held.execution_result is None and published.execution_result is None
                    assert len(calls) == len(journal) == 1
                else:
                    assert held.status == published.status == TaskStatus.SUCCESS
                    assert held.execution_result and held.execution_result["result"] == group_answer
                    assert published.execution_result and published.execution_result["result"] == root_answer
                    assert held.execution_result["metadata"]["child_task_ids"] == [str(discovery)]
                    assert published.execution_result["metadata"]["child_task_ids"] == [str(group)]
                    assert [entry.task_id for entry in journal] == [group, root] and len(calls) == 2
                    assert all(entry.status == "completed" and entry.purpose == "agent.plan.synthesis" for entry in journal)
    finally:
        release.set()
        await runner.cleanup()
