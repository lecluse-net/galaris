"""Exact provider effort, private reasoning and the native Task's single physical slot."""

import asyncio
import json
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from typing import Any
from uuid import UUID

import pytest
from aiohttp import web
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent import Agent
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.profile_models import LlmProfile
from app.llm.provider_models import LLM
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_call_recovery import active_command, login, receipt, request_stop, wait_blocked
from app.task.tests.test_standalone_deepseek_chat import configure_deepseek
from app.task.tests.test_standalone_task_scheduler import outcome, scheduler, submit
from app.task.tests.test_standalone_task_worker import SyntheticAgent, configure_agent, event, expect, launch

PRIVATE = "A PRIVATE synthetic reasoning fragment."
PUBLIC = "The public synthetic answer."


async def configured(
    factory: async_sessionmaker[AsyncSession], port: int, wire: str, effort: str | None,
) -> tuple[SyntheticAgent, int]:
    if wire == "deepseek":
        agent = await configure_deepseek(factory, port, reasoning=effort)
    else:
        agent = await configure_agent(factory, port, email_domain="example.com")
    async with factory.begin() as db:
        owner = await db.get(Agent, agent.agent)
        assert owner is not None and owner.profile_id is not None
        profile_id = owner.profile_id
        if wire == "openai":
            model = await db.get(LLM, agent.model)
            profile = await db.get(LlmProfile, profile_id)
            assert model is not None and profile is not None
            model.llm_name = "gpt-5.4"
            profile.text_standard_reasoning_effort = effort
    return agent, profile_id


def chat(data: dict[str, Any]) -> bytes:
    return f"data: {json.dumps(data)}\n\n".encode()


class Reasoner:
    def __init__(self, wire: str, effort: str | None, mode: str) -> None:
        self.wire = wire
        self.effort = effort
        self.mode = mode
        self.requests: list[dict[str, Any]] = []
        self.arrived = asyncio.Event()
        self.closed = asyncio.Event()
        self.release = asyncio.Event()

    def frames(self) -> tuple[bytes, bytes]:
        reasoning_tokens = 0 if self.effort == "none" else 2
        if self.wire == "deepseek":
            chat_id = {"id": "chatcmpl_synthetic_reasoning", "object": "chat.completion.chunk", "model": "deepseek-v4-pro"}
            progress = chat({
                **chat_id, "choices": [{"index": 0, "delta": {"reasoning_content": PRIVATE}, "finish_reason": None}],
                "usage": None,
            })
            terminal = chat({
                **chat_id, "choices": [{"index": 0, "delta": {"content": PUBLIC}, "finish_reason": None}],
                "usage": None,
            }) + chat({
                **chat_id, "choices": [{"index": 0, "delta": {"content": None}, "finish_reason": "stop"}],
                "usage": {
                    "prompt_tokens": 8, "completion_tokens": 4, "total_tokens": 12,
                    "prompt_cache_hit_tokens": 3, "prompt_cache_miss_tokens": 5,
                    "prompt_tokens_details": {"cached_tokens": 3},
                    "completion_tokens_details": {"reasoning_tokens": reasoning_tokens, "private_sample": PRIVATE},
                },
            }) + b"data: [DONE]\n\n"
            return progress, terminal
        # The preamble text is not labelled until the terminal receipt. Public
        # text must come from the completed answer, not relayed delta fragments.
        progress = event({"type": "response.output_text.delta", "output_index": 1, "delta": PRIVATE})
        terminal = event({"type": "response.completed", "response": {
            "id": "resp_synthetic_reasoning", "status": "completed", "reasoning": {"effort": self.effort},
            "output": [
                {"id": "synthetic-private", "type": "reasoning", "encrypted_content": PRIVATE,
                 "summary": [{"type": "summary_text", "text": PRIVATE}]},
                {"id": "synthetic-preamble", "type": "message", "role": "assistant", "status": "completed",
                 "phase": "commentary", "content": [{"type": "output_text", "text": PRIVATE}]},
                {"id": "synthetic-result", "type": "message", "role": "assistant", "status": "completed",
                 "phase": "final_answer", "content": [{"type": "output_text", "text": PUBLIC}]},
            ],
            "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12,
                      "input_tokens_details": {"cached_tokens": 3},
                      "output_tokens_details": {"reasoning_tokens": reasoning_tokens, "private_sample": PRIVATE}},
        }})
        return progress, terminal

    async def serve(self, request: web.Request) -> web.StreamResponse:
        self.requests.append(await request.json())
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
        await response.prepare(request)
        progress, terminal = self.frames()
        await response.write(progress)
        self.arrived.set()
        if self.mode == "interrupted":
            transport = request.transport
            assert transport is not None
            while not self.release.is_set():
                if transport.is_closing():
                    self.closed.set()
                    return response
                try:
                    await asyncio.wait_for(self.release.wait(), 0.02)
                except TimeoutError:
                    continue
        if self.mode != "partial":
            await response.write(terminal)
        await response.write_eof()
        return response


