"""An external Responses client executes its own stateless function exchange."""

import asyncio
import json
from typing import Any
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from app.llm import LLM, LLMProvider
from app.llm.models import LLMCall, LLMInference, LLMProviderPermit
from core.authorize import Assignment
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import UserModel, create_access_token
from core.util import get_encryption_service
from main import app
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


responses_sse = inference_fixtures.responses_sse
_API = "/api/llm/openai/responses"
_TEXT = "The client reported a synthetic temperature of 23."
_INPUT = {"role": "user", "content": [{"type": "input_text", "text": "Check the local sensor."}]}
_TOOL = {"type": "function", "name": "inspect_sensor", "description": "Read a synthetic sensor.",
         "parameters": {"type": "object", "properties": {"zone": {"type": "string"}},
                        "required": ["zone"], "additionalProperties": False}, "strict": True}


def _events(response: httpx.Response) -> list[dict[str, Any]]:
    return [json.loads(line[5:]) for line in response.text.splitlines() if line.startswith("data:")]


async def _issue(legacy: httpx.AsyncClient, jwt: str, label: str) -> dict[str, str]:
    issued = await legacy.post("/api/auth/me/tokens", headers={"Authorization": f"Bearer {jwt}"}, json={"label": label})
    assert issued.status_code == 201, issued.text
    return {"Authorization": f"Bearer {issued.json()['token']}"}


