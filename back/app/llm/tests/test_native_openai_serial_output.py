"""The public durable API keeps OpenAI's opt-in serial-tool setting without the SDK."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from httpx import ASGITransport, AsyncClient
from pydantic import BaseModel
from sqlalchemy import select

from app.llm import LLM, LLMProvider, protocol_inference
from app.llm.contracts import InferenceCommand, InferenceRead, InferenceRunEvent, StructuredInferenceRequest
from app.llm.facade import inference_output_spec, register_inference_output
from app.llm.models import LLMCall, LLMCallEvent
from app.llm.structured_service import StructuredOutputRetry
from core.authorize.models import Assignment, Privilege, Role
from core.database import middleware
from core.native_runtime import RuntimeFeature, runtime_binary
from core.settings import settings
from core.user import UserModel
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from main import app
from tests import conftest as inference_fixtures
from .stored_inference import remove_admission_flags


responses_sse = inference_fixtures.responses_sse
_API = "/api/llm/openai/inferences"


class Count(BaseModel):
    count: int


@pytest.mark.asyncio
@pytest.mark.parametrize(("mode", "historical"), [
    ("validation", False),
    ("stop_before_read", False),
    ("stop_after_read", False),
    pytest.param("validation", True, id="historical"),
])
@pytest.mark.parametrize(("model_name", "effort"), [
    pytest.param("gpt-4o-mini", None, id="plain"),
    pytest.param("gpt-5.4", "low", id="reasoning_low"),
    pytest.param("gpt-5.4", "medium", id="reasoning_medium"),
])
async def test_openai_responses_serial_output_through_public_inference(
    inference_db, committed_database, monkeypatch, unused_tcp_port, responses_sse, mode, model_name, effort, historical,
):
    assert runtime_binary(RuntimeFeature.STRUCTURED_OUTPUT) is not None
    assert runtime_binary(RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT) is not None
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    grant = (await db.scalars(select(Privilege).where(Privilege.code == "LLM_API_ACCESS"))).one()
    credentials = {"email": f"count-{uuid4()}@example.com", "password": "synthetic-count-password"}
    user = UserModel(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
    role = Role(code=f"serial-count-{uuid4()}", privileges=[grant])
    db.add_all([user, role])
    await db.flush()
    db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic OpenAI", catalog_code="openai-api")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.api_key = get_encryption_service().encrypt("synthetic-count-key")
    await db.flush()
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == model_name))
    if llm is None:
        llm = LLM(provider=provider, code=f"serial-count-{uuid4().hex}", llm_name=model_name, label="Synthetic model")
        db.add(llm)
    llm.cost_per_input_token = 1
    llm.cost_per_output_token = 2
    await db.commit()
    validated = []

    def validate(value: Count) -> Count:
        validated.append(value.count)
        if value.count < 3:
            raise StructuredOutputRetry("Count at least three synthetic entries.")
        return value

    contract = f"tests.openai-serial-count.{uuid4()}/v1"
    register_inference_output(contract, Count, validator=validate)
    request = StructuredInferenceRequest(
        llm_id=llm.id, purpose="lab.mechanism_run", prompt="Count the synthetic entries.",
        system_prompt="Return one synthetic count.", allow_profile_fallback=False, reasoning_effort=effort,
        parameters={"parallel_tool_calls": False, "max_tokens": 128},
        output=inference_output_spec(contract, mode="tool"), count_tokens_before_request=False,
        output_retries=1, request_limit=2,
    )
    sent = []
    arrived = asyncio.Event()
    headers_received = asyncio.Event()
    disconnected = asyncio.Event()
    release = asyncio.Event()
    partial = "Synthetic partial count."
    reasoning = {"type": "reasoning", "id": "synthetic-reasoning", "status": "completed",
                 "summary": [{"type": "summary_text", "text": "Check the synthetic evidence."}],
                 "encrypted_content": "synthetic-opaque-state"}
    if mode == "stop_before_read":
        journal_wire = protocol_inference._wire

        async def hold_headers(capture, value):
            if value.get("phase") == "headers" and not headers_received.is_set():
                # The actual upstream is open. Pause just before the consumer
                # receives its stream so Stop always wins the ownership handoff.
                headers_received.set()
                await asyncio.Future()
            await journal_wire(capture, value)

        monkeypatch.setattr(protocol_inference, "_wire", hold_headers)

    async def generation(incoming):
        body = await incoming.json()
        sent.append(body)
        ordinal = len(sent)
        assert incoming.headers["Authorization"] == "Bearer synthetic-count-key"
        assert body["model"] == llm.llm_name and body["stream"] is True
        assert body["store"] is False and body["parallel_tool_calls"] is False and body["max_output_tokens"] == 128
        assert "previous_response_id" not in body
        if effort is None:
            assert "reasoning" not in body and "include" not in body
        else:
            assert body["reasoning"] == {"effort": effort, "summary": "auto", "context": "all_turns"}
            assert body["include"] == ["reasoning.encrypted_content"] and "temperature" not in body
            previous = [item for item in body["input"] if item.get("type") == "reasoning"]
            if ordinal == 2 and mode == "validation":
                # The self-contained signed item can be replayed on the same
                # route. The item with only a remote ID cannot be resumed.
                [replayed] = previous
                assert replayed["encrypted_content"] == reasoning["encrypted_content"]
                assert replayed["summary"] == reasoning["summary"]
                assert replayed.get("id") == reasoning["id"]
            else:
                assert not previous
        assert request.prompt in json.dumps(body["input"]) and request.system_prompt in json.dumps(body["input"])
        [tool] = body["tools"]
        assert tool["name"] == "final_result"
        holding = mode != "validation" and ordinal == 1
        output = [{"type": "function_call", "id": f"synthetic-item-{ordinal}",
                   "call_id": f"synthetic-call-{ordinal}", "name": tool["name"],
                   "arguments": json.dumps({"count": 1 if ordinal == 1 else 4}), "status": "completed"}]
        if holding:
            output = [{"type": "message", "id": "synthetic-prefix", "role": "assistant", "status": "completed",
                       "content": [{"type": "output_text", "text": partial, "annotations": []}]}]
        if effort is not None and not holding and ordinal == 1:
            output[:0] = [reasoning, {"type": "reasoning", "id": "synthetic-remote-only", "summary": [], "status": "completed"}]
        wire = responses_sse({
            "id": f"synthetic-response-{ordinal}", "object": "response", "model": llm.llm_name,
            "created_at": 1, "status": "completed", "output": output,
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15,
                      "output_tokens_details": {"reasoning_tokens": 1 if effort is not None else 0}},
        })
        if holding:
            reply = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await reply.prepare(incoming)
            prefix, _, _ = wire.rpartition("\n\ndata: ")
            await reply.write((prefix + "\n\n").encode())
            arrived.set()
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
        async with asyncio.timeout(25), AsyncClient(transport=ASGITransport(app=app), base_url="http://localhost") as client:
            login = await client.post("/api/auth/login-json", json=credentials)
            assert login.status_code == 200, login.text
            client.headers["Authorization"] = f"Bearer {login.json()['access_token']}"
            response = await client.post(_API, params={"prepared": "true"}, json=request.model_dump(mode="json"))
            assert response.status_code == 202, response.text
            prepared = InferenceRead.model_validate_json(response.content)
            assert prepared.status == "prepared" and prepared.request.parameters == request.parameters and not sent
            url = f"{_API}/{prepared.id}"
            if historical:
                await remove_admission_flags(
                    committed_database, prepared.id, "rust_generic_output", "rust_transport_llm_ids",
                )
                prepared = InferenceRead.model_validate_json((await client.get(url)).content)
            started = await client.post(url + "/commands", json={"action": "start", "expected_revision": prepared.revision})
            assert started.status_code == 200, started.text
            if mode != "validation":
                async with asyncio.timeout(5):
                    await arrived.wait()
                    if mode == "stop_before_read":
                        await headers_received.wait()
                    else:
                        first_fragment = select(LLMCallEvent.id).where(
                            LLMCallEvent.inference_id == prepared.id,
                            LLMCallEvent.payload["kind"].astext == "message",
                        ).limit(1)
                        while True:
                            async with committed_database() as reader:
                                if await reader.scalar(first_fragment) is not None:
                                    break
                            await asyncio.sleep(.02)
                stopped = await client.post(url + "/commands", json={"action": "stop"})
                assert stopped.status_code == 200, stopped.text
            stream = await client.get(url + "/events")
            assert stream.status_code == 200, stream.text
            events = [InferenceRunEvent.model_validate_json(line.removeprefix("data: "))
                      for line in stream.text.splitlines() if line.startswith("data: ")]
            original = InferenceRead.model_validate_json((await client.get(url)).content)
            [original_attempt] = original.attempts
            assert original_attempt.result is not None and original.request == prepared.request
            assert [event.result for event in events if event.kind == "result"] == [original_attempt.result]
            if mode != "validation":
                assert original.status == "stopped" and len(sent) == 1 and not validated
                assert original_attempt.result.structured_output is None and not original_attempt.result.success
                assert any(message.content == partial for message in original_attempt.result.messages) == (mode == "stop_after_read")
                async with asyncio.timeout(5):
                    await disconnected.wait()
                unsafe = await client.post(url + "/commands", json={"action": "resume"})
                assert unsafe.status_code == 409 and len(sent) == 1, unsafe.text
                command = await client.post(url + "/commands", json={"action": "replay"})
                assert command.status_code == 200, command.text
                replay = InferenceCommand.model_validate_json(command.content)
                assert replay.replay_id is not None and replay.replay_id != original.id
                replay_url = f"{_API}/{replay.replay_id}"
                replay_events = await client.get(replay_url + "/events")
                assert replay_events.status_code == 200, replay_events.text
                complete = InferenceRead.model_validate_json((await client.get(replay_url)).content)
                assert complete.replay_of_id == original.id and complete.request == original.request
                assert InferenceRead.model_validate_json((await client.get(url)).content) == original
            else:
                complete = original
                # The caller cannot smuggle an unrelated value into this renderer.
                payload = request.model_dump(mode="json")
                payload.update(parameters={"parallel_tool_calls": True}, rust_generic_output=True)
                denied = await client.post(_API, params={"prepared": "true"}, json=payload)
                assert denied.status_code == 202, denied.text
                persisted = denied.json()["request"]
                assert not persisted["rust_generic_output"] and not persisted["rust_transport_llm_ids"]
                assert persisted["parameters"] == {"parallel_tool_calls": True}
                if effort is not None:
                    payload.update(parameters=request.parameters, reasoning_effort="high")
                    unqualified = await client.post(_API, params={"prepared": "true"}, json=payload)
                    assert unqualified.status_code == 202, unqualified.text
                    saved = unqualified.json()["request"]
                    assert saved["reasoning_effort"] == "high" and not saved["rust_generic_output"]
                    assert not saved["rust_transport_llm_ids"]
    finally:
        release.set()
        await runner.cleanup()

    [attempt] = complete.attempts
    assert attempt.result is not None, complete
    assert complete.status == "completed" and attempt.result.structured_output == {"count": 4}, attempt.result.metadata
    assert attempt.result.metadata.get("inference_backend") == "rust_structured"
    assert prepared.request.rust_generic_output is not historical
    assert prepared.request.rust_transport_llm_ids == (() if historical else (llm.id,))
    assert prepared.request.reasoning_effort == effort
    rows = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id).order_by(LLMCall.started_at))).all()
    assert len(rows) == len(sent) == 2
    assert all(row.reasoning_effort == effort for row in rows)
    assert attempt.result.usage.reasoning_tokens == (attempt.result.usage.requests if effort else 0)
    assert [row.id for row in rows if row.inference_attempt_id == attempt.id] == attempt.call_ids
    assert attempt.result.cost == pytest.approx(sum(row.cost for row in rows if row.inference_attempt_id == attempt.id))
    assert attempt.result.cost > 0
    if mode == "validation":
        assert validated == [1, 4] and attempt.result.usage.requests == 2
        assert all(row.status == "completed" for row in rows)
        [receipt] = [item for item in sent[1]["input"] if item.get("type") == "function_call_output"]
        assert receipt["call_id"] == "synthetic-call-1" and "Count at least three synthetic entries." in receipt["output"]
    else:
        assert validated == [4] and attempt.result.usage.requests == 1
        assert rows[0].inference_attempt_id == original_attempt.id and rows[0].status == "cancelled"
        assert rows[1].inference_attempt_id == attempt.id and rows[1].status == "completed"
        assert not any(item.get("type") == "function_call_output" for item in sent[1]["input"])
