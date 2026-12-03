"""Exercise the direct Claude Messages wire through a real native App Task."""

import asyncio
import json
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from typing import Any

import pytest
from aiohttp import web
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent import Agent
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.profile_models import LlmProfile
from app.llm.provider_models import LLM, LLMProvider
from app.task.models import Task, TaskStatus
from app.task.tests.test_standalone_call_recovery import active_command, login, receipt, request_stop
from app.task.tests.test_standalone_task_scheduler import outcome, scheduler, submit
from app.task.tests.test_standalone_task_worker import SyntheticAgent, configure_agent, expect, launch
from core.util import get_encryption_service


MODEL = "claude-sonnet-4-6"
CATALOG = "anthropic-api"
PUBLIC = "Synthetic Claude answer."
PRIVATE = "unsuitable upstream evidence"


def event(kind: str, **fields: Any) -> bytes:
    return f"event: {kind}\ndata: {json.dumps({'type': kind, **fields})}\n\n".encode()


class Messages:
    def __init__(self, mode: str) -> None:
        self.mode = mode
        self.requests: list[dict[str, Any]] = []
        self.arrived = asyncio.Event()
        self.closed = asyncio.Event()
        self.release = asyncio.Event()

    async def generate(self, request: web.Request) -> web.StreamResponse:
        assert request.headers.get("x-api-key") == "synthetic-anthropic-key"
        assert request.headers.get("anthropic-version") == "2023-06-01"
        assert request.headers.get("Authorization") is None
        assert request.headers.get("anthropic-beta") is None
        self.requests.append(await request.json())
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream; charset=utf-8"})
        await response.prepare(request)
        await response.write(event("message_start", message={
            "id": "msg_synthetic_standalone", "type": "message", "role": "assistant", "model": MODEL,
            "content": [], "stop_reason": None, "stop_sequence": None,
            "usage": {"input_tokens": 5, "cache_read_input_tokens": 3,
                      "cache_creation_input_tokens": 2, "output_tokens": 1},
        }))
        await response.write(event("content_block_start", index=0, content_block={"type": "text", "text": ""}))
        await response.write(event("ping"))
        await response.write(event("content_block_delta", index=0, delta={"type": "text_delta", "text": "Synthetic "}))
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
        if self.mode == "upstream_error":
            await response.write(event("error", error={"type": "overloaded_error", "message": PRIVATE}))
            await response.write_eof()
            return response
        await response.write(event("content_block_delta", index=0, delta={"type": "text_delta", "text": "Claude answer."}))
        await response.write(event("content_block_stop", index=0))
        if self.mode == "unexpected_thinking":
            await response.write(event("content_block_start", index=1, content_block={"type": "thinking", "thinking": ""}))
            await response.write(event("content_block_delta", index=1,
                                       delta={"type": "thinking_delta", "thinking": PRIVATE}))
            await response.write(event("content_block_stop", index=1))
        await response.write(event("message_delta", delta={"stop_reason": None, "stop_sequence": None},
                                   usage={"output_tokens": 2}))
        stop = "max_tokens" if self.mode == "truncated" else "end_turn"
        await response.write(event("message_delta", delta={"stop_reason": stop, "stop_sequence": None},
                                   usage={"output_tokens": 4, "input_tokens": 5}))
        if self.mode != "partial":
            await response.write(event("message_stop"))
        await response.write_eof()
        return response


@asynccontextmanager
async def provider(port: int, mode: str) -> AsyncIterator[Messages]:
    wire = Messages(mode)
    app = web.Application()
    app.router.add_post("/v1/messages", wire.generate)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        yield wire
    finally:
        wire.release.set()
        await runner.cleanup()


