"""Claude client discovery and count_tokens use the live profile without billing."""

import asyncio
from decimal import Decimal
from uuid import uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, text, update

from app.llm import LLM, LLMProvider
from app.llm.budget_models import InferenceBudget, InferenceCreditGrant
from app.llm.profile_models import LlmProfile
from app.llm.tests.test_native_responses_gateway_tools import _authorization, _issue
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import UserModel, create_access_token
from core.user.models import UserToken
from core.util import get_encryption_service
from main import app


_MODELS = "/api/profile/anthropic/v1/models"
_COUNT = "/api/profile/anthropic/v1/messages/count_tokens"
_DIRECT_COUNT = "/api/llm/anthropic/v1/messages/count_tokens"


@pytest.mark.asyncio
async def test_anthropic_profile_preflight_matches_the_live_catalogue_and_local_estimate(
    inference_db, committed_database, monkeypatch, unused_tcp_port,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    db = inference_db
    await db.execute(update(LLMProvider).values(is_active=False))
    provider = LLMProvider(name="Synthetic Anthropic preflight", provider_type="openai_compatible",
                           base_url=f"http://127.0.0.1:{unused_tcp_port}/v1", is_active=True,
                           api_key=get_encryption_service().encrypt("synthetic-preflight-key"))
    db.add(provider)
    await db.flush()
    model = LLM(provider=provider, code=f"synthetic-model-{uuid4().hex}", llm_name="synthetic-not-anthropic",
                label="Synthetic preflight model", primary_capability="chat", service_capabilities=["chat"])
    vector = LLM(provider=provider, code=f"synthetic-vector-{uuid4().hex}", llm_name="synthetic-vector",
                 label="Synthetic vector", primary_capability="embedding", service_capabilities=["embedding"])
    db.add_all([model, vector])
    await db.flush()
    profile = LlmProfile(code="synthetic-primary", label="Synthetic principal", text_standard_llm_id=model.id,
                         text_high_llm_id=vector.id, vector_llm_id=vector.id)
    other = LlmProfile(code="synthetic-other", label="Synthetic alternative", text_low_llm_id=model.id)
    db.add_all([profile, other])
    await db.commit()
    received: list[str] = []

    async def upstream(request: web.Request) -> web.Response:
        received.append(request.path)
        return web.Response(status=500)

    provider_app = web.Application()
    provider_app.router.add_route("*", "/{path:.*}", upstream)
    runner = web.AppRunner(provider_app, handler_cancellation=True)
    await runner.setup()
    selector = f"{profile.code}/text/default"
    body = {"model":selector, "system":"测试a", "messages":[{"role":"user","content":"abcd中文😀"}]}
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with (
            asyncio.timeout(20), _standalone(settings.POSTGRES_DB) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        ):
            user, jwt = await _authorization(db)
            db.add_all([
                InferenceBudget(user_id=user.id, session_limit=Decimal(0)),
                InferenceCreditGrant(id=uuid4(), user_id=user.id, period="monthly", amount=Decimal("0.02")),
            ])
            await db.commit()
            accounting = text("SELECT (SELECT count(*) FROM public.llm_calls), "
                "(SELECT count(*) FROM public.llm_inferences), (SELECT count(*) FROM public.llm_provider_permits), "
                "(SELECT jsonb_agg(to_jsonb(budget) ORDER BY user_id) FROM public.llm_user_budgets budget), "
                "(SELECT jsonb_agg(to_jsonb(credit) ORDER BY id) FROM public.llm_credit_grants credit)")
            ledger_before = (await db.execute(accounting)).one()
            bearer = await _issue(legacy, jwt, "External Claude preflight")
            headers = {**bearer,"anthropic-version":"2023-06-01"}
            expected_ids = ["synthetic-other/text/low", "synthetic-primary/text/standard", selector]
            expected_catalog = {"data":[{"type":"model","id":key,"display_name":key,
                "created_at":"1970-01-01T00:00:00Z"} for key in expected_ids], "has_more":False,
                "first_id":expected_ids[0],"last_id":expected_ids[-1]}
            reference = await legacy.get(_MODELS, headers=headers)
            estimate = await legacy.post(_COUNT, headers=headers, json=body)
            assert reference.status_code == estimate.status_code == 200
            assert reference.json() == expected_catalog
            assert estimate.json() == {"input_tokens":18}
            current = await native.get(_MODELS, headers=headers)
            counted = await native.post(_COUNT, headers=headers, json=body)
            assert [current.status_code, counted.status_code] == [200, 200]
            assert current.json() == reference.json() and counted.json() == estimate.json()

            bytes_logo = {"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}}
            document = {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"UEZERg=="}}
            tool = {"name":"inspect_local","description":"读取温度", "input_schema":{
                "type":"object","properties":{"zone":{"type":"string"},"minimum":{"default":1e-06}}}}
            scenarios = [
                ({"model":selector}, 3),
                ({"model":selector,"messages":[{"role":"user","content":[{"type":"text","text":"a",
                    "cache_control":{"type":"ephemeral"}}, {"type":"text","text":"b"}]}]}, 9),
                ({"model":selector,"messages":[{"role":"user","content":[bytes_logo, document]}]}, 4403),
                ({"model":selector,"tools":[tool], "system":[{"type":"text","text":"甲"},
                    {"type":"text","text":"乙","cache_control":{"type":"ephemeral","ttl":"5m"}}],
                  "messages":[{"role":"user","content":"Read one sample."},
                    {"role":"assistant","content":[{"type":"thinking","thinking":"not counted"},
                     {"type":"tool_use","id":"toolu_synthetic","name":"inspect_local","input":{"zone":"東"}}]},
                    {"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_synthetic","is_error":True,
                        "content":[{"type":"text","text":"检测失败"},bytes_logo,42]},
                        {"type":"text","text":"Give the operator the result."}]}]}, None),
            ]
            for payload, fixed in scenarios:
                expectation = await legacy.post(_COUNT, headers=headers, json=payload)
                answer = await native.post(_COUNT, headers={**headers,"anthropic-beta":"synthetic-preflight"}, json=payload)
                assert answer.status_code == expectation.status_code == 200 and answer.json() == expectation.json(), answer.text
                if fixed is not None:
                    assert answer.json() == {"input_tokens":fixed}

            # The concrete legacy estimate does not need a configured model.
            direct_body = {**body,"model":"synthetic-unregistered"}
            reference_direct = await legacy.post(_DIRECT_COUNT, headers=headers, json=direct_body)
            current_direct = await native.post(_DIRECT_COUNT, headers=headers, json=direct_body)
            assert current_direct.status_code == reference_direct.status_code == 200
            assert current_direct.json() == reference_direct.json() == {"input_tokens":18}

            for invalid, status, error in [
                ({**body,"model":"synthetic-primary/embedding/default"}, 400, "invalid_request_error"),
                ({**body,"model":"synthetic-primary/text/high"}, 404, "not_found_error"),
                ({**body,"model":"absent/text/standard"}, 404, "not_found_error"),
                ({**body,"messages":None}, 400, "invalid_request_error"),
                ({**body,"tools":[{"input_schema":{}}]}, 400, "invalid_request_error"),
                ([], 400, "invalid_request_error"),
            ]:
                expected_error = await legacy.post(_COUNT, headers=headers, json=invalid)
                refused = await native.post(_COUNT, headers=headers, json=invalid)
                assert refused.status_code == expected_error.status_code == status, refused.text
                assert refused.json()["type"] == "error" and refused.json()["error"]["type"] == error

            unsigned = await native.get(_MODELS)
            assert unsigned.status_code == 401 and unsigned.headers["www-authenticate"] == "Bearer"
            did_not_grant = UserModel(email=f"preflight-outsider-{uuid4()}@example.test", hashed_password="unused", is_active=True)
            db.add(did_not_grant)
            await db.commit()
            other_jwt = create_access_token({"sub":did_not_grant.email,"user_id":did_not_grant.id,
                                            "auth_version":did_not_grant.auth_version})
            other_headers = {"Authorization":f"Bearer {other_jwt}"}
            forbidden = await native.get(_MODELS, headers=other_headers)
            assert forbidden.status_code == 403 and forbidden.json()["error"]["type"] == "permission_error"
            assert (await native.post(_COUNT, headers=other_headers, json=body)).status_code == 403

            provider.is_active = False
            await db.commit()
            empty = (await native.get(_MODELS, headers=headers)).json()
            assert empty == {"data":[],"has_more":False,"first_id":None,"last_id":None}
            assert (await native.post(_COUNT, headers=headers, json=body)).status_code == 404
            token = await db.scalar(select(UserToken).where(UserToken.user_id == user.id))
            assert token is not None
            token.enabled = False
            await db.commit()
            revoked = await native.post(_COUNT, headers=headers, json=body)
            assert revoked.status_code == 401 and revoked.json()["error"]["type"] == "authentication_error"
            assert (await native.get(_MODELS, headers=headers)).status_code == 401
            assert not received
            assert ledger_before[:3] == (0, 0, 0)
            assert (await db.execute(accounting)).one() == ledger_before
    finally:
        await runner.cleanup()
