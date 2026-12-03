"""Forced PLAN via the standalone App Task listener and real PostgreSQL."""

import asyncio
import json
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import delete, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.models import LLMCall, LLMProviderPermit
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_deepseek_chat import chat_data, configure_deepseek
from app.task.tests.test_standalone_task_scheduler import scheduler as launch_scheduler
from app.task.tests.test_standalone_task_worker import SyntheticAgent, configure_agent, event
from core.authorize import Assignment
from core.user import create_access_token
from core.user.models import User
from tests.authorization_fixtures import grant_privileges

OBJECTIVE = "Compute one short idea for birds and one for trees, then combine the results."
LEAF_OBJECTIVES = ("Draft a short idea about birds.", "Draft a short idea about trees.")
LEAF_RESPONSES = ("Bird seed exchange", "Community tree walk")
SUMMARY = "Organize a bird seed exchange and a community tree walk."
REPLIES = (
    json.dumps({"steps": [{"label": label, "objective": objective} for label, objective in
                         zip(("Birds", "Trees"), LEAF_OBJECTIVES, strict=True)]}),
    *LEAF_RESPONSES,
    SUMMARY,
)


def outline(objectives: tuple[str, ...]) -> str:
    return json.dumps({"steps": [{"label": f"Part {index + 1}", "objective": objective}
                                 for index, objective in enumerate(objectives)]})


@asynccontextmanager
async def scheduler() -> AsyncIterator[tuple[asyncio.subprocess.Process, httpx.AsyncClient]]:
    async with launch_scheduler() as (worker, http):
        try:
            yield worker, http
        except Exception as error:
            if worker.returncode is None:
                worker.terminate()
            async with asyncio.timeout(5):
                _, diagnostics = await worker.communicate()
            if diagnostics:
                error.add_note(diagnostics.decode(errors="replace")[-8000:])
            raise


async def other_actor(factory: async_sessionmaker[AsyncSession]) -> dict[str, str]:
    async with factory.begin() as db:
        user = User(email=f"plan-outsider-{uuid4().hex}@example.test",
                    hashed_password="unused", is_active=True, language="en")
        db.add(user)
        await db.flush()
        await grant_privileges(db, user.id, "TASK_ACCESS")
        assignment = (await db.scalars(select(Assignment).where(Assignment.user_id == user.id))).one()
        token = create_access_token({
            "sub": user.email, "user_id": user.id, "auth_version": user.auth_version, "role_id": assignment.role_id,
        })
    return {"Authorization": f"Bearer {token}"}


async def submit(http: httpx.AsyncClient, agent: SyntheticAgent, objective: str = OBJECTIVE) -> UUID:
    response = await http.post("/api/tasks", headers=agent.headers, json={
        "label": "Synthetic two-part PLAN", "agent_id": agent.agent, "ai": True,
        "objective": f"<p>{objective}</p>", "forced_route": "PLAN",
    })
    assert response.status_code == 201, response.text
    return UUID(response.json()["id"])


async def settled(
    factory: async_sessionmaker[AsyncSession], task: UUID, state: TaskStatus,
) -> Task:
    try:
        async with asyncio.timeout(12):
            while True:
                async with factory() as db:
                    row = await db.get(Task, task)
                    assert row is not None
                    if row.status == state:
                        return row
                await asyncio.sleep(.02)
    except TimeoutError:
        async with factory() as db:
            row = await db.get(Task, task)
            assert row is not None
            children = list(await db.scalars(select(Task.status).where(Task.parent_id == task)))
            calls = list((await db.execute(select(LLMCall.purpose, LLMCall.status)
                                          .where(LLMCall.task_id == task))).all())
        raise AssertionError(f"Expected {state.value}: state={row.status.value}, attempts={row.attempt_count}, "
                             f"error={row.last_error}, children={children}, root calls={calls}") from None


async def ledger(
    factory: async_sessionmaker[AsyncSession], task: UUID, done: bool, purpose: str,
) -> LLMCall:
    async with asyncio.timeout(6):
        while True:
            async with factory() as db:
                call = await db.scalar(select(LLMCall).where(LLMCall.task_id == task, LLMCall.purpose == purpose))
                if call is not None and call.status == ("completed" if done else "running"):
                    return call
            await asyncio.sleep(.02)


