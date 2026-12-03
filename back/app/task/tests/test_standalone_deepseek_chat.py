"""Qualify direct DeepSeek text Chat through native Task admission and execution."""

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


class DeepSeek:
    def __init__(self, mode: str) -> None:
        self.mode = mode
        self.requests: list[dict[str, Any]] = []
        self.arrived = asyncio.Event()
        self.closed = asyncio.Event()
        self.release = asyncio.Event()

    async def chat(self, request: web.Request) -> web.StreamResponse:
        assert request.headers.get("Authorization") == "Bearer synthetic-deepseek-key"
        self.requests.append(await request.json())
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
        await response.prepare(request)
        call = {"id": "chatcmpl_synthetic_deepseek", "object": "chat.completion.chunk", "model": "deepseek-v4-pro"}
        await response.write(chat_data({
            **call, "choices": [{"index": 0, "delta": {"role": "assistant", "content": "Synthetic DeepSeek answer."},
                                 "finish_reason": None}], "usage": None,
        }))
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
            await response.write(chat_data({
                **call, "choices": [{"index": 0, "delta": {"content": None}, "finish_reason": "stop"}],
                "usage": {
                    "prompt_tokens": 8, "completion_tokens": 4, "total_tokens": 12,
                    "prompt_cache_hit_tokens": 3, "prompt_cache_miss_tokens": 5,
                    "prompt_tokens_details": {"cached_tokens": 3},
                },
            }))
            await response.write(b"data: [DONE]\n\n")
        await response.write_eof()
        return response


def chat_data(payload: dict[str, Any]) -> bytes:
    # DeepSeek Chat uses unnamed SSE messages, not Responses event types.
    return f"data: {json.dumps(payload)}\n\n".encode()


@asynccontextmanager
async def provider(port: int, mode: str) -> AsyncIterator[DeepSeek]:
    wire = DeepSeek(mode)
    app = web.Application()
    app.router.add_post("/v1/chat/completions", wire.chat)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        yield wire
    finally:
        wire.release.set()
        await runner.cleanup()


async def configure_deepseek(
    factory: async_sessionmaker[AsyncSession], port: int, *, reasoning: str | None,
) -> SyntheticAgent:
    # Reuse the standard synthetic App requester/agent/authorization fixture.
    # Select the actual installed DeepSeek catalogue connection before creating
    # a Task, not a model router or monkeypatch that bypasses admission.
    agent = await configure_agent(factory, port, email_domain="example.com")
    async with factory.begin() as db:
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "deepseek"))
        if provider is None:
            provider = LLMProvider(name="Synthetic direct DeepSeek", catalog_code="deepseek")
            db.add(provider)
        provider.base_url = f"http://127.0.0.1:{port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-deepseek-key")
        provider.is_active = True
        provider.configuration = {}
        await db.flush()
        model = await db.get(LLM, agent.model)
        owner = await db.get(Agent, agent.agent)
        assert model is not None and owner is not None and owner.profile_id is not None
        model.llm_provider_id = provider.id
        model.llm_name = "deepseek-v4-pro"
        profile = await db.get(LlmProfile, owner.profile_id)
        assert profile is not None
        profile.text_standard_reasoning_effort = reasoning
    return agent


def check_request(body: dict[str, Any], prompt: str) -> None:
    assert body == {
        "model": "deepseek-v4-pro",
        "messages": [
            {"role": "system", "content": "Answer the task with text only. No tools or access to external resources are available."},
            {"role": "user", "content": prompt},
        ],
        "thinking": {"type": "disabled"},
        "stream": True,
        "stream_options": {"include_usage": True},
    }


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", ["complete", "partial", "interrupted", "default_reasoning"])
async def test_standalone_deepseek_chat_disables_thinking_and_keeps_one_physical_slot(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, mode: str,
) -> None:
    agent = await configure_deepseek(
        committed_database, unused_tcp_port, reasoning=None if mode == "default_reasoning" else "none",
    )
    async with provider(unused_tcp_port, mode) as wire:
        async with scheduler() as (_, http):
            try:
                credentials = (await login(committed_database, http, owner=agent.owner))[1] if mode == "interrupted" else None
                task = await submit(http, agent, "First direct DeepSeek Task.")
                if mode == "default_reasoning":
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
                    async with asyncio.timeout(4):
                        await wire.closed.wait()
                    assert not wire.release.is_set()
                status = TaskStatus.SUCCESS if mode == "complete" else TaskStatus.ERROR
                result, call = await outcome(committed_database, task, status)
                assert len(wire.requests) == 1
                check_request(wire.requests[0], "First direct DeepSeek Task.")
                assert call.provider_code == "deepseek" and call.llm_id == agent.model
                assert call.request_messages == wire.requests[0]["messages"]
                assert call.requested_model == "deepseek-v4-pro"
                assert result.execution_result["success"] is (mode == "complete")
                if mode == "complete":
                    assert call.finish_reason == "stop" and call.upstream_request_id == "chatcmpl_synthetic_deepseek"
                    assert call.response_text == result.execution_result["result"] == "Synthetic DeepSeek answer."
                    assert (call.input_tokens, call.output_tokens, call.cache_read_tokens, call.total_tokens) == (8, 4, 3, 12)
                    assert call.usage["prompt_cache_miss_tokens"] == 5
                    assert call.cost == result.cost == pytest.approx((5 * 2 + 3 + 4 * 4) / 1_000_000)
                    assert result.execution_result["usage"]["token_quality"] == "exact"
                else:
                    assert not call.response_text and call.upstream_request_id is None
                    assert call.status == ("cancelled" if credentials is not None else "error")
                async with committed_database() as db:
                    assert await db.get(LLMProviderPermit, call.id) is None
            finally:
                wire.release.set()

        if mode in {"partial", "interrupted"}:
            # Exercise the restarted scheduler with a fresh Task. A second
            # attempt of the old one could otherwise hide behind an idle test.
            wire.mode = "complete"
            async with scheduler() as (_, http):
                next_task = await submit(http, agent, "A different direct DeepSeek Task.")
                await outcome(committed_database, next_task, TaskStatus.SUCCESS)
                unchanged, original = await outcome(committed_database, task, TaskStatus.ERROR)
                assert original.id == call.id and original.task_attempt_id == call.task_attempt_id
                assert unchanged.revision == result.revision
            assert len(wire.requests) == 2
            check_request(wire.requests[1], "A different direct DeepSeek Task.")
