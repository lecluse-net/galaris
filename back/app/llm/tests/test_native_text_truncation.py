"""Standalone Responses text keeps the legacy truncation wire option."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from httpx import ASGITransport, AsyncClient
from sqlalchemy import select

from app.llm import LLM, LLMProvider
from app.llm.contracts import InferenceRead, InferenceRunEvent, TextInferenceRequest
from app.llm.models import LLMCall
from core.authorize.models import Assignment, Privilege, Role
from core.database import middleware
from core.settings import settings
from core.user import UserModel
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from main import app
from tests import conftest as inference_fixtures
from .stored_inference import remove_admission_flags


responses_sse = inference_fixtures.responses_sse
_API = "/api/llm/openai/inferences"


@pytest.mark.asyncio
@pytest.mark.parametrize(("catalog", "model_name", "strategy", "reasoning", "partial", "historical"), [
    ("openai-api", "gpt-4o-mini", "auto", None, False, False),
    ("openai-api", "gpt-5.4-nano", "disabled", "low", False, False),
    ("openai-api", "gpt-4o-mini", "auto", None, True, False),
    pytest.param("openai-api", "gpt-5.4-nano", "disabled", "low", False, True, id="openai-historical"),
    pytest.param("huggingface", "openai/gpt-oss-120b:groq", "auto", None, False, False, id="hf-live"),
    pytest.param("huggingface", "openai/gpt-oss-120b:groq", "disabled", None, False, True, id="hf-historical"),
    pytest.param("huggingface", "openai/gpt-oss-120b:groq", "disabled", None, True, False, id="hf-truncated"),
])
async def test_responses_text_truncation_retains_original_terminal_and_cost(
    inference_db, committed_database, monkeypatch, unused_tcp_port, responses_sse,
    catalog, model_name, strategy, reasoning, partial, historical,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    privilege = (await db.scalars(select(Privilege).where(Privilege.code == "LLM_API_ACCESS"))).one()
    credentials = {"email": f"plain-{uuid4()}@example.com", "password": "synthetic-text-password"}
    role = Role(code=f"plain-{uuid4()}", privileges=[privilege])
    user = UserModel(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
    db.add_all([role, user])
    await db.flush()
    db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
    if provider is None:
        provider = LLMProvider(name=f"Synthetic {catalog}", catalog_code=catalog)
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    await db.flush()
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == model_name))
    if llm is None:
        llm = LLM(provider=provider, code=f"plain-truncation-{uuid4().hex}", llm_name=model_name, label="Synthetic model")
        db.add(llm)
    llm.cost_per_input_token = 1
    llm.cost_per_output_token = 2
    await db.commit()
    request = TextInferenceRequest(
        llm_id=llm.id, purpose="synthetic.long_context_summary", prompt="Summarize the synthetic corpus.",
        system_prompt="Return concise plain text.", reasoning_effort=reasoning,
        parameters={"openai_truncation": strategy, "max_tokens": 128},
        request_limit=2, count_tokens_before_request=False,
    )
    answer = "The synthetic schedule was approved."
    sent = []

    async def generation(incoming):
        body = await incoming.json()
        sent.append(body)
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        assert body["model"] == llm.llm_name and body["stream"] is True
        assert body["truncation"] == strategy and body["max_output_tokens"] == 128
        if catalog == "huggingface":
            assert "store" not in body
        else:
            assert body["store"] is False
        assert "openai_truncation" not in body and "previous_response_id" not in body and not body.get("tools")
        assert request.prompt in json.dumps(body["input"]) and request.system_prompt in json.dumps(body)
        if reasoning is not None:
            assert body["reasoning"] == {"effort": "low", "summary": "auto", "context": "all_turns"}
            assert body["include"] == ["reasoning.encrypted_content"] and "temperature" not in body
        else:
            assert not body.get("reasoning") and not body.get("include")
        output = [{"type": "message", "id": "synthetic-message", "role": "assistant", "status": "completed",
                   "content": [{"type": "output_text", "annotations": [], "text": answer}]}]
        if reasoning is not None:
            output.insert(0, {"type": "reasoning", "id": "synthetic-reasoning", "status": "completed",
                              "summary": [{"type": "summary_text", "text": "Check the synthetic evidence."}],
                              "encrypted_content": "synthetic-opaque-signature"})
        wire = responses_sse({
            "id": "synthetic-response", "object": "response", "model": llm.llm_name, "created_at": 1,
            "status": "completed", "output": output,
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        })
        if partial:
            stop = next(frame for frame in wire.split("\n\n") if '"response.output_text.done"' in frame)
            wire = wire[:wire.index(stop)]
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30), AsyncClient(transport=ASGITransport(app=app), base_url="http://localhost") as client:
            login = await client.post("/api/auth/login-json", json=credentials)
            assert login.status_code == 200, login.text
            client.headers["Authorization"] = f"Bearer {login.json()['access_token']}"
            admitted = await client.post(_API, params={"prepared": "true"}, json=request.model_dump(mode="json"))
            assert admitted.status_code == 202, admitted.text
            prepared = InferenceRead.model_validate_json(admitted.content)
            assert prepared.status == "prepared" and prepared.request.parameters == request.parameters and not sent
            url = f"{_API}/{prepared.id}"
            if historical:
                await remove_admission_flags(committed_database, prepared.id, "rust_text_truncation")
                prepared = InferenceRead.model_validate_json((await client.get(url)).content)
                assert isinstance(prepared.request, TextInferenceRequest)
                assert not prepared.request.rust_text_truncation and prepared.request.profile_fallback_resolved
            started = await client.post(url + "/commands", json={"action": "start", "expected_revision": prepared.revision})
            assert started.status_code == 200, started.text
            stream = await client.get(url + "/events")
            assert stream.status_code == 200, stream.text
            events = [InferenceRunEvent.model_validate_json(line.removeprefix("data: "))
                      for line in stream.text.splitlines() if line.startswith("data: ")]
            completed = await client.get(url)
            assert completed.status_code == 200, completed.text
            snapshot = InferenceRead.model_validate_json(completed.content)
            assert (await client.get(url + "/events")).text == stream.text
            assert (await client.get(url)).json() == completed.json()
            if reasoning is None and not partial:
                # Unrecognized values remain on the existing route even if an
                # authenticated caller supplies the new internal marker.
                payload = request.model_dump(mode="json")
                payload.update(parameters={"openai_truncation": "invalid"}, rust_text_truncation=True)
                unsupported = await client.post(_API, params={"prepared": "true"}, json=payload)
                assert unsupported.status_code == 202, unsupported.text
                saved = unsupported.json()["request"]
                assert "rust_text_truncation" not in saved and not saved["rust_text_wire"]
                assert saved["parameters"] == {"openai_truncation": "invalid"}
    finally:
        await runner.cleanup()

    [attempt] = snapshot.attempts
    assert attempt.result is not None, snapshot
    assert snapshot.request == prepared.request
    assert [event.result for event in events if event.kind == "result"] == [attempt.result]
    assert len(sent) == 1, attempt.result.metadata
    [call] = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id))).all()
    assert attempt.call_ids == [call.id] and call.inference_attempt_id == attempt.id and call.reasoning_effort == reasoning
    assert any(event.message is not None and event.message.content == answer for event in events)
    if partial:
        assert snapshot.status == "failed" and not attempt.result.success
    else:
        assert snapshot.status == "completed" and attempt.result.result == answer
        assert attempt.result.usage.requests == 1 and attempt.result.cost == pytest.approx(call.cost)
        assert attempt.result.cost > 0
        assert attempt.result.metadata.get("inference_backend") == "rust_text"
    assert isinstance(prepared.request, TextInferenceRequest)
    assert prepared.request.rust_text_truncation is not historical and not prepared.request.rust_text_wire
