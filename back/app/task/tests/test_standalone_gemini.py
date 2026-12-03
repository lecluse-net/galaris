"""Exercise the explicit Gemini Chat profile through a real native App Task."""

import asyncio
import json
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from typing import Any

import pytest
from aiohttp import web
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent import Agent
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.profile_models import LlmProfile
from app.llm.provider_models import LLM, LLMProvider
from app.task.models import Task, TaskStatus
from app.task.tests.test_standalone_call_recovery import active_command, login, receipt, request_stop
from app.task.tests.test_standalone_task_scheduler import outcome, scheduler, submit
from app.task.tests.test_standalone_task_worker import SyntheticAgent, awaiting_upstream, configure_agent, expect, launch
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.util import get_encryption_service


MODEL = "gemini-3.5-flash-lite"
PREFIX = "/v1beta/openai"
PUBLIC = "Synthetic Gemini answer."
PRIVATE = "private synthetic thought and keyless evidence"


def stream_data(payload: dict[str, Any]) -> bytes:
    return f"data: {json.dumps(payload)}\n\n".encode()


class Gemini:
    def __init__(self, mode: str) -> None:
        self.mode = mode
        self.requests: list[dict[str, Any]] = []
        self.arrived = asyncio.Event()
        self.closed = asyncio.Event()
        self.release = asyncio.Event()

    async def generate(self, request: web.Request) -> web.StreamResponse:
        assert request.headers.get("Authorization") == "Bearer synthetic-gemini-key"
        assert request.headers.get("x-goog-api-key") is None
        self.requests.append(await request.json())
        if self.mode == "rejected":
            return web.json_response({"error": {"message": PRIVATE}}, status=429)
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream; charset=utf-8"})
        await response.prepare(request)
        chunk = {"id": "chatcmpl_synthetic_gemini", "object": "chat.completion.chunk", "model": MODEL, "created": 1}
        await response.write(stream_data({
            **chunk, "choices": [{"index": 0, "finish_reason": None,
                                 "delta": {"role": "assistant", "reasoning_content": PRIVATE}}],
        }))
        await response.write(stream_data({
            **chunk, "choices": [{"index": 0, "finish_reason": None,
                                 "delta": {"content": PUBLIC, "extra_content": {"google": {"thought_signature": PRIVATE}}}}],
        }))
        self.arrived.set()
        if self.mode in {"interrupted", "crash"}:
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
        if self.mode == "stream_error":
            await response.write(stream_data({"error": {"message": PRIVATE}}))
            await response.write_eof()
            return response

        usage = {
            "prompt_tokens": 12, "completion_tokens": 5, "total_tokens": 17,
            "prompt_tokens_details": {"cached_tokens": 3}, "completion_tokens_details": {"reasoning_tokens": 2},
        }
        finished: dict[str, Any] = {**chunk, "choices": [{"index": 0, "finish_reason": "stop", "delta": {}}]}
        if self.mode == "complete_inline":
            finished["usage"] = usage
            await response.write(stream_data(finished))
        else:
            await response.write(stream_data(finished))
            # The usage-only tail follows the stop choice. Reasoning is
            # itemized separately in the provider total, and billed as output.
            usage["completion_tokens"] = 3
            await response.write(stream_data({**chunk, "choices": [], "usage": usage}))
        if self.mode != "partial":
            await response.write(b"data: [DONE]\n\n")
        await response.write_eof()
        return response


@asynccontextmanager
async def provider(port: int, mode: str) -> AsyncIterator[Gemini]:
    wire = Gemini(mode)
    app = web.Application()
    app.router.add_post(PREFIX + "/chat/completions", wire.generate)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        yield wire
    finally:
        wire.release.set()
        await runner.cleanup()


