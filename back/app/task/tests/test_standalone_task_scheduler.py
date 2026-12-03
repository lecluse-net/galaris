"""The opt-in standalone listener schedules real App Tasks and resumes receipts."""

import asyncio
import os
from collections.abc import AsyncIterator
from contextlib import AsyncExitStack, asynccontextmanager
from dataclasses import replace
from datetime import UTC, datetime
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, text, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.models import LLMCall
from app.agent import Agent
from app.llm.profile_models import LlmProfile
from app.llm.provider_models import LLM, LLMProvider
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_task_worker import (
    SyntheticAgent, completed_response, configure_agent, event, expect, launch,
)
from core.http.tests.test_native_http import _LISTENING, _RUNTIME, _standalone
from core.settings import settings
from core.util import get_encryption_service


_ROUTER_MODEL = "deepseek/deepseek-v4.1-flash-1017"
_ROUTER_COST = 0.000023
_TASK_INSTRUCTIONS = (
    "Answer the task with text only. No tools or access to external resources are available."
)


@asynccontextmanager
async def scheduler() -> AsyncIterator[tuple[asyncio.subprocess.Process, httpx.AsyncClient]]:
    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    env = {**os.environ, "PATH": "/nonexistent", "POSTGRES_DB": settings.POSTGRES_DB}
    process = await asyncio.create_subprocess_exec(
        _RUNTIME, "serve-native-http", "--task-scheduler", "127.0.0.1:0",
        stderr=asyncio.subprocess.PIPE, env=env,
    )
    try:
        assert process.stderr is not None
        async with asyncio.timeout(8):
            line = await process.stderr.readline()
        assert line.startswith(_LISTENING), line.decode(errors="replace").strip()
        address = line[len(_LISTENING):].strip().decode("ascii")
        async with httpx.AsyncClient(base_url=f"http://{address}", timeout=3, trust_env=False) as http:
            yield process, http
    finally:
        if process.returncode is None:
            process.terminate()
            try:
                async with asyncio.timeout(10):
                    _, error = await process.communicate()
                assert process.returncode == 0, error
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()


class SyntheticProvider:
    def __init__(self, *, openrouter: bool = False) -> None:
        self.openrouter = openrouter
        self.received: list[str] = []
        self.arrived = asyncio.Event()
        self.release = asyncio.Event()

    async def responses(self, request: web.Request) -> web.Response:
        assert request.headers.get("Authorization") == "Bearer synthetic-standalone-key"
        body = await request.json()
        assert body["stream"] is True and "tools" not in body
        if self.openrouter:
            assert body == {
                "model": _ROUTER_MODEL, "stream": True, "store": False, "temperature": 0.0,
                "reasoning": {"effort": "low"},
                "instructions": _TASK_INSTRUCTIONS,
                "input": [{"role": "user", "content": "One provider submission."}],
            }
        self.received.append(body["input"][-1]["content"])
        self.arrived.set()
        await self.release.wait()
        if self.openrouter:
            terminal = {
                "id": "resp_synthetic_standalone", "status": "completed", "model": _ROUTER_MODEL,
                "output": [{"type": "message", "role": "assistant", "status": "completed",
                            "id": "msg-synthetic", "content": [{"type": "output_text", "text": "A synthetic answer"}]}],
                "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12, "cost": str(_ROUTER_COST),
                          "input_tokens_details": {"cached_tokens": 3, "cache_write_tokens": 1}},
            }
            return web.Response(body=event({"type": "response.completed", "response": terminal}),
                                content_type="text/event-stream")
        return completed_response()


@asynccontextmanager
async def provider(port: int, *, openrouter: bool = False) -> AsyncIterator[SyntheticProvider]:
    wire = SyntheticProvider(openrouter=openrouter)
    app = web.Application()
    app.router.add_post("/api/v1/responses" if openrouter else "/v1/responses", wire.responses)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        yield wire
    finally:
        wire.release.set()
        await runner.cleanup()


async def submit(http: httpx.AsyncClient, agent: SyntheticAgent, objective: str) -> UUID:
    response = await http.post("/api/tasks", headers=agent.headers, json={
        "label": "Synthetic queued Task", "agent_id": agent.agent, "ai": True,
        "objective": f"<p>{objective}</p>",
    })
    assert response.status_code == 201, response.text
    return UUID(response.json()["id"])