async def configure_anthropic(
    factory: async_sessionmaker[AsyncSession], port: int, effort: str | None,
) -> SyntheticAgent:
    agent = await configure_agent(factory, port, email_domain="example.com")
    async with factory.begin() as db:
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == CATALOG))
        if provider is None:
            provider = LLMProvider(name="Synthetic Anthropic Messages", catalog_code=CATALOG)
            db.add(provider)
        provider.provider_type = "openai_compatible"
        provider.base_url = f"http://127.0.0.1:{port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-anthropic-key")
        provider.is_active = True
        provider.configuration = {}
        await db.flush()
        model = await db.get(LLM, agent.model)
        owner = await db.get(Agent, agent.agent)
        assert model is not None and owner is not None and owner.profile_id is not None
        model.llm_provider_id = provider.id
        model.llm_name = MODEL
        profile = await db.get(LlmProfile, owner.profile_id)
        assert profile is not None
        profile.text_standard_reasoning_effort = effort
    return agent


@pytest.mark.asyncio
@pytest.mark.parametrize(("mode", "effort"), [
    ("complete", "none"), ("partial", "none"), ("upstream_error", "none"),
    ("truncated", "none"), ("unexpected_thinking", "none"), ("interrupted", "none"),
    ("unsupported", "high"), ("unsupported", None),
])
async def test_standalone_anthropic_one_messages_slot_needs_complete_receipt(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
    mode: str, effort: str | None,
) -> None:
    agent = await configure_anthropic(committed_database, unused_tcp_port, effort)
    prompt = "First direct Claude Task."
    async with provider(unused_tcp_port, mode) as wire:
        async with scheduler() as (_, http):
            try:
                credentials = (await login(committed_database, http, owner=agent.owner))[1] if mode == "interrupted" else None
                task = await submit(http, agent, prompt)
                if mode == "unsupported":
                    await expect(await launch(task), "model_unavailable", 3)
                    async with committed_database() as db:
                        row = await db.get(Task, task)
                        assert row and row.status == TaskStatus.CREATE and row.attempt_count == 0
                        assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == task)) is None
                    assert not wire.requests
                    return
                if credentials is not None:
                    async with asyncio.timeout(7):
                        await wire.arrived.wait()
                    command = await active_command(committed_database, task)
                    await request_stop(http, task, command, credentials)
                    await receipt(committed_database, task, "accepted")
                    async with asyncio.timeout(5):
                        await wire.closed.wait()
                result, call = await outcome(committed_database, task, (
                    TaskStatus.SUCCESS if mode == "complete" else TaskStatus.ERROR
                ))
                [body] = wire.requests
                assert body == {
                    "model": MODEL, "max_tokens": 4096, "thinking": {"type": "disabled"}, "stream": True,
                    "system": "Answer the task with text only. No tools or access to external resources are available.",
                    "messages": [{"role": "user", "content": prompt}],
                }
                assert call.llm_id == agent.model and call.provider_code == CATALOG and not call.is_subscription
                assert call.request_messages == body["messages"] and call.requested_model == MODEL
                assert not call.reasoning and not call.raw_response
                assert PRIVATE not in str((call.error, call.usage, result.execution_result))
                if mode == "complete":
                    assert call.finish_reason == "end_turn" and call.upstream_request_id == "msg_synthetic_standalone"
                    assert call.response_text == result.execution_result["result"] == PUBLIC
                    usage = result.execution_result["usage"]
                    assert (call.input_tokens, call.output_tokens, call.total_tokens) == (10, 4, 14)
                    assert call.cache_read_tokens == usage["cache_read_tokens"] == 3
                    assert call.cache_write_tokens == usage["cache_write_tokens"] == 2
                    assert usage["requests"] == 1 and usage["token_quality"] == "exact"
                    assert usage["cost_quality"] == "estimated"
                    assert call.cost == result.cost == pytest.approx((5 * 2 + 3 + 2 * 2 + 4 * 4) / 1_000_000)
                else:
                    assert not call.response_text and call.upstream_request_id is None
                    assert call.status == ("cancelled" if credentials is not None else "error")
                async with committed_database() as db:
                    assert await db.get(LLMProviderPermit, call.id) is None
            finally:
                wire.release.set()

        if mode != "complete":
            wire.mode = "complete"
            async with scheduler() as (_, http):
                another = await submit(http, agent, "A different direct Claude Task.")
                await outcome(committed_database, another, TaskStatus.SUCCESS)
                unchanged, original = await outcome(committed_database, task, TaskStatus.ERROR)
                assert unchanged.revision == result.revision and original.id == call.id
            assert len(wire.requests) == 2
