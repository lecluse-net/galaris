"""Groq Responses retains explicit serial tool output and its durable receipts."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from httpx import ASGITransport, AsyncClient
from pydantic import BaseModel
from sqlalchemy import select

from app.agent.models import Agent, Title
from app.llm import LLM, LLMProvider, model_usages
from app.llm.contracts import InferenceRead, InferenceRunEvent, StructuredInferenceRequest
from app.llm.facade import inference_output_spec, register_inference_output
from app.llm.models import LLMCall
from app.llm.profile_models import LlmProfile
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


responses_sse = inference_fixtures.responses_sse
_API = "/api/llm/openai/inferences"


class Count(BaseModel):
    count: int


@pytest.mark.asyncio
@pytest.mark.parametrize(("outcome", "historical"), [
    (outcome, False) for outcome in ("validation", "ambiguous", "partial", "fallback", "fallback_partial", "fallback_open")
] + [
    pytest.param("fallback", True, id="historical_backup"),
    pytest.param("fallback_partial", True, id="historical_partial"),
])
async def test_groq_structured_output_requires_one_result_and_keeps_each_receipt(
    inference_db, committed_database, monkeypatch, unused_tcp_port, responses_sse, outcome, historical,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    privilege = (await db.scalars(select(Privilege).where(Privilege.code == "LLM_API_ACCESS"))).one()
    credentials = {"email": f"groq-serial-{uuid4()}@example.com", "password": "synthetic-groq-password"}
    role = Role(code=f"groq-serial-{uuid4()}", privileges=[privilege])
    user = UserModel(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
    db.add_all([role, user])
    await db.flush()
    db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "groq"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Groq", catalog_code="groq")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/openai/v1"
    provider.is_active = True
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    await db.flush()
    model_name = "openai/gpt-oss-20b"
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == model_name))
    if llm is None:
        llm = LLM(provider=provider, code=f"groq-serial-{uuid4().hex}", llm_name=model_name, label="Synthetic model")
        db.add(llm)
    llm.cost_per_input_token = 1
    llm.cost_per_output_token = 2
    fallback = outcome.startswith("fallback")
    partial = outcome in {"partial", "fallback_partial", "fallback_open"}
    secondary = None
    fallback_profile = None
    agent = None
    if fallback:
        backup_name = "openai/gpt-oss-120b"
        secondary = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == backup_name))
        if secondary is None:
            secondary = LLM(provider=provider, code=f"groq-backup-{uuid4().hex}", llm_name=backup_name, label="Synthetic backup")
            db.add(secondary)
        secondary.cost_per_input_token = 3
        secondary.cost_per_output_token = 4
        await db.flush()
        primary_profile = LlmProfile(label="Synthetic Groq primary", text_low_llm_id=llm.id, text_low_reasoning_effort="low")
        fallback_profile = LlmProfile(label="Synthetic Groq backup", text_low_llm_id=secondary.id, text_low_reasoning_effort="high")
        agent = Agent(user_id=user.id, title=Title(label="Synthetic analyst", gender="N"),
                      first_name="Synthetic", last_name="Analyst", code=f"groq-agent-{uuid4().hex}",
                      profile=primary_profile, fallback_profile=fallback_profile)
        db.add(agent)
    await db.commit()
    checked = []

    def validate(value: Count) -> Count:
        checked.append(value.count)
        if value.count < 3:
            raise StructuredOutputRetry("Count at least three synthetic entries.")
        return value

    output_contract = f"tests.groq-serial-count.{uuid4()}/v1"
    register_inference_output(output_contract, Count, validator=validate)
    request = StructuredInferenceRequest(
        llm_id=llm.id, purpose="document.analysis" if fallback else "lab.mechanism_run",
        agent_id=agent.id if agent is not None else None, model_field=model_usages.DISPATCHER if fallback else None,
        prompt="Count the synthetic entries.",
        system_prompt="Return one synthetic count.", reasoning_effort="low",
        parameters={"parallel_tool_calls": False, "max_tokens": 128},
        output=inference_output_spec(output_contract, mode="tool"), count_tokens_before_request=False,
        output_retries=1, request_limit=2,
    )
    sent = []
    prefix = "One synthetic count."

    async def generation(incoming):
        body = await incoming.json()
        sent.append(body)
        ordinal = len(sent)
        selected = secondary if fallback and ordinal == 2 else llm
        assert selected is not None
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        assert body["model"] == selected.llm_name and body["stream"] is True
        assert body["parallel_tool_calls"] is False and body["max_output_tokens"] == 128
        assert body["reasoning"] == {"effort": "high" if selected is secondary else "low"} and not body.get("include")
        assert "previous_response_id" not in body and "store" not in body
        assert request.prompt in json.dumps(body["input"]) and request.system_prompt in json.dumps(body)
        [tool] = body["tools"]
        if outcome == "fallback" and ordinal == 1:
            return web.json_response({"error": {"message": "Synthetic primary refusal"}}, status=401)

        def result(call: str, count: int):
            return {"type": "function_call", "id": f"item-{call}", "call_id": call,
                    "name": tool["name"], "arguments": json.dumps({"count": count}), "status": "completed"}

        if partial:
            output = [{"type": "message", "id": "synthetic-prefix", "role": "assistant", "status": "completed",
                       "content": [{"type": "output_text", "annotations": [], "text": prefix}]}]
        elif outcome == "ambiguous" and ordinal == 1:
            # Each value independently meets the schema and business rule.
            # Neither should be accepted from this contradictory turn.
            output = [result("simultaneous-a", 3), result("simultaneous-b", 4)]
        else:
            output = [result(f"serial-count-{ordinal}", 1 if ordinal == 1 else 5)]
        wire = responses_sse({
            "id": f"synthetic-response-{ordinal}", "object": "response", "model": selected.llm_name,
            "created_at": 1, "status": "completed", "output": output,
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        })
        if partial:
            stop_type = "response.output_item.added" if outcome == "fallback_open" else "response.output_text.done"
            stop = next(frame for frame in wire.split("\n\n") if json.dumps(stop_type) in frame)
            wire = wire[:wire.index(stop)]
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/openai/v1/responses", generation)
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
            if fallback_profile is not None:
                assert secondary is not None
                assert prepared.request.profile_fallback_llm_id == secondary.id
                assert prepared.request.profile_fallback_reasoning_effort == "high"
                # The existing inference owns the selected secondary and effort,
                # even if the Agent's live profile is edited before submission.
                fallback_profile.text_low_llm_id = llm.id
                fallback_profile.text_low_reasoning_effort = "medium"
                await db.commit()
            url = f"{_API}/{prepared.id}"
            if historical:
                await remove_admission_flags(committed_database, prepared.id, "rust_groq_serial_output")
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
            if outcome == "ambiguous":
                # The public caller cannot force the serial route when it
                # requests simultaneous outputs. Preserve the legacy option.
                payload = request.model_dump(mode="json")
                payload.update(parameters={"parallel_tool_calls": True}, rust_groq_serial_output=True)
                denied = await client.post(_API, params={"prepared": "true"}, json=payload)
                assert denied.status_code == 202, denied.text
                saved = denied.json()["request"]
                assert "rust_groq_serial_output" not in saved and not saved["rust_generic_output"]
                assert saved["parameters"] == {"parallel_tool_calls": True}
    finally:
        await runner.cleanup()

    [attempt] = snapshot.attempts
    assert attempt.result is not None, snapshot
    assert snapshot.request == prepared.request
    assert [event.result for event in events if event.kind == "result"] == [attempt.result]
    model_ids = (llm.id, secondary.id) if secondary is not None else (llm.id,)
    calls = (await db.scalars(select(LLMCall).where(LLMCall.llm_id.in_(model_ids)).order_by(LLMCall.started_at))).all()
    assert [row.id for row in calls] == attempt.call_ids
    assert all(row.inference_attempt_id == attempt.id for row in calls)
    expected_efforts = ["low", "high"] if outcome == "fallback" and len(calls) == 2 else ["low"] * len(calls)
    assert [row.reasoning_effort for row in calls] == expected_efforts
    if partial:
        assert snapshot.status == "failed" and attempt.result.structured_output is None
        assert len(calls) == len(sent) == 1, attempt.result.metadata
        assert calls[0].llm_id == llm.id and not checked
        saw_prefix = any(event.message is not None and event.message.content == prefix for event in events)
        assert saw_prefix == (outcome != "fallback_open")
    else:
        assert snapshot.status == "completed", attempt.result.metadata
        assert attempt.result.structured_output == {"count": 5}
        assert len(calls) == len(sent) == 2
        assert attempt.result.cost == pytest.approx(sum(call.cost for call in calls)) and attempt.result.cost > 0
        receipts = {item["call_id"]: item["output"] for item in sent[1]["input"]
                    if item.get("type") == "function_call_output"}
        if outcome == "fallback":
            assert secondary is not None and fallback_profile is not None
            primary_call, backup_call = calls
            assert checked == [5] and not receipts  # An HTTP refusal never created a tool receipt.
            assert primary_call.llm_id == llm.id and primary_call.status == "error" and primary_call.cost == 0
            assert backup_call.llm_id == secondary.id and backup_call.status == "completed"
            assert backup_call.fallback_profile_id == fallback_profile.id and backup_call.fallback_from_llm_id == llm.id
            assert "401" in backup_call.fallback_reason
        elif outcome == "validation":
            assert checked == [1, 5]
            assert list(receipts) == ["serial-count-1"]
            assert "Count at least three synthetic entries." in receipts["serial-count-1"]
        else:
            assert checked == [5] and set(receipts) == {"simultaneous-a", "simultaneous-b"}
            assert all("Return a single result" in correction for correction in receipts.values())
        if not fallback:
            assert attempt.result.usage.requests == 2 and all(call.status == "completed" for call in calls)
        assert attempt.result.metadata["llm_call_ids"] == [str(call.id) for call in calls]
        assert attempt.result.metadata.get("inference_backend") == "rust_structured"
    assert isinstance(prepared.request, StructuredInferenceRequest)
    assert prepared.request.rust_groq_serial_output is not historical and not prepared.request.rust_generic_output
