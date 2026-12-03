"""A durable simple-call receipt is not owned by its HTTP transport."""

from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select

from app.llm import LLM, LLMProvider, inference_reader
from app.llm.contracts import InferenceRead, ProtocolInferenceRequest
from app.llm.models import LLMCall, LLMCallEvent, LLMInference, LLMInferenceAttempt
from core.authorize import Assignment
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.native_runtime import RuntimeFeature
from core.settings import settings
from core.user import UserModel, create_access_token
from core.util import get_encryption_service
from main import app
from tests.authorization_fixtures import grant_privileges
from tests.conftest import responses_sse  # noqa: F401


async def _api_actor(db) -> tuple[int, str]:
    user = UserModel(email=f"simple-receipt-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(user)
    await db.flush()
    await grant_privileges(db, user.id, "LLM_API_ACCESS")
    role = (await db.scalars(select(Assignment.role_id).where(Assignment.user_id == user.id))).one()
    return user.id, create_access_token({"sub": user.email, "user_id": user.id,
        "auth_version": user.auth_version, "role_id": role})


@pytest.mark.asyncio
async def test_native_simple_receipt_is_readable_without_replay_by_the_historical_gateway(
    inference_db, committed_database, monkeypatch, unused_tcp_port, responses_sse,
):
    db = inference_db
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    owner_id, owner_token = await _api_actor(db)
    _, neighbor_token = await _api_actor(db)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic receipt provider", catalog_code="openai-api")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-simple-receipt-key")
    provider.is_active = True
    provider.configuration = {}
    await db.flush()
    model = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id,
                                             LLM.llm_name == "gpt-4o-mini"))
    if model is None:
        model = LLM(provider=provider, code=f"simple-receipt-{uuid4().hex}", llm_name="gpt-4o-mini",
                    label="Synthetic receipt model")
        db.add(model)
    model.cost_per_input_token = 2
    model.cost_per_output_token = 4
    await db.commit()
    model_id, model_code = model.id, model.code
    query = "Read the synthetic document title."
    instructions = "Return exact text."
    answer = "The Synthetic Atlas"
    provider_id = "synthetic-simple-response"
    requests = []

    async def generation(request):
        requests.append(await request.json())
        return web.Response(content_type="text/event-stream", text=responses_sse({
            "id": provider_id, "object": "response", "model": "gpt-4o-mini", "created_at": 1,
            "status": "completed",
            "output": [{"type": "message", "role": "assistant", "status": "completed", "id": "synthetic-message",
                        "content": [{"type": "output_text", "text": answer, "annotations": []}]}],
            "usage": {"input_tokens": 9, "output_tokens": 4, "total_tokens": 13},
        }))

    upstream = web.Application()
    upstream.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(upstream)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as historical:
            # Use the actual API token issued for the same human subject on both transports.
            issued = await historical.post("/api/auth/me/tokens", headers={"Authorization": f"Bearer {owner_token}"},
                                           json={"label": "Synthetic simple receipt"})
            assert issued.status_code == 201, issued.text
            owner = {"Authorization": f"Bearer {issued.json()['token']}"}
            neighbor = {"Authorization": f"Bearer {neighbor_token}"}
            async with _standalone(settings.POSTGRES_DB) as native:
                response = await native.post("/api/llm/openai/responses", headers=owner, json={
                    "model": model_code, "input": query, "instructions": instructions,
                    "stream": True, "store": False, "max_output_tokens": 128,
                })
                assert response.status_code == 200 and answer in response.text, response.text
                inference_id = UUID(response.headers["x-galaris-inference-id"])
                call_id = UUID(response.headers["x-galaris-llm-call-id"])
            receipt_path = f"/api/llm/openai/inferences/{inference_id}"
            async with _standalone(settings.POSTGRES_DB) as reopened:
                native_receipt = await reopened.get(receipt_path, headers=owner)
                assert native_receipt.status_code == 200, native_receipt.text
                assert (await reopened.get(receipt_path, headers=neighbor)).status_code == 404

            # Make the old ORM receipt reader the comparison oracle, rather than
            # asking the current Rust snapshot command to compare against itself.
            native_feature = inference_reader._command.supported
            monkeypatch.setattr(inference_reader._command, "supported", lambda feature=None:
                feature is not RuntimeFeature.INFERENCE_ADMISSION and native_feature(feature))
            legacy_receipt = await historical.get(receipt_path, headers=owner)
            assert legacy_receipt.status_code == 200, legacy_receipt.text
            assert (await historical.get(receipt_path, headers=neighbor)).status_code == 404
            expected = InferenceRead.model_validate_json(legacy_receipt.content)
            current = InferenceRead.model_validate_json(native_receipt.content)
            assert current == expected
            assert current.id == inference_id and current.status == "completed" and current.replay_of_id is None
            assert isinstance(current.request, ProtocolInferenceRequest)
            assert current.request.protocol == "responses" and current.request.llm_id == model_id
            assert current.request.prompt == query and current.request.system_prompt == instructions
            [attempt] = current.attempts
            assert attempt.call_ids == [call_id] and attempt.status == "completed" and attempt.number == 1
            assert attempt.result is not None and attempt.result.success and attempt.result.result == answer
            assert attempt.result.tools_used == []
            assert current.cost == pytest.approx((9 * 2 + 4 * 4) / 1_000_000)
    finally:
        await runner.cleanup()

    async with committed_database() as observer:
        logical = await observer.get(LLMInference, inference_id)
        durable_attempt = await observer.get(LLMInferenceAttempt, attempt.id)
        [physical] = (await observer.scalars(select(LLMCall).where(LLMCall.llm_id == model_id))).all()
        assert logical is not None and logical.requester_user_id == owner_id
        assert durable_attempt is not None and durable_attempt.inference_id == logical.id
        assert physical.id == call_id and physical.inference_attempt_id == durable_attempt.id
        assert physical.upstream_request_id == provider_id and physical.cost == current.cost
        events = (await observer.scalars(select(LLMCallEvent).where(LLMCallEvent.call_id == call_id)
                                         .order_by(LLMCallEvent.sequence))).all()
        [terminal] = [event for event in events if event.payload["kind"] == "result"]
        assert terminal == events[-1] and terminal.inference_id == inference_id
        assert terminal.payload["result"]["result"] == answer
        assert any(event.payload["kind"] == "message" for event in events[:-1])
    assert len(requests) == 1