async def set_leaf_limit(db: AsyncSession, value: int) -> None:
    update = await db.execute(text(
        "UPDATE params SET value=:value WHERE name='TASK_PLAN_MAX_LEAVES' RETURNING name",
    ), {"value": str(value)})
    assert update.scalar_one() == "TASK_PLAN_MAX_LEAVES"


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("provider_code", "journey"),
    [
        pytest.param("openai-api", journey, id=journey)
        for journey in (
            "normal", "lost_plan_ack", "lost_summary_ack", "ambiguous", "missing_ledger", "unsafe",
            "single_leaf", "lost_middle_leaf_ack", "ambiguous_middle_leaf", "beyond_leaf_limit", "nested_rejected",
        )
    ] + [
        pytest.param("deepseek", journey, id=f"deepseek-{journey}")
        for journey in (
            "normal", "lost_plan_ack", "lost_middle_leaf_ack", "lost_summary_ack", "ambiguous",
            "nested_rejected", "collection_rejected", "unsafe", "thinking", "unspecified_effort", "revoked",
        )
    ],
)
async def test_standalone_text_plan_commits_one_receipt_per_stage(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, provider_code: str, journey: str,
) -> None:
    deepseek = provider_code == "deepseek"
    if deepseek:
        effort = {"thinking": "high", "unspecified_effort": None}.get(journey, "none")
        agent = await configure_deepseek(committed_database, unused_tcp_port, reasoning=effort)
    else:
        agent = await configure_agent(committed_database, unused_tcp_port)
    outsider_headers = await other_actor(committed_database)
    seen: list[dict[str, object]] = []
    reached = asyncio.Event()
    release = asyncio.Event()
    closed = asyncio.Event()
    middle = journey in {"lost_middle_leaf_ack", "ambiguous_middle_leaf"}
    uncertain = journey in {"ambiguous", "missing_ledger", "ambiguous_middle_leaf"}
    rejected = journey in {"beyond_leaf_limit", "nested_rejected", "collection_rejected"}
    limit = {"single_leaf": 1, "beyond_leaf_limit": 2, "lost_plan_ack": 2,
             "lost_middle_leaf_ack": 3, "ambiguous_middle_leaf": 3}.get(journey)
    if limit is not None or deepseek:
        async with committed_database.begin() as db:
            if limit is not None:
                await set_leaf_limit(db, limit)
            if deepseek:
                update = await db.execute(text(
                    "UPDATE params SET value='2' WHERE name='TASK_PLAN_MAX_DEPTH' RETURNING name",
                ))
                assert update.scalar_one() == "TASK_PLAN_MAX_DEPTH"
    objectives, answers = LEAF_OBJECTIVES, LEAF_RESPONSES
    requested = OBJECTIVE
    replies = REPLIES
    if middle or journey == "beyond_leaf_limit":
        objectives += ("Draft a short idea about flowers.",)
        answers += ("Seasonal flower swap",)
        requested = "Compute short ideas for birds, trees and flowers, then combine the results."
        replies = (outline(objectives), *answers, SUMMARY)
    elif journey == "single_leaf":
        objectives, answers = objectives[:1], answers[:1]
        requested = "Compute one short idea about birds."
        replies = (outline(objectives), *answers, answers[0])
    elif journey == "nested_rejected":
        replies = (json.dumps({"steps": [{"label": "Group", "objective": objectives[0],
                                       "steps": [{"label": "Nested leaf", "objective": objectives[1]}]}]}),)
    elif journey == "collection_rejected":
        replies = (json.dumps({"collection": {
            "source": "inline_request", "label": "Group", "inventory_objective": "Identify only the listed items.",
            "item_objective": "Draft one short idea.",
        }}),)
    count = len(objectives)
    reject_at = {"lost_plan_ack": 0, "lost_summary_ack": count + 1, "ambiguous": 0, "missing_ledger": 0,
                 "lost_middle_leaf_ack": 2, "ambiguous_middle_leaf": 2}.get(journey)

    async def responses(request: web.Request) -> web.StreamResponse:
        token = "synthetic-deepseek-key" if deepseek else "synthetic-standalone-key"
        assert request.headers.get("Authorization") == f"Bearer {token}"
        body = await request.json()
        index = len(seen)
        seen.append(body)
        if deepseek:
            assert body == {
                "model": "deepseek-v4-pro",
                "messages": body["messages"],
                "thinking": {"type": "disabled"},
                "stream": True,
                "stream_options": {"include_usage": True},
            }
            assert [message["role"] for message in body["messages"]] == ["system", "user"]
            if index == 0:
                assert "Do not use groups." in body["messages"][0]["content"]
                assert '"collection"' not in body["messages"][0]["content"]
            call = {"id": f"chatcmpl_synthetic_plan_{index}", "object": "chat.completion.chunk",
                    "model": "deepseek-v4-pro"}
            payload = chat_data({
                **call, "choices": [{"index": 0, "delta": {"role": "assistant", "content": replies[index]},
                                     "finish_reason": None}], "usage": None,
            })
            if journey == "revoked":
                response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
                await response.prepare(request)
                await response.write(payload)
                transport = request.transport
                assert transport is not None
                reached.set()
                while not release.is_set():
                    if transport.is_closing():
                        closed.set()
                        return response
                    try:
                        await asyncio.wait_for(release.wait(), .02)
                    except TimeoutError:
                        continue
                return response
            if index == reject_at:
                reached.set()
                await release.wait()
            payload += chat_data({
                **call, "choices": [{"index": 0, "delta": {"content": None}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 8, "completion_tokens": 4, "total_tokens": 12,
                          "prompt_cache_hit_tokens": 3, "prompt_cache_miss_tokens": 5,
                          "prompt_tokens_details": {"cached_tokens": 3}},
            })
            return web.Response(body=payload + b"data: [DONE]\n\n", content_type="text/event-stream")
        assert body["stream"] is True and "tools" not in body and body["store"] is False
        if index == reject_at:
            reached.set()
            await release.wait()
        payload = event({"type": "response.output_text.delta", "output_index": 0, "delta": replies[index]})
        payload += event({
            "type": "response.completed",
            "response": {
                "id": f"resp_synthetic_plan_{index}", "status": "completed", "output": [],
                "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12,
                          "input_tokens_details": {"cached_tokens": 3}},
            },
        })
        return web.Response(body=payload, content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/v1/chat/completions" if deepseek else "/v1/responses", responses)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        saved = None
        async with scheduler() as (worker, http):
            task = await submit(
                http, agent, "Create a <strong>DOCUMENT</strong> and attach it." if journey == "unsafe" else requested,
            )
            if journey in {"unsafe", "thinking", "unspecified_effort"}:
                await asyncio.sleep(.8)
                async with committed_database() as db:
                    current = await db.get(Task, task)
                    assert current and current.status == TaskStatus.CREATE and current.attempt_count == 0
                    assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == task)) is None
                assert seen == []
                return

            if journey == "revoked":
                await asyncio.wait_for(reached.wait(), 6)
                saved = await ledger(committed_database, task, False, "agent.plan")
                async with committed_database() as db:
                    current = await db.get(Task, task)
                    assert current and current.status == TaskStatus.PLAN
                response = await http.post(
                    f"/api/tasks/{task}/force-terminate", headers=agent.headers,
                    json={"expected_revision": current.revision},
                )
                assert response.status_code == 200 and response.json()["status"] == "ERROR", response.text
                await asyncio.wait_for(closed.wait(), 4)
                assert not release.is_set()
                async with asyncio.timeout(4):
                    while True:
                        async with committed_database() as db:
                            call = await db.get(LLMCall, saved.id)
                            if call and call.status != "running":
                                assert call.status == "cancelled" and call.finish_reason == "task_plan_lease_ended"
                                break
                        await asyncio.sleep(.02)
            elif reject_at is not None:
                try:
                    async with asyncio.timeout(10):
                        while not reached.is_set():
                            async with committed_database() as db:
                                current = await db.get(Task, task)
                                assert current and current.status != TaskStatus.ERROR, current.last_error if current else None
                            await asyncio.sleep(.02)
                except TimeoutError:
                    await settled(committed_database, task, TaskStatus.SUCCESS)
                    pytest.fail("The expected PLAN stage did not reach the provider")
                holder = task
                purpose = "agent.plan.synthesis" if reject_at == count + 1 else "agent.plan"
                if middle:
                    async with committed_database() as db:
                        holder = (await db.scalars(select(Task.id).where(
                            Task.parent_id == task, Task.data["plan_step"].as_integer() == 1,
                        ))).one()
                    purpose = "agent.exec"
                if uncertain:
                    saved = await ledger(committed_database, holder, False, purpose)
                    worker.kill()
                    await worker.wait()
                    release.set()
                else:
                    # Permit the provider receipt to commit, but lose the
                    # worker before its Task publication can acquire the row.
                    async with committed_database.begin() as db:
                        await db.execute(text("SELECT id FROM tasks WHERE id=:task FOR NO KEY UPDATE"), {"task": task})
                        release.set()
                        saved = await ledger(committed_database, holder, True, purpose)
                        worker.kill()
                        await worker.wait()
                async with committed_database.begin() as db:
                    current = await db.get(Task, task)
                    assert current and current.execution_result is None
                    interrupted = await db.get(Task, holder)
                    assert interrupted and interrupted.lease_token and interrupted.execution_result is None
                    if reject_at == 0:
                        assert current.plan is None
                    elif holder != task:
                        assert current.paused and current.lease_token is None
                        assert current.plan and current.plan["cursor"] == 1 and interrupted.status == TaskStatus.EXEC
                        assert seen and len(seen) == 3
                    else:
                        assert current.plan and current.plan["cursor"] == count
                    assert current.status == TaskStatus.PLAN
                    if journey == "missing_ledger":
                        # The provider did receive the original request. A
                        # removed local receipt proves nothing about that send.
                        assert saved is not None
                        await db.execute(delete(LLMCall).where(LLMCall.id == saved.id))
                    if journey in {"lost_plan_ack", "lost_middle_leaf_ack"}:
                        # The original contract survives an administrator
                        # lowering the limit, including after a proved leaf.
                        await set_leaf_limit(db, 1)
                    await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                          " WHERE id=:task"), {"task": holder})
            else:
                await settled(committed_database, task, TaskStatus.ERROR if rejected else TaskStatus.SUCCESS)

        terminal = TaskStatus.ERROR if uncertain or rejected or journey == "revoked" else TaskStatus.SUCCESS
        async with scheduler() as (_worker, http):
            current = await settled(committed_database, task, terminal)
            detail = await http.get(f"/api/tasks/{task}", headers=agent.headers)
            assert detail.status_code == 200 and detail.json()["revision"] == current.revision
            denied = await http.get(f"/api/tasks/{task}", headers=outsider_headers)
            assert denied.status_code in {403, 404}

            async with committed_database() as db:
                children = list(await db.scalars(select(Task).where(Task.parent_id == task)
                                                 .order_by(Task.data["plan_step"].as_integer())))
                keys = [task, *(child.id for child in children)]
                attempts = {attempt.id: attempt for attempt in await db.scalars(select(TaskAttempt)
                            .where(TaskAttempt.task_id.in_(keys)).order_by(TaskAttempt.attempt_number))}
                calls = list(await db.scalars(select(LLMCall).where(LLMCall.task_id.in_(keys))
                                              .order_by(LLMCall.started_at)))
                assert current.lease_token is None
                if journey == "revoked":
                    assert saved and len(seen) == len(calls) == len(attempts) == 1
                    assert current.next_attempt_at is None and current.plan is None and not children
                    assert not current.execution_result and current.cost == 0
                    call = calls[0]
                    assert call.id == saved.id and call.task_attempt_id == saved.task_attempt_id
                    assert call.task_attempt_id in attempts and attempts[call.task_attempt_id].status == "CANCELLED"
                    assert not call.response_text and call.upstream_request_id is None and call.cost == 0
                    assert await db.get(LLMProviderPermit, call.id) is None
                    return
                assert current.execution_result and current.execution_result["success"] is (terminal == TaskStatus.SUCCESS)
                for call in calls:
                    assert call.id == call.agent_run_id and call.task_attempt_id is not None
                    assert call.task_attempt_id in attempts
                    attempt = attempts[call.task_attempt_id]
                    assert attempt.data and attempt.data["agent_run"]["request_run_id"] == str(call.id)
                    if call.purpose == "agent.plan" and limit is not None:
                        assert attempt.data["agent_run"]["standalone_plan_leaf_limit"] == limit
                    if call.purpose == "agent.plan" and deepseek:
                        assert attempt.data["agent_run"]["standalone_plan_depth_limit"] == 1
                        assert attempt.data["agent_run"]["standalone_plan_recovery_enabled"] is True
                        assert "standalone_plan_inventory_account" not in attempt.data["agent_run"]
                    assert call.task_id == attempt.task_id and call.llm_id == agent.model
                    assert call.provider_code == provider_code
                    assert call.agent_id == agent.agent and call.requester_user_id == agent.owner
                    assert attempt.finished_at is not None and not attempt.retryable
                    assert await db.scalar(select(LLMProviderPermit.call_id).where(LLMProviderPermit.call_id == call.id)) is None

            if saved is not None and journey != "missing_ledger":
                recovered = next(call for call in calls if call.id == saved.id)
                assert recovered.task_attempt_id == saved.task_attempt_id
                assert recovered.response_text == saved.response_text

            if rejected:
                assert len(seen) == len(calls) == len(attempts) == current.attempt_count == 1
                assert calls[0].purpose == "agent.plan" and calls[0].status == "completed"
                assert current.next_attempt_at is None and current.plan is None and not children
                return

            if journey == "ambiguous_middle_leaf":
                assert len(seen) == len(calls) == 3
                assert [call.status for call in calls] == ["completed", "completed", "error"]
                assert [call.task_id for call in calls] == [task, children[0].id, children[1].id]
                assert [child.status for child in children] == [TaskStatus.SUCCESS, TaskStatus.ERROR, TaskStatus.ERROR]
                assert children[0].execution_result and children[0].execution_result["result"] == answers[0]
                skipped = children[2]
                assert skipped.data and skipped.data["plan_skipped"] is True
                assert skipped.data["plan_skipped_after_task_id"] == str(children[1].id)
                assert skipped.attempt_count == 0 and not skipped.paused and skipped.cost == 0
                assert skipped.execution_result and skipped.execution_result["success"] is False
                assert current.cost == pytest.approx(sum(call.cost for call in calls))
                assert current.next_attempt_at is None
                return

            if uncertain:
                assert len(seen) == len(attempts) == current.attempt_count == 1
                if journey == "missing_ledger":
                    assert not calls and saved is not None and saved.task_attempt_id is not None
                    attempt = attempts[saved.task_attempt_id]
                    assert attempt.data and attempt.data["agent_run"]["request_run_id"] == str(saved.id)
                else:
                    assert len(calls) == 1 and calls[0].status == "error" and calls[0].response_text == ""
                assert current.plan is None and children == [] and current.cost == 0
                assert current.next_attempt_at is None
                return

            assert [child.status for child in children] == [TaskStatus.SUCCESS] * count
            assert all(not child.paused and child.lease_token is None for child in children)
            assert all(child.execution_result and child.execution_result["tools_used"] == [] for child in children)
            assert len(seen) == len(calls) == count + 2 and len(attempts) == 2 * count + 1
            assert [call.purpose for call in calls] == ["agent.plan", *(["agent.exec"] * count), "agent.plan.synthesis"]
            assert [call.task_id for call in calls] == [task, *(child.id for child in children), task]
            assert all(call.status == "completed" for call in calls)
            if deepseek:
                for index, (call, body) in enumerate(zip(calls, seen, strict=True)):
                    assert call.request_messages == body["messages"]
                    assert call.finish_reason == "stop" and call.upstream_request_id == f"chatcmpl_synthetic_plan_{index}"
                    assert (call.input_tokens, call.output_tokens, call.cache_read_tokens, call.total_tokens) == (8, 4, 3, 12)
                    assert call.usage["prompt_cache_miss_tokens"] == 5
            expected_cost = (5 * 2 + 3 + 4 * 4) / 1_000_000
            assert [call.cost for call in calls] == pytest.approx([expected_cost] * (count + 2))
            assert current.cost == pytest.approx(expected_cost * (count + 2))
            assert current.plan and current.plan["cursor"] == count
            assert current.execution_result["result"] == replies[-1] and current.execution_result["tools_used"] == []
            assert current.attempt_count == count + 1
            assert [attempt.status for attempt in attempts.values() if attempt.task_id == task] == [
                *(["WAITING_CHILDREN"] * count), "SUCCESS",
            ]
            assert calls[0].prompt == requested
            assert tuple(call.prompt for call in calls[1:-1]) == objectives
            assert all(answer in calls[-1].prompt for answer in answers)
    finally:
        release.set()
        await runner.cleanup()
