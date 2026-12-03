"""The external client selector discovers an attached model and streams Responses."""

import asyncio
from datetime import datetime, timezone
from typing import Any
from uuid import uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, update

from app.llm import LLM, LLMProvider
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.profile_models import LlmProfile
from app.llm.tests.test_native_responses_gateway_tools import _authorization, _identify, _issue
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import UserModel, create_access_token
from core.user.models import UserToken
from core.util import get_encryption_service
from main import app
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse
_CATALOG = "/api/profile/models"
_OPENAI_CATALOG = "/api/profile/openai/models"
_STREAM = "/api/profile/openai/responses"
_TEXT = "The synthetic profile responded."


@pytest.mark.asyncio
async def test_profile_catalog_and_selected_responses_use_the_same_live_assignment(
    inference_db, committed_database, monkeypatch, unused_tcp_port, responses_sse,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    await db.execute(update(LLMProvider).values(is_active=False))
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic OpenAI", catalog_code="openai-api")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    # Keep two background provider slots available during a live reassignment.
    provider.max_concurrent_calls = 4
    provider.configuration = {}
    provider.api_key = get_encryption_service().encrypt("synthetic-profile-provider-key")
    await db.flush()

    async def resource(model: str, capability: str, context: int) -> LLM:
        row = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == model))
        if row is None:
            row = LLM(provider=provider, code=f"profile-{uuid4().hex}", llm_name=model, label=model)
            db.add(row)
        row.primary_capability = capability
        row.service_capabilities = [capability]
        row.context_length = context
        row.cost_per_input_token = 2
        row.cost_per_cached_input_token = 1
        row.cost_per_output_token = 4
        await db.flush()
        return row

    mini = await resource("gpt-4o-mini", "chat", 24_000)
    alternative = await resource("gpt-4.1", "chat", 32_000)
    embedding = await resource("synthetic-embedding", "embedding", 3100)
    decision = await resource("synthetic-decision", "decision", 2110)
    profile = LlmProfile(code="synthetic-client", label="Synthetic client", text_standard_llm_id=mini.id,
                         text_low_llm_id=embedding.id,
                         vector_llm_id=embedding.id, decision_llm_id=decision.id)
    other = LlmProfile(code="synthetic-other", label="Synthetic other", text_high_llm_id=alternative.id,
                       text_high_reasoning_effort="high")
    db.add_all([profile, other])
    await db.commit()
    received: list[dict[str, Any]] = []
    blocked, release = asyncio.Event(), asyncio.Event()
    hold_next = False

    async def generation(incoming: web.Request) -> web.Response:
        nonlocal hold_next
        assert incoming.headers["Authorization"] == "Bearer synthetic-profile-provider-key"
        body = await incoming.json()
        received.append(body)
        request_number = len(received)
        if hold_next:
            hold_next = False
            blocked.set()
            await release.wait()
        wire = responses_sse({
            "id": f"profile-receipt-{request_number}", "object": "response", "model": body["model"],
            "created_at": 1, "status": "completed",
            "output": [{"type": "message", "role": "assistant", "status": "completed", "id": "profile-answer",
                        "content": [{"type": "output_text", "text": _TEXT, "annotations": []}]}],
            "usage": {"input_tokens": 9, "output_tokens": 4, "total_tokens": 13,
                      "input_tokens_details": {"cached_tokens": 2}},
        })
        return web.Response(text=wire, content_type="text/event-stream")

    provider_app = web.Application()
    provider_app.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(provider_app, handler_cancellation=True)
    await runner.setup()
    body = {"model": f"{profile.code}/text/default", "input": "Explain the synthetic profile.",
            "stream": True, "store": False, "max_output_tokens": 128}
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with (
            asyncio.timeout(20), _standalone(settings.POSTGRES_DB) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        ):
            user, jwt = await _authorization(db)
            bearer = await _issue(legacy, jwt, "Profile configurator client")
            reference = await legacy.get(_CATALOG, headers=bearer)
            openai_reference = await legacy.get(_OPENAI_CATALOG, headers=bearer)
            streamed_reference = await legacy.post(_STREAM, headers=bearer, json=body)
            assert _TEXT in streamed_reference.text
            _identify(streamed_reference)
            expected = [
                ("synthetic-client/text/standard", 24_000), ("synthetic-client/text/default", 24_000),
                ("synthetic-client/embedding/default", 3100), ("synthetic-client/decision/default", 2110),
                ("synthetic-other/text/high", 32_000),
            ]
            assert reference.status_code == openai_reference.status_code == 200
            assert [(item["id"], item["context_length"]) for item in reference.json()["data"]] == expected
            current = await native.get(_CATALOG, headers=bearer)
            openai_current = await native.get(_OPENAI_CATALOG, headers=bearer)
            streamed_current = await native.post(_STREAM, headers=bearer, json=body)
            assert [current.status_code, openai_current.status_code, streamed_current.status_code] == [200, 200, 200]
            assert current.json() == reference.json()
            assert openai_current.json() == openai_reference.json()
            first = _identify(streamed_current)
            assert _TEXT in streamed_current.text
            assert len(received) == 2 and received[0] == received[1] and received[1]["model"] == "gpt-4o-mini"

            unauthenticated = await native.get(_CATALOG)
            assert unauthenticated.status_code == 401 and unauthenticated.headers["www-authenticate"] == "Bearer"
            outsider = UserModel(email=f"no-profile-access-{uuid4()}@example.test", hashed_password="unused", is_active=True)
            db.add(outsider)
            await db.commit()
            outsider_token = create_access_token({"sub":outsider.email,"user_id":outsider.id,"auth_version":outsider.auth_version})
            unauthorized = {"Authorization":f"Bearer {outsider_token}"}
            for path in (_CATALOG, _OPENAI_CATALOG):
                assert (await native.get(path, headers=unauthorized)).status_code == 403
            assert (await native.post(_STREAM, headers=unauthorized, json=body)).status_code == 403
            for selector, status in [
                (mini.code, 422), ("synthetic-client/embedding/default", 422),
                ("synthetic-client/text/low", 404), ("synthetic-client/text/high", 404),
                ("absent/text/high", 404), ("synthetic-other/text/high", 501),
            ]:
                rejected = await native.post(_STREAM, headers=bearer, json={**body, "model":selector})
                assert rejected.status_code == status, rejected.text
            overridden = await native.post(_STREAM, headers={**bearer,"X-Galaris-Model-Code":alternative.code}, json=body)
            assert overridden.status_code == 422 and len(received) == 2, overridden.text

            hold_next = True
            already_admitted = asyncio.create_task(native.post(_STREAM, headers=bearer, json=body))
            try:
                await asyncio.wait_for(blocked.wait(), 4)
                profile.text_standard_llm_id = alternative.id
                await asyncio.wait_for(db.commit(), 3)
                later = await native.post(_STREAM, headers=bearer, json=body)
                latest_ids = _identify(later)
                assert _TEXT in later.text and not already_admitted.done()
                remapped_catalog = (await native.get(_CATALOG, headers=bearer)).json()["data"]
                assert next(item["context_length"] for item in remapped_catalog if item["id"] == body["model"]) == 32_000
            finally:
                release.set()
                prior = await already_admitted
            prior_ids = _identify(prior)
            assert _TEXT in prior.text
            assert [request["model"] for request in received[2:]] == ["gpt-4o-mini", "gpt-4.1"]

            for (inference_id, call_id), model in [(first, mini), (prior_ids, mini), (latest_ids, alternative)]:
                state = await native.get(f"/api/llm/openai/inferences/{inference_id}", headers=bearer)
                assert state.status_code == 200 and state.json()["status"] == "completed", state.text
                request = state.json()["request"]
                assert request["llm_id"] == model.id and request["reasoning_effort"] is None
                assert request["correlation_ref"] == body["model"] and request["body"]["model"] == body["model"]
                async with committed_database() as reader:
                    call = await reader.get(LLMCall, call_id)
                    assert call is not None and call.requester_user_id == user.id and call.status == "completed"
                    assert call.requested_model == call.correlation_ref == body["model"]
                    assert call.llm_id == model.id and call.effective_model == model.llm_name
                    assert call.api_token_label == "Profile configurator client"
                    assert (call.input_tokens, call.output_tokens, call.cache_read_tokens) == (9, 4, 2)
                    assert call.cost == pytest.approx((7 * 2 + 2 + 4 * 4) / 1_000_000)
                    assert await reader.get(LLMProviderPermit, call_id) is None

            alternative.deleted_at = datetime.now(timezone.utc)
            await db.commit()
            assert (await native.post(_STREAM, headers=bearer, json=body)).status_code == 404
            retired_catalog = (await native.get(_CATALOG, headers=bearer)).json()["data"]
            assert body["model"] not in {item["id"] for item in retired_catalog}
            token = await db.scalar(select(UserToken).where(UserToken.user_id == user.id))
            assert token is not None
            token.enabled = False
            await db.commit()
            assert (await native.get(_CATALOG, headers=bearer)).status_code == 401
            assert (await native.post(_STREAM, headers=bearer, json=body)).status_code == 401
            assert len(received) == 4
    finally:
        await runner.cleanup()
