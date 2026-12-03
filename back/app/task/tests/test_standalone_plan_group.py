"""Ordinary group PLAN admission and resume through the native App Task listener."""

import asyncio
import json

import pytest
from aiohttp import web
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.models import LLMCall, LLMProviderPermit
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_plan import ledger, other_actor, scheduler, settled, submit
from app.task.tests.test_standalone_task_worker import configure_agent, event

OBJECTIVE = "Propose two bird activities together and one separate activity for trees."
GROUP = "Combine two independent bird activities."
BIRD_LEAVES = ("Propose a bird seed activity.", "Propose a bird observation activity.")
TREE_LEAF = "Propose an activity about trees."
PLAN = {"steps": [
    {"label": "Birds", "objective": GROUP, "steps": [
        {"label": "Seed", "objective": BIRD_LEAVES[0]},
        {"label": "Observation", "objective": BIRD_LEAVES[1]},
    ]},
    {"label": "Trees", "objective": TREE_LEAF},
]}
REPLIES = (
    json.dumps(PLAN), "Bird seed exchange", "Neighborhood bird count", "Bird seed exchange and bird count",
    "Community tree walk", "Run a bird seed exchange, a bird count and a community tree walk.",
)


@pytest.mark.asyncio
@pytest.mark.parametrize("journey", ["normal", "lost_leaf_ack", "lost_group_ack", "ambiguous_leaf"])
async def test_standalone_initial_group_owns_each_receipt(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, journey: str,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    outsider = await other_actor(committed_database)
    reached = asyncio.Event()
    release = asyncio.Event()
    sent: list[str] = []
    blocked_at = {"lost_leaf_ack": 2, "lost_group_ack": 3, "ambiguous_leaf": 2}.get(journey)

    async def responses(request: web.Request) -> web.Response:
        assert request.headers.get("Authorization") == "Bearer synthetic-standalone-key"
        body = await request.json()
        assert body["stream"] is True and "tools" not in body and body["store"] is False
        index = len(sent)
        sent.append(body["input"][-1]["content"])
        if index == blocked_at:
            reached.set()
            await release.wait()
        payload = event({"type": "response.output_text.delta", "output_index": 0, "delta": REPLIES[index]})
        payload += event({
            "type": "response.completed",
            "response": {"id": f"resp_synthetic_group_{index}", "status": "completed", "output": [],
                         "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12,
                                   "input_tokens_details": {"cached_tokens": 3}}},
        })
        return web.Response(body=payload, content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(app)
    await runner.setup()
    saved = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with scheduler() as (worker, http):
            root = await submit(http, agent, OBJECTIVE)
            if blocked_at is None:
                await settled(committed_database, root, TaskStatus.SUCCESS)
            else:
                async with asyncio.timeout(10):
                    while not reached.is_set():
                        async with committed_database() as db:
                            current = await db.get(Task, root)
                            assert current and current.status != TaskStatus.ERROR, current.last_error if current else None
                        await asyncio.sleep(.02)
                async with committed_database() as db:
                    group = (await db.scalars(select(Task.id).where(
                        Task.parent_id == root, Task.data["plan_step"].as_integer() == 0,
                    ))).one()
                    holder = group if blocked_at == 3 else (await db.scalars(select(Task.id).where(
                        Task.parent_id == group, Task.data["plan_step"].as_integer() == 1,
                    ))).one()
                purpose = "agent.plan.synthesis" if holder == group else "agent.exec"
                if journey == "ambiguous_leaf":
                    saved = await ledger(committed_database, holder, False, purpose)
                    worker.kill()
                    await worker.wait()
                    release.set()
                else:
                    # The physical closure must persist while holding only
                    # the root Task publication fence, not the LLM ledger.
                    async with committed_database.begin() as db:
                        await db.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": root})
                        release.set()
                        saved = await ledger(committed_database, holder, True, purpose)
                        worker.kill()
                        await worker.wait()
                async with committed_database.begin() as db:
                    interrupted = await db.get(Task, holder)
                    assert interrupted and interrupted.lease_token and interrupted.execution_result is None
                    await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                          " WHERE id=:id"), {"id": holder})

        terminal = TaskStatus.ERROR if journey == "ambiguous_leaf" else TaskStatus.SUCCESS
        async with scheduler() as (_worker, http):
            current = await settled(committed_database, root, terminal)
            async with committed_database() as db:
                group_task, tail = (await db.scalars(select(Task).where(Task.parent_id == root)
                                                    .order_by(Task.data["plan_step"].as_integer()))).all()
                first, second = (await db.scalars(select(Task).where(Task.parent_id == group_task.id)
                                                 .order_by(Task.data["plan_step"].as_integer()))).all()
                tasks = [current, group_task, first, second, tail]
                ids = [row.id for row in tasks]
                calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id.in_(ids))
                                          .order_by(LLMCall.started_at))).all()
                attempts = {attempt.id: attempt for attempt in await db.scalars(select(TaskAttempt)
                            .where(TaskAttempt.task_id.in_(ids)))}
                assert all(row.lease_token is None and not row.paused for row in tasks)
                for call in calls:
                    assert call.id == call.agent_run_id and call.task_attempt_id is not None
                    attempt = attempts[call.task_attempt_id]
                    assert attempt.task_id == call.task_id and attempt.finished_at is not None and not attempt.retryable
                    assert attempt.data and attempt.data["agent_run"]["request_run_id"] == str(call.id)
                    assert call.requester_user_id == agent.owner and call.llm_id == agent.model
                    assert await db.scalar(select(LLMProviderPermit.call_id).where(
                        LLMProviderPermit.call_id == call.id)) is None
                assert current.cost == pytest.approx(sum(call.cost for call in calls))

            for identity in (root, group_task.id, second.id):
                allowed = await http.get(f"/api/tasks/{identity}", headers=agent.headers)
                denied = await http.get(f"/api/tasks/{identity}", headers=outsider)
                assert allowed.status_code == 200 and denied.status_code in {403, 404}

            if saved is not None:
                recovered = next(call for call in calls if call.id == saved.id)
                assert recovered.task_attempt_id == saved.task_attempt_id and recovered.response_text == saved.response_text

            assert current.execution_result and current.execution_result["success"] is (terminal == TaskStatus.SUCCESS)
            if terminal == TaskStatus.ERROR:
                assert len(sent) == len(calls) == 3
                assert [row.status for row in tasks[1:]] == [
                    TaskStatus.ERROR, TaskStatus.SUCCESS, TaskStatus.ERROR, TaskStatus.ERROR,
                ]
                assert first.execution_result and first.execution_result["result"] == REPLIES[1]
                assert tail.attempt_count == 0 and tail.data and tail.data["plan_skipped"] is True
                assert tail.data["plan_skipped_after_task_id"] == str(group_task.id)
                assert group_task.plan and group_task.plan["failure_task_id"] == str(second.id)
                assert current.plan and current.plan["failure_task_id"] == str(group_task.id)
                assert group_task.plan["accounted_child_cost"] == pytest.approx(first.cost + second.cost)
                assert current.plan["accounted_child_cost"] == pytest.approx(group_task.cost)
                assert current.execution_result["metadata"]["child_task_ids"] == [str(group_task.id), str(tail.id)]
                assert calls[-1].status == "error"
                return

            assert len(sent) == len(calls) == 6 and all(call.status == "completed" for call in calls)
            assert [call.task_id for call in calls] == [root, first.id, second.id, group_task.id, tail.id, root]
            assert [call.purpose for call in calls] == [
                "agent.plan", "agent.exec", "agent.exec", "agent.plan.synthesis", "agent.exec", "agent.plan.synthesis",
            ]
            assert current.execution_result["result"] == REPLIES[-1]
            assert group_task.execution_result and group_task.execution_result["result"] == REPLIES[3]
            assert current.plan and current.plan["cursor"] == 2
            assert group_task.plan and group_task.plan["cursor"] == 2
            assert all(row.status == TaskStatus.SUCCESS for row in tasks)
            assert sent[0] == OBJECTIVE and tuple(sent[1:3]) == BIRD_LEAVES and sent[4] == TREE_LEAF
            assert REPLIES[1] in sent[3] and REPLIES[2] in sent[3] and REPLIES[4] not in sent[3]
            assert REPLIES[3] in sent[5] and REPLIES[4] in sent[5]
    finally:
        release.set()
        await runner.cleanup()