async def configure_gemini(
    factory: async_sessionmaker[AsyncSession], port: int, mode: str,
) -> SyntheticAgent:
    agent = await configure_agent(factory, port, email_domain="example.com")
    async with factory.begin() as db:
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "gemini"))
        if provider is None:
            provider = LLMProvider(name="Synthetic Google Gemini", catalog_code="gemini")
            db.add(provider)
        suffix = "/v1beta" if mode == "wrong_prefix" else PREFIX
        provider.base_url = f"http://127.0.0.1:{port}{suffix}"
        provider.provider_type = "openai_compatible"
        provider.api_key = get_encryption_service().encrypt("synthetic-gemini-key")
        provider.is_active = True
        provider.configuration = {}
        await db.flush()
        model = await db.get(LLM, agent.model)
        owner = await db.get(Agent, agent.agent)
        assert model is not None and owner is not None and owner.profile_id is not None
        model.llm_provider_id = provider.id
        model.llm_name = "gemini-2.5-flash" if mode == "retired" else MODEL
        profile = await db.get(LlmProfile, owner.profile_id)
        assert profile is not None
        profile.text_standard_reasoning_effort = {"auto": None, "no_thinking": "none"}.get(mode, "low")
    return agent


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", [
    "complete_inline", "complete_tail", "partial", "rejected", "stream_error", "interrupted", "crash",
    "retired", "auto", "no_thinking", "wrong_prefix",
])
async def test_standalone_gemini_keeps_exact_profile_and_single_physical_receipt(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, mode: str,
) -> None:
    agent = await configure_gemini(committed_database, unused_tcp_port, mode)
    prompt = "First direct Gemini Task."
    success = mode in {"complete_inline", "complete_tail"}
    refused = mode in {"retired", "auto", "no_thinking", "wrong_prefix"}
    async with provider(unused_tcp_port, mode) as wire:
        # A scheduler proves the positive App journey. Run denied or controlled
        # journeys via the CLI without racing a scheduler's SKIP LOCKED claim.
        if success:
            async with scheduler() as (_, http):
                task = await submit(http, agent, prompt)
                result, call = await outcome(committed_database, task, TaskStatus.SUCCESS)
        else:
            async with _standalone(settings.POSTGRES_DB) as http:
                credentials = (await login(committed_database, http, owner=agent.owner))[1] if mode == "interrupted" else None
                task = await submit(http, agent, prompt)
                process = await launch(task)
                try:
                    if refused:
                        await expect(process, "model_unavailable", 3)
                        async with committed_database() as db:
                            row = await db.get(Task, task)
                            assert row and row.status == TaskStatus.CREATE and row.attempt_count == 0
                            assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == task)) is None
                        assert not wire.requests
                        return
                    if mode in {"crash", "interrupted"}:
                        await awaiting_upstream(process, wire.arrived)
                        assert len(wire.requests) == 1
                        if mode == "crash":
                            process.kill()
                            await process.wait()
                        else:
                            assert credentials is not None
                            command = await active_command(committed_database, task)
                            await request_stop(http, task, command, credentials)
                            await receipt(committed_database, task, "accepted")
                        async with asyncio.timeout(5):
                            await wire.closed.wait()
                        assert not wire.release.is_set()
                    if mode == "crash":
                        async with committed_database.begin() as db:
                            original = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task))).one()
                            assert original.status == "running"
                            await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=:task"),
                                             {"task": task})
                        process = await launch(task)
                    await expect(process, "failed", 1)
                    result, call = await outcome(committed_database, task, TaskStatus.ERROR)
                    if mode == "crash":
                        assert call.id == original.id and call.task_attempt_id == original.task_attempt_id
                finally:
                    if process.returncode is None:
                        process.kill()
                        await process.wait()

        [body] = wire.requests
        assert body == {
            "model": MODEL, "reasoning_effort": "low", "stream": True, "stream_options": {"include_usage": True},
            "messages": [
                {"role": "system", "content": "Answer the task with text only. No tools or access to external resources are available."},
                {"role": "user", "content": prompt},
            ],
        }
        assert call.provider_code == "gemini" and call.llm_id == agent.model and call.reasoning_effort == "low"
        assert call.request_messages == body["messages"] and call.requested_model == MODEL
        assert not call.reasoning and not call.raw_response
        assert PRIVATE not in str((call.error, call.usage, result.execution_result))
        if success:
            assert call.finish_reason == "stop" and call.upstream_request_id == "chatcmpl_synthetic_gemini"
            assert call.response_text == result.execution_result["result"] == PUBLIC
            assert (call.input_tokens, call.output_tokens, call.total_tokens) == (12, 5, 17)
            usage = result.execution_result["usage"]
            assert call.cache_read_tokens == usage["cache_read_tokens"] == 3
            assert call.reasoning_tokens == usage["reasoning_tokens"] == 2
            assert usage["requests"] == 1 and usage["token_quality"] == "exact" and usage["cost_quality"] == "estimated"
            assert call.cost == result.cost == pytest.approx((9 * 2 + 3 + 5 * 4) / 1_000_000)
        else:
            assert not call.response_text and call.upstream_request_id is None
            assert call.status == ("cancelled" if mode == "interrupted" else "error")
        async with committed_database() as db:
            assert await db.get(LLMProviderPermit, call.id) is None
        await expect(await launch(task), "immutable")
        assert len(wire.requests) == 1