async def outcome(
    factory: async_sessionmaker[AsyncSession], task: UUID, status: TaskStatus,
) -> tuple[Task, LLMCall]:
    async with asyncio.timeout(8):
        while True:
            async with factory() as db:
                row = await db.get(Task, task)
                if row is not None and row.status == status:
                    call = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task))).one()
                    attempt = (await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task))).one()
                    assert row.attempt_count == 1 and row.lease_token is None
                    assert call.task_attempt_id == attempt.id
                    return row, call
            await asyncio.sleep(0.03)


async def arrived(wire: SyntheticProvider) -> None:
    async with asyncio.timeout(8):
        await wire.arrived.wait()


async def configure_openrouter_task(
    factory: async_sessionmaker[AsyncSession], port: int, *, incompatible: str | None = None,
) -> SyntheticAgent:
    agent = await configure_agent(factory, port)
    async with factory.begin() as db:
        router = (await db.scalars(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))).one()
        model = (await db.scalars(select(LLM).where(
            LLM.llm_provider_id == router.id, LLM.llm_name == _ROUTER_MODEL,
        ))).one()
        owner = await db.get(Agent, agent.agent)
        assert owner is not None
        profile = await db.get(LlmProfile, owner.profile_id)
        assert profile is not None and model.primary_capability == "vision"
        assert "chat" in model.service_capabilities
        profile.text_standard_llm_id = model.id
        profile.text_standard_reasoning_effort = "high" if incompatible == "effort" else "low"
        if incompatible == "no_chat":
            model.service_capabilities = ["vision"]
        router.base_url = f"http://127.0.0.1:{port}/api/v1"
        router.api_key = get_encryption_service().encrypt("synthetic-standalone-key")
        router.is_active = True
        await db.execute(update(LlmProfile).where(LlmProfile.is_default_fallback).values(is_default_fallback=False))
        if incompatible == "fallback":
            db.add(LlmProfile(label="Synthetic Task fallback", is_default_fallback=True, text_standard_llm_id=agent.model))
        return replace(agent, model=model.id, provider=router.id)