async def _authorization(db: AsyncSession) -> tuple[UserModel, str]:
    user = UserModel(email=f"responses-tools-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(user)
    await db.flush()
    await grant_privileges(db, user.id, "LLM_API_ACCESS")
    role = (await db.scalars(select(Assignment.role_id).where(Assignment.user_id == user.id))).one()
    jwt = create_access_token({"sub": user.email, "user_id": user.id, "auth_version": user.auth_version,
                               "role_id": role})
    await db.commit()
    return user, jwt


def _identify(response: httpx.Response) -> tuple[UUID, UUID]:
    assert response.status_code == 200, response.text
    return UUID(response.headers["x-galaris-inference-id"]), UUID(response.headers["x-galaris-llm-call-id"])


def _return_tool(body: dict[str, Any], tool: dict[str, Any], *, call_id: str | None = None) -> dict[str, Any]:
    result = {"type": "function_call_output", "call_id": call_id or tool["call_id"], "output": '{"temperature":23}'}
    return {**body, "input": [*body["input"], tool, result]}


def _request_tool(response: httpx.Response) -> dict[str, Any]:
    events = _events(response)
    assert any(event["type"] == "response.function_call_arguments.delta" for event in events)
    [tool] = events[-1]["response"]["output"]
    assert tool["name"] == _TOOL["name"] and tool["arguments"] == '{"zone":"local"}'
    return tool


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", ["comparison", "stop_before_tool_receipt", "stop_during_continuation"])
async def test_responses_tools_continue_with_caller_owned_history(
    inference_db, committed_database, monkeypatch, unused_tcp_port, responses_sse, mode,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic OpenAI", catalog_code="openai-api")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.configuration = {}
    provider.api_key = get_encryption_service().encrypt("synthetic-responses-tools-key")
    await db.flush()
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == "gpt-4o-mini"))
    if llm is None:
        llm = LLM(provider=provider, code=f"responses-tools-{uuid4().hex}", llm_name="gpt-4o-mini",
                  label="Synthetic caller tools")
        db.add(llm)
    llm.cost_per_input_token = 2
    llm.cost_per_cached_input_token = 1
    llm.cost_per_output_token = 4
    await db.commit()
    received: list[dict[str, Any]] = []
    arrived, disconnected, release = asyncio.Event(), asyncio.Event(), asyncio.Event()

    async def generation(incoming: web.Request) -> web.StreamResponse:
        body = await incoming.json()
        received.append(body)
        request_number = len(received)
        assert incoming.headers["Authorization"] == "Bearer synthetic-responses-tools-key"
        assert body["parallel_tool_calls"] is False and body["store"] is False
        assert "previous_response_id" not in body and body["tools"] == [_TOOL]
        if body["input"][-1].get("type") == "function_call_output":
            assert body["input"][-1]["output"] == '{"temperature":23}'
            if mode == "stop_during_continuation":
                arrived.set()
                try:
                    await release.wait()
                finally:
                    disconnected.set()
            item = {"type": "message", "role": "assistant", "status": "completed", "id": f"msg_{request_number}",
                    "content": [{"type": "output_text", "text": _TEXT, "annotations": []}]}
        else:
            item = {"type": "function_call", "id": f"fc_{request_number}", "call_id": f"call_{request_number}",
                    "name": "inspect_sensor", "arguments": '{"zone":"local"}', "status": "completed"}
        wire = responses_sse({
            "id": f"resp_tools_{request_number}", "object": "response", "model": llm.llm_name,
            "created_at": 1, "status": "completed", "output": [item],
            "usage": {"input_tokens": 9, "output_tokens": 4, "total_tokens": 13,
                      "input_tokens_details": {"cached_tokens": 2}},
        })
        if mode == "stop_before_tool_receipt" and request_number == 1:
            reply = web.StreamResponse(headers={"Content-Type":"text/event-stream"})
            await reply.prepare(incoming)
            prefix, _, _ = wire.rpartition("\n\ndata: ")
            await reply.write((prefix + "\n\n").encode())
            try:
                await release.wait()
            finally:
                disconnected.set()
            return reply
        return web.Response(text=wire, content_type="text/event-stream")

    provider_app = web.Application()
    provider_app.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(provider_app, handler_cancellation=True)
    await runner.setup()
    body = {"model": llm.code, "input": [_INPUT], "tools": [_TOOL], "parallel_tool_calls": False,
            "stream": True, "store": False, "max_output_tokens": 128}
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with (
            asyncio.timeout(20), _standalone(settings.POSTGRES_DB) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        ):
            user, jwt = await _authorization(db)
            bearer = await _issue(legacy, jwt, "External tool client")
            if mode == "comparison":
                reference = await legacy.post(_API, headers=bearer, json=body)
                _identify(reference)
                reference_tool = _request_tool(reference)
                reference_next = await legacy.post(_API, headers=bearer, json=_return_tool(body, reference_tool))
                _identify(reference_next)
                assert _TEXT in reference_next.text

            async def stopped(inference: UUID) -> dict[str, Any]:
                await asyncio.wait_for(disconnected.wait(), 4)
                async with asyncio.timeout(4):
                    while True:
                        snapshot = await native.get(f"/api/llm/openai/inferences/{inference}", headers=bearer)
                        if snapshot.status_code == 200 and snapshot.json()["status"] == "stopped":
                            return snapshot.json()
                        await asyncio.sleep(.02)

            if mode == "stop_before_tool_receipt":
                async with native.stream("POST", _API, headers=bearer, json=body) as response:
                    rejected_inference, rejected_call = _identify(response)
                    async for line in response.aiter_lines():
                        if line.startswith("data:") and (item := json.loads(line[5:]))["type"] == "response.output_item.done":
                            interrupted_tool = item["item"]
                            break
                    else:
                        pytest.fail("Expected a provisional function item before the interruption.")
                await stopped(rejected_inference)
                missing = await native.post(_API, headers=bearer, json=_return_tool(body, interrupted_tool))
                assert missing.status_code == 404 and len(received) == 1

            first = await native.post(_API, headers=bearer, json=body)
            inference, first_call = _identify(first)
            tool = _request_tool(first)
            continued = _return_tool(body, tool)
            snapshot = await native.get(f"/api/llm/openai/inferences/{inference}", headers=bearer)
            assert snapshot.json()["status"] == "completed" and "_gateway_tool" not in snapshot.json()["request"]
            physical_before = len(received)

            if mode == "comparison":
                duplicate_token = await _issue(legacy, jwt, "Another token for the same user")
                _, neighbor_jwt = await _authorization(db)
                neighbor = await _issue(legacy, neighbor_jwt, "Unrelated token")
                bad_id = await native.post(_API, headers=bearer, json=_return_tool(body, tool, call_id="call_wrong"))
                assert bad_id.status_code == 422, bad_id.text
                changed = _return_tool(body, {**tool, "arguments": '{"zone":"modified"}'})
                for headers, request in ((bearer, changed), (duplicate_token, continued), (neighbor, continued)):
                    denied = await native.post(_API, headers=headers, json=request)
                    assert denied.status_code == 404, denied.text
                assert len(received) == physical_before

            if mode == "stop_during_continuation":
                pending = asyncio.create_task(native.post(_API, headers=bearer, json=continued))
                try:
                    await asyncio.wait_for(arrived.wait(), 4)
                    pending.cancel()
                    with pytest.raises(asyncio.CancelledError):
                        await pending
                finally:
                    if not pending.done():
                        pending.cancel()
                        await asyncio.gather(pending, return_exceptions=True)
                async with asyncio.timeout(4):
                    while True:
                        async with committed_database() as reader:
                            stopped_op = await reader.scalar(select(LLMInference).where(LLMInference.status == "stopped"))
                        if stopped_op is not None:
                            break
                        await asyncio.sleep(.02)
                terminal = await stopped(stopped_op.id)
                [cancelled_call] = terminal["attempts"][0]["call_ids"]
            else:
                if mode == "comparison":
                    outcomes = await asyncio.gather(*(native.post(_API, headers=bearer, json=continued) for _ in range(2)))
                    second, duplicate = sorted(outcomes, key=lambda answer: answer.status_code)
                    assert duplicate.status_code == 409, duplicate.text
                else:
                    second = await native.post(_API, headers=bearer, json=continued)
                _, second_call = _identify(second)
                assert _TEXT in second.text and _events(second)[-1]["type"] == "response.completed"
            replay = await native.post(_API, headers=bearer, json=continued)
            assert replay.status_code == 409 and len(received) == physical_before + 1, replay.text
            assert received[-1]["input"] == continued["input"]

            async with committed_database() as reader:
                receipt = await reader.get(LLMCall, first_call)
                assert receipt is not None and receipt.status == "completed" and receipt.requester_user_id == user.id
                [call] = receipt.tool_calls
                assert call["name"] == _TOOL["name"] and call["id"] == tool["call_id"] and call["type"] == "function"
                assert call["arguments"] == {"zone":"local"} and call["status"] == "requested"
                assert call.get("started_at") and call.get("completed_at") is None
                for charged_call in [first_call] + ([] if mode == "stop_during_continuation" else [second_call]):
                    charged = await reader.get(LLMCall, charged_call)
                    assert charged is not None and charged.status == "completed"
                    assert charged.input_tokens == 9 and charged.output_tokens == 4
                    assert charged.cache_read_tokens == 2 and charged.cost == pytest.approx((7 * 2 + 2 + 4 * 4) / 1_000_000)
                    assert await reader.get(LLMProviderPermit, charged_call) is None
                if mode == "stop_before_tool_receipt":
                    provisional = await reader.get(LLMCall, rejected_call)
                    assert provisional is not None and provisional.status == "cancelled" and not provisional.tool_calls
                    assert await reader.get(LLMProviderPermit, rejected_call) is None
                if mode == "stop_during_continuation":
                    cancelled_id = UUID(cancelled_call)
                    cancelled = await reader.get(LLMCall, cancelled_id)
                    assert cancelled is not None and cancelled.status == "cancelled"
                    assert await reader.get(LLMProviderPermit, cancelled_id) is None
            if mode == "comparison":
                assert received[0] == received[2]
    finally:
        release.set()
        await runner.cleanup()
