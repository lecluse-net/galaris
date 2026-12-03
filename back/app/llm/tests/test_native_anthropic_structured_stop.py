"""Standalone structured inference keeps qualified Chat stop sequences on every call."""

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
from app.llm.models import LLMCall
from app.llm.structured_service import StructuredOutputRetry
from core.authorize.models import Assignment, Privilege, Role
from core.database import middleware
from core.settings import settings
from core.user import UserModel
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from main import app
from tests import conftest as inference_fixtures
from .stored_inference import remove_admission_flags


chat_completions_sse = inference_fixtures.chat_completions_sse
_API = "/api/llm/openai/inferences"


class Count(BaseModel):
    count: int


def validate(value: Count) -> Count:
    if value.count < 3:
        raise StructuredOutputRetry("Count at least three synthetic entries.")
    return value


@pytest.mark.asyncio
@pytest.mark.parametrize(("catalog", "model", "mode", "sequences", "partial", "historical"), [
    ("anthropic-api", "claude-sonnet-4-6", "tool", ["<END>"], False, False),
    ("anthropic-api", "claude-sonnet-4-6", "prompted", ["<END>", "\n# fin", "ARRÊT", "终止"], False, False),
    ("anthropic-api", "claude-sonnet-4-6", "prompted", ["<END>"], True, False),
    pytest.param("anthropic-api", "claude-sonnet-4-6", "prompted", ["<END>", "\n# fin", "ARRÊT", "终止"],
                 False, True, id="anthropic-historical"),
    pytest.param("mistral", "mistral-small-latest", "tool", ["<END>"], False, False, id="mistral-tool"),
    pytest.param("mistral", "mistral-small-latest", "prompted", ["<END>", "\n# fin", "ARRÊT", "终止"],
                 False, True, id="mistral-historical"),
    pytest.param("mistral", "mistral-small-latest", "prompted", ["<END>"], True, False, id="mistral-truncated"),
])
async def test_chat_stop_sequences_keep_durable_structured_receipts(
    inference_db, committed_database, monkeypatch, unused_tcp_port, chat_completions_sse, catalog, model, mode,
    sequences, partial, historical,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    privilege = (await db.scalars(select(Privilege).where(Privilege.code == "LLM_API_ACCESS"))).one()
    credentials = {"email": f"structured-{uuid4()}@example.com", "password": "synthetic-stop-password"}
    role = Role(code=f"structured-{uuid4()}", privileges=[privilege])
    user = UserModel(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
    db.add_all([role, user])
    await db.flush()
    db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
    if provider is None:
        provider = LLMProvider(name=f"Synthetic {catalog}", catalog_code=catalog)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    llm = LLM(provider=provider, code=f"structured-stop-{uuid4().hex}", llm_name=model,
              label="Synthetic structured deployment", cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.commit()
    output_contract = f"tests.provider-stop-count.{uuid4()}/v1"
    register_inference_output(output_contract, Count, validator=validate)
    request = StructuredInferenceRequest(
        llm_id=llm.id, purpose="lab.mechanism_run", prompt="Count the synthetic entries.",
        system_prompt="Return a synthetic count.", parameters={"stop_sequences": sequences, "max_tokens": 128},
        output=inference_output_spec(output_contract, mode=mode), count_tokens_before_request=False,
        output_retries=1, request_limit=2, reasoning_effort="none",
    )
    sent = []

    async def generation(incoming):
        body = await incoming.json()
        sent.append(body)
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        assert body["model"] == llm.llm_name and body["stream"] is True
        assert body.get("stop") == sequences and "stop_sequences" not in body and "input" not in body
        count = len(sent) + 1
        if mode == "tool":
            [definition] = body["tools"]
            wire = chat_completions_sse(llm.llm_name, tool=(
                definition["function"]["name"], f"synthetic-count-{count}", json.dumps({"count": count}),
            ))
        else:
            assert not body.get("tools")
            wire = chat_completions_sse(llm.llm_name, text='{"count":' if partial else json.dumps({"count": count}),
                                        terminal=not partial)
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/chat/completions", generation)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30), AsyncClient(transport=ASGITransport(app=app), base_url="http://localhost") as client:
            login = await client.post("/api/auth/login-json", json=credentials)
            assert login.status_code == 200, login.text
            client.headers["Authorization"] = f"Bearer {login.json()['access_token']}"
            response = await client.post(_API, params={"prepared": "true"}, json=request.model_dump(mode="json"))
            assert response.status_code == 202, response.text
            prepared = InferenceRead.model_validate_json(response.content)
            assert prepared.status == "prepared" and prepared.request.parameters == request.parameters
            assert sent == []
            url = f"{_API}/{prepared.id}"
            if historical:
                await remove_admission_flags(committed_database, prepared.id, "rust_anthropic_chat_stop")
                prepared = InferenceRead.model_validate_json((await client.get(url)).content)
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
            if mode == "tool":
                # The public caller cannot force this route for unqualified SDK
                # settings. A prepared legacy request retains the original option.
                for unsupported in ([], [" \n"], ["<END>", 7], ["A", "B", "C", "D", "E"], "<END>"):
                    payload = request.model_dump(mode="json")
                    payload.update(parameters={"stop_sequences": unsupported}, rust_anthropic_chat_stop=True)
                    not_admitted = await client.post(_API, params={"prepared": "true"}, json=payload)
                    assert not_admitted.status_code == 202, not_admitted.text
                    saved = not_admitted.json()["request"]
                    assert "rust_anthropic_chat_stop" not in saved and not saved["rust_generic_output"]
                    assert saved["parameters"]["stop_sequences"] == unsupported
    finally:
        await runner.cleanup()

    [attempt] = snapshot.attempts
    assert attempt.result is not None, snapshot
    assert snapshot.request == prepared.request
    assert [event.result for event in events if event.kind == "result"] == [attempt.result]
    rows = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id).order_by(LLMCall.started_at))).all()
    assert [row.id for row in rows] == attempt.call_ids
    if partial:
        assert snapshot.status == "failed" and attempt.result.structured_output is None
        assert len(rows) == len(sent) == 1, attempt.result.metadata
        assert any(event.message is not None and event.message.content == '{"count":' for event in events)
    else:
        assert snapshot.status == "completed", attempt.result.metadata
        assert attempt.result.structured_output == {"count": 3} and attempt.result.usage.requests == 2
        assert len(rows) == len(sent) == 2 and all(row.status == "completed" for row in rows)
        assert attempt.result.cost == pytest.approx(sum(row.cost for row in rows))
        assert "Count at least three synthetic entries." in json.dumps(sent[1]["messages"])
        if mode == "tool":
            [feedback] = [item for item in sent[1]["messages"] if item.get("role") == "tool"]
            assert feedback["tool_call_id"] == "synthetic-count-2"
        assert attempt.result.metadata["llm_call_ids"] == [str(row.id) for row in rows]
        assert attempt.result.metadata.get("inference_backend") == "rust_structured"
    assert isinstance(prepared.request, StructuredInferenceRequest)
    assert prepared.request.rust_anthropic_chat_stop is not historical and not prepared.request.rust_generic_output
