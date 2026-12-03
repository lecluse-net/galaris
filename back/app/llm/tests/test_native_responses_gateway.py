"""A human API client uses the public Responses wire and the durable call receipt."""

import asyncio
import json
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.llm import LLM, LLMProvider
from app.llm.contracts import InferenceRead
from app.llm.models import LLMCall, LLMInference, LLMInferenceAttempt, LLMProviderPermit
from core.authorize import Assignment
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import UserModel, create_access_token
from core.user.models import UserToken
from core.util import get_encryption_service
from main import app
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


responses_sse = inference_fixtures.responses_sse
_API = "/api/llm/openai/responses"


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", ["comparison", "disconnect_before_headers", "disconnect_after_fragment"])
async def test_responses_preserves_public_text_stream_and_owned_receipts(
    inference_db, committed_database, monkeypatch, unused_tcp_port, responses_sse, mode,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    caller = UserModel(email=f"responses-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(caller)
    await db.flush()
    await grant_privileges(db, caller.id, "LLM_API_ACCESS")
    role = (await db.scalars(select(Assignment.role_id).where(Assignment.user_id == caller.id))).one()
    jwt = create_access_token({"sub": caller.email, "user_id": caller.id, "auth_version": caller.auth_version,
                               "role_id": role})
    neighbor = UserModel(email=f"neighbor-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    outsider = UserModel(email=f"outsider-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add_all([neighbor, outsider])
    await db.flush()
    await grant_privileges(db, neighbor.id, "LLM_API_ACCESS")
    neighbor_role = (await db.scalars(select(Assignment.role_id).where(Assignment.user_id == neighbor.id))).one()
    neighbor_jwt = create_access_token({"sub": neighbor.email, "user_id": neighbor.id,
        "auth_version": neighbor.auth_version, "role_id": neighbor_role})
    outsider_jwt = create_access_token({"sub": outsider.email, "user_id": outsider.id,
        "auth_version": outsider.auth_version})
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic OpenAI", catalog_code="openai-api")
        db.add(provider)
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.configuration = {}
    provider.api_key = get_encryption_service().encrypt("synthetic-responses-provider-key")
    await db.flush()
    llm = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == "gpt-4o-mini"))
    if llm is None:
        llm = LLM(provider=provider, code=f"synthetic-responses-{uuid4().hex}", llm_name="gpt-4o-mini",
                  label="Synthetic direct Responses")
        db.add(llm)
    llm.cost_per_input_token = 2
    llm.cost_per_cached_input_token = 1
    llm.cost_per_output_token = 4
    await db.commit()
    received = []
    answer = "The synthetic record is ready."
    arrived, disconnected, release = asyncio.Event(), asyncio.Event(), asyncio.Event()

    async def generation(incoming):
        body = await incoming.json()
        assert incoming.headers["Authorization"] == "Bearer synthetic-responses-provider-key"
        received.append(body)
        if mode == "disconnect_before_headers":
            arrived.set()
            try:
                await release.wait()
            finally:
                disconnected.set()
        wire = responses_sse({
            "id": f"synthetic-response-{len(received)}", "object": "response", "model": llm.llm_name,
            "created_at": 1, "status": "completed",
            "output": [{"type": "message", "role": "assistant", "status": "completed", "id": "synthetic-message",
                        "content": [{"type": "output_text", "text": answer, "annotations": []}]}],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15,
                      "input_tokens_details": {"cached_tokens": 2}},
        })
        if mode == "disconnect_after_fragment":
            reply = web.StreamResponse(headers={"Content-Type":"text/event-stream", "x-request-id":"synthetic-upstream"})
            await reply.prepare(incoming)
            prefix, _, _ = wire.rpartition("\n\ndata: ")
            await reply.write((prefix + "\n\n").encode())
            try:
                await release.wait()
            finally:
                disconnected.set()
            return reply
        return web.Response(text=wire, content_type="text/event-stream", headers={"x-request-id": "synthetic-upstream"})

    app_provider = web.Application()
    app_provider.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(app_provider, handler_cancellation=True)
    await runner.setup()
    body = {"model": llm.code, "input": "Inspect the synthetic record.", "instructions": "Return text only.",
            "stream": True, "store": False, "max_output_tokens": 128}
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with (
            asyncio.timeout(20), _standalone(settings.POSTGRES_DB) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        ):
            issued = await legacy.post("/api/auth/me/tokens", headers={"Authorization": f"Bearer {jwt}"},
                                       json={"label": "Synthetic external Responses client"})
            assert issued.status_code == 201, issued.text
            token = issued.json()
            bearer = {"Authorization": f"Bearer {token['token']}"}
            if mode == "comparison":
                reference = await legacy.post(_API, headers=bearer, json=body)
                assert reference.status_code == 200 and answer in reference.text, reference.text
                [reference_body] = received
                assert UUID(reference.headers["x-galaris-inference-id"])
                assert UUID(reference.headers["x-galaris-llm-call-id"])
                current = await native.post(_API, headers=bearer, json=body)
                assert current.status_code == reference.status_code, current.text
                assert len(received) == 2 and received[1] == reference_body
                assert current.headers["content-type"].startswith("text/event-stream")
                events = [json.loads(line[5:]) for line in current.text.splitlines() if line.startswith("data:")]
                assert events[-1]["type"] == "response.completed"
                assert events[-1]["response"]["usage"]["input_tokens"] == 12
                assert answer in current.text
                call_id = UUID(current.headers["x-galaris-llm-call-id"])
                inference_id = UUID(current.headers["x-galaris-inference-id"])
                inference_url = f"/api/llm/openai/inferences/{inference_id}"
                state = await native.get(inference_url, headers=bearer)
                assert state.status_code == 200, state.text
                owned = InferenceRead.model_validate_json(state.content)
                assert owned.id == inference_id and owned.status == "completed" and owned.attempts[0].call_ids == [call_id]
                assert owned.attempts[0].result.result == answer
                assert (await native.get(inference_url, headers={"Authorization": f"Bearer {neighbor_jwt}"})).status_code == 404
                challenge = await native.post(_API, json=body)
                assert challenge.status_code == 401 and challenge.headers["www-authenticate"] == "Bearer"
                assert (await native.post(_API, headers={"Authorization": f"Bearer {outsider_jwt}"}, json=body)).status_code == 403
                for unsupported in ({"tools": [{"type": "web_search"}]}, {"stream": False}, {"store": True},
                                    {"previous_response_id": "synthetic-forbidden"}, {"galaris_task_id": str(uuid4())}):
                    rejected = await native.post(_API, headers=bearer, json={**body, **unsupported})
                    assert rejected.status_code == 501, rejected.text
                await db.execute(text("UPDATE public.llm_user_budgets SET monthly_limit=0.000001 WHERE user_id=:user"),
                                 {"user": caller.id})
                await db.commit()
                budget = await native.post(_API, json=body, headers=bearer)
                assert budget.status_code == 429 and budget.headers["x-should-retry"] == "false", budget.text
                token_row = await db.get(UserToken, token["id"])
                assert token_row is not None
                token_row.enabled = False
                await db.commit()
                assert (await native.post(_API, json=body, headers=bearer)).status_code == 401
                assert len(received) == 2
            else:
                if mode == "disconnect_before_headers":
                    client_call = asyncio.create_task(native.post(_API, headers=bearer, json=body))
                    try:
                        await asyncio.wait_for(arrived.wait(), 4)
                        client_call.cancel()
                        with pytest.raises(asyncio.CancelledError):
                            await client_call
                    finally:
                        if not client_call.done():
                            client_call.cancel()
                            await asyncio.gather(client_call, return_exceptions=True)
                else:
                    async with native.stream("POST", _API, headers=bearer, json=body) as current:
                        assert current.status_code == 200
                        async for line in current.aiter_lines():
                            if line.startswith("data:") and json.loads(line[5:])["type"] == "response.output_text.delta":
                                break
                        else:
                            pytest.fail("No text fragment arrived before closing the connection.")
                await asyncio.wait_for(disconnected.wait(), 5)
                async with asyncio.timeout(5):
                    while True:
                        async with committed_database() as reader:
                            calls = (await reader.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id))).all()
                            if len(calls) == 1 and calls[0].status == "cancelled":
                                call_id = calls[0].id
                                attempt = await reader.get(LLMInferenceAttempt, calls[0].inference_attempt_id)
                                assert attempt is not None
                                inference_id = attempt.inference_id
                                break
                        await asyncio.sleep(.02)
                assert len(received) == 1
                inference_url = f"/api/llm/openai/inferences/{inference_id}"
                state = await native.get(inference_url, headers=bearer)
                assert state.status_code == 200 and state.json()["status"] == "stopped", state.text
                assert len(state.json()["attempts"]) == 1
    finally:
        release.set()
        await runner.cleanup()

    async with committed_database() as reader:
        call = await reader.get(LLMCall, call_id)
        inference = await reader.get(LLMInference, inference_id)
        assert call is not None and inference is not None and call.inference_attempt_id is not None
        attempt = await reader.get(LLMInferenceAttempt, call.inference_attempt_id)
        assert attempt is not None and attempt.inference_id == inference.id
        assert inference.requester_user_id == caller.id and call.requester_user_id == caller.id and call.user_id == caller.id
        assert call.api_token_label == "Synthetic external Responses client"
        assert await reader.get(LLMProviderPermit, call_id) is None
        if mode == "comparison":
            assert call.status == inference.status == attempt.status == "completed"
            assert call.input_tokens == 12 and call.output_tokens == 3 and call.cache_read_tokens == 2
            assert call.cost == pytest.approx((10 * 2 + 2 * 1 + 3 * 4) / 1_000_000)
        else:
            assert call.status == "cancelled" and inference.status == attempt.status == "stopped"
            assert (call.response_text == answer) == (mode == "disconnect_after_fragment")