@pytest.mark.asyncio
async def test_native_task_scheduler_walks_past_ineligible_pages_and_a_locked_task(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    # Older, non-matching rows share a timestamp. They span multiple windows
    # and must retain their original revision, status and attempt count.
    skipped = [uuid4() for _ in range(70)]
    async with committed_database.begin() as db:
        db.add_all([
            Task(id=key, label="Synthetic non-AI queued Task", agent_id=agent.agent,
                 ai=False, status=TaskStatus.CREATE, created_at=datetime(2021, 1, 2, tzinfo=UTC),
                 requester_user_id=agent.owner, created_by=agent.owner)
            for key in skipped
        ])

    async with provider(unused_tcp_port) as wire:
        wire.release.set()
        async with _standalone(settings.POSTGRES_DB) as http:
            blocked = await submit(http, agent, "First Task held by a transaction.")
            ready = await submit(http, agent, "Second Task remains eligible.")
            with pytest.raises(TimeoutError):
                async with asyncio.timeout(0.5):
                    await wire.arrived.wait()
        async with AsyncExitStack() as stack:
            async with committed_database.begin() as blocker:
                await blocker.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": blocked})
                await stack.enter_async_context(scheduler())
                second, _ = await outcome(committed_database, ready, TaskStatus.SUCCESS)
                assert second.execution_result["result"] == "A synthetic answer"
                assert wire.received == ["Second Task remains eligible."]
            await outcome(committed_database, blocked, TaskStatus.SUCCESS)
    assert wire.received == ["Second Task remains eligible.", "First Task held by a transaction."]
    async with committed_database() as db:
        rows = (await db.scalars(select(Task).where(Task.id.in_(skipped)))).all()
        assert len(rows) == len(skipped)
        assert all(row.status == TaskStatus.CREATE and row.attempt_count == 0 and row.revision == 1 for row in rows)


@pytest.mark.asyncio
@pytest.mark.parametrize("receipt_committed", [True, False], ids=["lost_ack", "lost_receipt"])
@pytest.mark.parametrize("openrouter", [False, True], ids=["openai", "openrouter"])
async def test_native_scheduler_restart_does_not_repeat_a_possibly_submitted_call(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, receipt_committed: bool, openrouter: bool,
) -> None:
    configure = configure_openrouter_task if openrouter else configure_agent
    agent = await configure(committed_database, unused_tcp_port)
    async with provider(unused_tcp_port, openrouter=openrouter) as wire:
        async with scheduler() as (process, http):
            task = await submit(http, agent, "One provider submission.")
            await arrived(wire)
            async with committed_database.begin() as blocker:
                await blocker.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": task})
                if receipt_committed:
                    wire.release.set()
                    async with asyncio.timeout(6):
                        while True:
                            async with committed_database() as db:
                                ledger = await db.scalar(select(LLMCall).where(LLMCall.task_id == task))
                                if ledger is not None and ledger.status == "completed":
                                    break
                            await asyncio.sleep(0.03)
                process.kill()
                await process.wait()
            wire.release.set()

        async with committed_database.begin() as db:
            prior = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task))).one()
            assert prior.status == ("completed" if receipt_committed else "running")
            if receipt_committed:
                await db.execute(update(LLMProvider).where(LLMProvider.id == agent.provider).values(is_active=False))
            # Force only the synthetic TTL, not the receipt, attempt or Task phase.
            await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=:id"),
                             {"id": task})

        async with scheduler():
            status = TaskStatus.SUCCESS if receipt_committed else TaskStatus.ERROR
            result, call = await outcome(committed_database, task, status)
            assert result.execution_result["success"] is receipt_committed
            assert call.id == prior.id and call.task_attempt_id == prior.task_attempt_id
            assert call.status == ("completed" if receipt_committed else "error")
            assert call.llm_id == agent.model and call.provider_code == ("openrouter" if openrouter else "openai-api")
            assert call.reasoning_effort == ("low" if openrouter else None)
            if receipt_committed:
                assert result.execution_result["result"] == "A synthetic answer"
                assert result.cost == call.cost == pytest.approx(_ROUTER_COST if openrouter else 29 / 1_000_000)
                if openrouter:
                    assert call.requested_model == _ROUTER_MODEL and call.cache_write_tokens == 1
        assert wire.received == ["One provider submission."]


@pytest.mark.asyncio
@pytest.mark.parametrize("incompatible", ["effort", "no_chat", "fallback"])
async def test_standalone_openrouter_keeps_unqualified_tasks_unclaimed(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, incompatible: str,
) -> None:
    agent = await configure_openrouter_task(committed_database, unused_tcp_port, incompatible=incompatible)
    async with provider(unused_tcp_port, openrouter=True) as wire, _standalone(settings.POSTGRES_DB) as http:
        task = await submit(http, agent, "One provider submission.")
        await expect(await launch(task), "model_unavailable", 3)
        async with committed_database() as db:
            row = await db.get(Task, task)
            assert row and row.status == TaskStatus.CREATE and row.attempt_count == 0
            assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == task)) is None
        assert not wire.received


@pytest.mark.asyncio
async def test_native_task_scheduler_shutdown_drains_one_submission_and_stops_admitting(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    async with provider(unused_tcp_port) as wire, scheduler() as (process, http):
        first = await submit(http, agent, "Current Task submitted before stopping.")
        await arrived(wire)
        waiting = await submit(http, agent, "Next Task should remain in the queue.")
        process.terminate()
        async with asyncio.timeout(5):
            while True:
                try:
                    await http.get("/api/health/live")
                except (httpx.ConnectError, httpx.ReadError, httpx.RemoteProtocolError):
                    break
                await asyncio.sleep(0.03)
        wire.release.set()
        async with asyncio.timeout(8):
            _, error = await process.communicate()
        assert process.returncode == 0, error
        await outcome(committed_database, first, TaskStatus.SUCCESS)
        async with committed_database() as db:
            queued = await db.get(Task, waiting)
            assert queued and queued.status == TaskStatus.CREATE and queued.attempt_count == 0
            assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == waiting)) is None
        assert wire.received == ["Current Task submitted before stopping."]
