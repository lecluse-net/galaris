"""Public structured inference preserves the OpenAI Responses truncation option."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from httpx import ASGITransport, AsyncClient
from pydantic import BaseModel
from sqlalchemy import select

from app.llm import LLM, LLMProvider
from app.llm.contracts import InferenceRead, InferenceRunEvent, StructuredInferenceRequest
from app.llm.facade import inference_output_spec, register_inference_output
from app.llm.models import LLMCall, LLMCallEvent
from app.llm.structured_service import StructuredOutputRetry
from core.authorize import Assignment
from core.database import middleware
from core.native_runtime import RuntimeFeature, runtime_binary
from core.settings import settings
from core.user import UserModel, create_access_token
from core.util import get_encryption_service
from main import app
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges
from .stored_inference import remove_admission_flags


responses_sse = inference_fixtures.responses_sse
_API = "/api/llm/openai/inferences"


class Count(BaseModel):
    count: int


def validate(value: Count) -> Count:
    if value.count < 3:
        raise StructuredOutputRetry("Count at least three synthetic entries.")
    return value


@pytest.mark.asyncio
@pytest.mark.parametrize(("model_name", "mode", "truncation", "cancel", "historical"), [
    ("gpt-4o-mini", "tool", "disabled", False, False),
    ("gpt-4.1", "prompted", "auto", False, False),
    ("gpt-4o-mini", "tool", "disabled", True, False),
    pytest.param("gpt-4o-mini", "tool", "disabled", False, True, id="historical"),
])
async def test_openai_responses_structured_truncation_keeps_option_and_call_receipts(
    inference_db, committed_database, monkeypatch, unused_tcp_port, responses_sse,
    model_name, mode, truncation, cancel, historical,
):
    assert runtime_binary(RuntimeFeature.STRUCTURED_OUTPUT) is not None
    assert runtime_binary(RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT) is not None
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    user = UserModel(email=f"truncate-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(user)
    await db.flush()
    await grant_privileges(db, user.id, "LLM_API_ACCESS")
    role = (await db.scalars(select(Assignment.role_id).where(Assignment.user_id == user.id))).one()
    token = create_access_token({"sub": user.email, "user_id": user.id, "auth_version": user.auth_version, "role_id": role})
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic OpenAI", catalog_code="openai-api")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.api_key = get_encryption_service().encrypt("synthetic-truncation-key")
    await db.flush()
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == model_name))
    if llm is None:
        llm = LLM(provider=provider, code=f"truncation-{uuid4().hex}", llm_name=model_name, label="Synthetic model")
        db.add(llm)
    llm.cost_per_input_token = 1
    llm.cost_per_output_token = 2
    await db.commit()
    contract = f"tests.openai-truncation-count.{uuid4()}/v1"
    register_inference_output(contract, Count, validator=validate)
    request = StructuredInferenceRequest(
        llm_id=llm.id, purpose="lab.mechanism_run", prompt="Count the synthetic entries.",
        system_prompt="Return one synthetic count.", allow_profile_fallback=False,
        parameters={"openai_truncation": truncation, "max_tokens": 128},
        output=inference_output_spec(contract, mode=mode), count_tokens_before_request=False,
        output_retries=1, request_limit=2,
    )
    sent = []
    disconnected = asyncio.Event()
    release = asyncio.Event()
    partial = "Synthetic partial count."

    async def generation(incoming):
        body = await incoming.json()
        sent.append(body)
        ordinal = len(sent)
        assert incoming.headers["Authorization"] == "Bearer synthetic-truncation-key"
        assert body["model"] == llm.llm_name and body["stream"] is True and body["store"] is False
        assert body["truncation"] == truncation and body["max_output_tokens"] == 128
        assert "openai_truncation" not in body and "previous_response_id" not in body
        assert not {"reasoning", "include"} & body.keys()
        assert request.prompt in json.dumps(body["input"]) and request.system_prompt in json.dumps(body["input"])
        value = {"count": 1 if ordinal == 1 else 4}
        tool_name = None
        if mode == "tool":
            [definition] = body["tools"]
            tool_name = definition["name"]
            assert tool_name == "final_result" and body["parallel_tool_calls"] is False
        else:
            assert not body.get("tools")
        if tool_name and not cancel:
            output = {"type": "function_call", "id": f"synthetic-tool-{ordinal}",
                      "call_id": f"synthetic-count-{ordinal}", "name": tool_name,
                      "arguments": json.dumps(value), "status": "completed"}
        else:
            output = {"type": "message", "id": f"synthetic-text-{ordinal}", "role": "assistant", "status": "completed",
                      "content": [{"type": "output_text", "text": partial if cancel else json.dumps(value), "annotations": []}]}
        wire = responses_sse({
            "id": f"synthetic-response-{ordinal}", "object": "response", "model": llm.llm_name,
            "created_at": 1, "status": "completed", "output": [output],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        })
        if cancel:
            reply = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await reply.prepare(incoming)
            prefix, _, _ = wire.rpartition("\n\ndata: ")
            await reply.write((prefix + "\n\n").encode())
            try:
                await release.wait()
            finally:
                disconnected.set()
            return reply
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30), AsyncClient(transport=ASGITransport(app=app), base_url="http://localhost",
                                                    headers={"Authorization": f"Bearer {token}"}) as client:
            admitted = await client.post(_API, params={"prepared": "true"}, json=request.model_dump(mode="json"))
            assert admitted.status_code == 202, admitted.text
            prepared = InferenceRead.model_validate_json(admitted.content)
            assert prepared.status == "prepared" and prepared.request.parameters == request.parameters and not sent
            url = f"{_API}/{prepared.id}"
            if historical:
                await remove_admission_flags(
                    committed_database, prepared.id, "rust_responses_truncation", "rust_transport_llm_ids",
                )
                prepared = InferenceRead.model_validate_json((await client.get(url)).content)
            start = await client.post(url + "/commands", json={"action": "start", "expected_revision": prepared.revision})
            assert start.status_code == 200, start.text
            if cancel:
                first_fragment = select(LLMCallEvent.id).where(LLMCallEvent.inference_id == prepared.id,
                    LLMCallEvent.payload["kind"].astext == "message").limit(1)
                async with asyncio.timeout(7):
                    while True:
                        async with committed_database() as reader:
                            if await reader.scalar(first_fragment) is not None:
                                break
                        await asyncio.sleep(.02)
                stop = await client.post(url + "/commands", json={"action": "stop"})
                assert stop.status_code == 200, stop.text
            stream = await client.get(url + "/events")
            assert stream.status_code == 200, stream.text
            events = [InferenceRunEvent.model_validate_json(line.removeprefix("data: "))
                      for line in stream.text.splitlines() if line.startswith("data: ")]
            observed = InferenceRead.model_validate_json((await client.get(url)).content)
            if cancel:
                async with asyncio.timeout(5):
                    await disconnected.wait()
                resume = await client.post(url + "/commands", json={"action": "resume"})
                assert resume.status_code == 409 and len(sent) == 1, resume.text
            if not cancel and mode == "tool":
                unsupported = request.model_dump(mode="json")
                unsupported.update(parameters={"openai_truncation": "invalid"}, rust_responses_truncation=True)
                incompatible = await client.post(_API, params={"prepared": "true"}, json=unsupported)
                assert incompatible.status_code == 202, incompatible.text
                saved = incompatible.json()["request"]
                assert not saved["rust_responses_truncation"] and not saved["rust_transport_llm_ids"]
                assert saved["parameters"] == {"openai_truncation": "invalid"}
            assert InferenceRead.model_validate_json((await client.get(url)).content) == observed
    finally:
        release.set()
        await runner.cleanup()

    [attempt] = observed.attempts
    assert attempt.result is not None
    assert [event.result for event in events if event.kind == "result"] == [attempt.result]
    assert observed.request == prepared.request
    rows = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id).order_by(LLMCall.started_at))).all()
    assert [row.id for row in rows] == attempt.call_ids
    if cancel:
        assert observed.status == "stopped" and not attempt.result.success and attempt.result.structured_output is None
        assert any(message.content == partial for message in attempt.result.messages)
        assert len(rows) == len(sent) == 1 and rows[0].status == "cancelled"
    else:
        assert observed.status == "completed" and attempt.result.structured_output == {"count": 4}, attempt.result.metadata
        assert attempt.result.metadata.get("inference_backend") == "rust_structured"
        assert attempt.result.usage.requests == 2 and len(rows) == len(sent) == 2
        assert all(row.status == "completed" and row.input_tokens == 12 and row.output_tokens == 3 for row in rows)
        assert attempt.result.cost == pytest.approx(sum(row.cost for row in rows))
        assert attempt.result.cost > 0 and "Count at least three synthetic entries." in json.dumps(sent[1]["input"])
        if mode == "tool":
            [receipt] = [item for item in sent[1]["input"] if item.get("type") == "function_call_output"]
            assert receipt["call_id"] == "synthetic-count-1"
    assert prepared.request.rust_responses_truncation is not historical and not prepared.request.rust_generic_output
    assert prepared.request.rust_transport_llm_ids == (() if historical else (llm.id,))