@asynccontextmanager
async def provider(port: int, wire: str, effort: str | None, mode: str) -> AsyncIterator[Reasoner]:
    remote = Reasoner(wire, effort, mode)
    app = web.Application()
    app.router.add_post("/v1/responses" if wire == "openai" else "/v1/chat/completions", remote.serve)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        yield remote
    finally:
        remote.release.set()
        await runner.cleanup()


@pytest.mark.asyncio
@pytest.mark.parametrize(("wire", "effort", "mode"), [
    ("openai", "high", "complete"),
    ("openai", "xhigh", "complete"),
    ("openai", "none", "complete"),
    ("openai", "high", "interrupted"),
    ("openai", "max", "unqualified"),
    ("openai", None, "unqualified"),
    ("deepseek", "low", "complete"),
    ("deepseek", "high", "partial"),
    ("deepseek", "medium", "unqualified"),
])
async def test_standalone_reasoning_is_explicit_private_and_settled_once(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
    wire: str, effort: str | None, mode: str,
) -> None:
    agent, profile_id = await configured(committed_database, unused_tcp_port, wire, effort)
    async with provider(unused_tcp_port, wire, effort, mode) as remote:
        async with scheduler() as (_, http):
            try:
                credentials = (await login(committed_database, http, owner=agent.owner))[1] if mode == "interrupted" else None
                task = await submit(http, agent, "First private reasoning Task.")
                if mode == "unqualified":
                    await expect(await launch(task), "model_unavailable", 3)
                    async with committed_database() as db:
                        row = await db.get(Task, task)
                        assert row and row.status == TaskStatus.CREATE and row.attempt_count == 0
                        assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == task)) is None
                    assert not remote.requests
                    return
                if credentials is not None:
                    async with asyncio.timeout(7):
                        await remote.arrived.wait()
                    command = await active_command(committed_database, task)
                    await request_stop(http, task, command, credentials)
                    await receipt(committed_database, task, "accepted")
                    async with asyncio.timeout(5):
                        await remote.closed.wait()
                    assert not remote.release.is_set()
                status = TaskStatus.SUCCESS if mode == "complete" else TaskStatus.ERROR
                result, call = await outcome(committed_database, task, status)
                assert len(remote.requests) == 1
                body = remote.requests[0]
                assert "tools" not in body and "include" not in body
                if wire == "openai":
                    assert body["model"] == "gpt-5.4" and body["store"] is False
                    assert body["reasoning"] == {"effort": effort} and "reasoning_effort" not in body
                else:
                    assert body["model"] == "deepseek-v4-pro" and body["thinking"] == {"type": "enabled"}
                    assert body["reasoning_effort"] == effort and "reasoning" not in body
                assert call.reasoning_effort == effort and call.provider_code == ("openai-api" if wire == "openai" else "deepseek")
                assert not call.reasoning and not call.raw_response
                assert PRIVATE not in str((result.execution_result, call.usage, call.request_messages))
                if mode == "complete":
                    assert result.execution_result["result"] == call.response_text == PUBLIC
                    assert call.reasoning_tokens == (0 if effort == "none" else 2)
                    assert call.output_tokens == 4 and call.cache_read_tokens == 3
                    assert result.execution_result["usage"]["reasoning_tokens"] == call.reasoning_tokens
                    assert call.cost == result.cost == pytest.approx((5 * 2 + 3 + 4 * 4) / 1_000_000)
                else:
                    assert not call.response_text
                    assert call.status == ("cancelled" if credentials is not None else "error")
                async with committed_database() as db:
                    attempt = await db.get(TaskAttempt, call.task_attempt_id)
                    assert attempt is not None
                    assert attempt.data["agent_run"]["reasoning_effort"] == effort
                    assert attempt.data["agent_run"]["executor_profile_id"] == profile_id
                    assert PRIVATE not in str(attempt.data)
                    assert await db.get(LLMProviderPermit, call.id) is None
            finally:
                remote.release.set()

        if mode in {"partial", "interrupted"}:
            remote.mode = "complete"
            async with scheduler() as (_, http):
                following = await submit(http, agent, "A distinct reasoning Task.")
                await outcome(committed_database, following, TaskStatus.SUCCESS)
                unchanged, original = await outcome(committed_database, task, TaskStatus.ERROR)
                assert unchanged.revision == result.revision and original.id == call.id
            assert len(remote.requests) == 2


async def task_error(factory: async_sessionmaker[AsyncSession], task: UUID) -> Task:
    async with asyncio.timeout(7):
        while True:
            async with factory() as db:
                row = await db.get(Task, task)
                if row is not None and row.status == TaskStatus.ERROR:
                    return row
            await asyncio.sleep(0.025)


@pytest.mark.asyncio
async def test_standalone_reasoning_refuses_a_profile_changed_after_the_committed_claim(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
) -> None:
    agent, profile_id = await configured(committed_database, unused_tcp_port, "openai", "high")
    async with committed_database.begin() as db:
        await db.execute(text("""
            CREATE FUNCTION public.hold_synthetic_reasoning_claim() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                IF NEW.data->'agent_run' IS NOT NULL AND OLD.data->'agent_run' IS NULL THEN
                    PERFORM pg_advisory_xact_lock(1163612295);
                END IF;
                RETURN NEW;
            END; $$;
        """))
        await db.execute(text("""
            CREATE TRIGGER hold_synthetic_reasoning_claim AFTER UPDATE OF data ON public.task_attempts
            FOR EACH ROW EXECUTE FUNCTION public.hold_synthetic_reasoning_claim()
        """))
    async with provider(unused_tcp_port, "openai", "high", "complete") as remote, scheduler() as (_, http):
        async with committed_database.begin() as editor:
            await editor.execute(text("SET LOCAL application_name='synthetic-reasoning-profile-editor'"))
            async with committed_database.begin() as gate:
                await gate.execute(text("SELECT pg_advisory_xact_lock(1163612295)"))
                blocker = await gate.scalar(text("SELECT pg_backend_pid()"))
                assert blocker is not None
                task = await submit(http, agent, "The effort will change before submission.")
                worker = await wait_blocked(committed_database, blocker, "galaris-standalone-task")
                queued = asyncio.create_task(editor.execute(
                    text("SELECT id FROM users WHERE id=:owner FOR UPDATE"), {"owner": agent.owner},
                ))
                await wait_blocked(committed_database, worker, "synthetic-reasoning-profile-editor")
            await queued
            await active_command(committed_database, task)
            async with committed_database() as observer:
                before = await observer.get(Task, task)
                assert before is not None and before.data["_agent_run_identity"]["reasoning_effort"] == "high"
            profile = await editor.get(LlmProfile, profile_id)
            assert profile is not None
            profile.text_standard_reasoning_effort = "low"

        failed = await task_error(committed_database, task)
        assert failed.attempt_count == 1 and not failed.lease_token
        assert not failed.execution_result["success"] and not remote.requests
        async with committed_database() as db:
            assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == task)) is None
