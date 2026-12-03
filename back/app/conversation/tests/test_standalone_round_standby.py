"""Use the configured text standby only before an inactive primary can submit."""

import asyncio
from contextlib import AsyncExitStack
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import delete, select, text

from app.chat.tests.test_native_facade import _scope
from app.conversation.models import ConversationRound, ConversationRoundMessage
from app.llm import LLM, LLMProvider, LlmProfile
from app.llm.models import LLMCall, LLMProviderPermit
from app.messenger import create_internal_room
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import get_db_session
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401

from .standalone_site import configure_empty_normal_chat
from .test_standalone_round import _standalone

PROMPT = "Describe an imaginary paper boat in a short sentence."
ANSWER = "The folded paper boat has a blue stripe."
PASSWORD = "Synthetic standby account 582"
MODEL = "gpt-4o-synthetic-text-standby"
SECONDARY_KEY = "synthetic-standby-only"


@pytest.mark.asyncio
@pytest.mark.parametrize("journey", [
    "explicit", "default_restart", "reactivated_while_down", "revoked_while_down", "ambiguous",
    "upstream_error", "unqualified_active_primary",
])
async def test_standalone_chat_binds_one_inactive_primary_standby(
    committed_database, monkeypatch: pytest.MonkeyPatch, unused_tcp_port_factory, responses_sse, journey: str,
) -> None:
    provider_port = unused_tcp_port_factory()
    restart = journey in {"default_restart", "reactivated_while_down", "revoked_while_down", "ambiguous"}
    deliver = journey in {"explicit", "default_restart"}
    async with committed_database.begin() as writer:
        agent, owner, _ = await _scope(writer)
        agent_id, owner_id = agent.id, owner.id
        email = owner.email.replace("@example.test", "@example.com")
        owner.email, owner.hashed_password = email, encrypt_password(PASSWORD)
        grants = list(await writer.scalars(select(Privilege).where(Privilege.code.in_(("CHAT_ACCESS", "CHAT_SEND")))))
        assert {grant.code for grant in grants} == {"CHAT_ACCESS", "CHAT_SEND"}
        role = Role(code=f"synthetic-standby-{uuid4().hex[:8]}", privileges=grants)
        writer.add(role)
        await writer.flush()
        writer.add(Assignment(user_id=owner.id, role_id=role.id, is_default=True))
        role_id, send_id = role.id, next(grant.id for grant in grants if grant.code == "CHAT_SEND")
        await writer.execute(text("UPDATE llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
        models: dict[str, LLM] = {}
        providers: dict[str, LLMProvider] = {}
        for catalog, name in (("deepseek", "deepseek-v4-pro"), ("openai-api", MODEL)):
            provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
            if provider is None:
                provider = LLMProvider(name=f"Synthetic {catalog}", catalog_code=catalog)
                writer.add(provider)
            provider.base_url = f"http://127.0.0.1:{provider_port}/v1"
            provider.api_key = get_encryption_service().encrypt(
                SECONDARY_KEY if catalog == "openai-api" else "synthetic-primary-never-sent",
            )
            provider.is_active = catalog == "openai-api" or journey == "unqualified_active_primary"
            await writer.flush()
            model = await writer.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == name))
            if model is None:
                model = LLM(provider=provider, llm_name=name, code=f"standby-{uuid4().hex}",
                            label="Synthetic standby model")
                writer.add(model)
            model.cost_per_input_token, model.cost_per_output_token = 2, 3
            models[catalog], providers[catalog] = model, provider
        await writer.flush()
        primary = LlmProfile(label="Synthetic primary", text_low_llm_id=models["deepseek"].id,
                             text_low_reasoning_effort="high" if journey == "unqualified_active_primary" else "none")
        standby = LlmProfile(label="Synthetic fallback", text_low_llm_id=models["openai-api"].id,
                             is_default_fallback=journey == "default_restart")
        writer.add_all([primary, standby])
        await writer.flush()
        agent.agent_driver = "internal"
        agent.profile_id = primary.id
        agent.fallback_profile_id = None if journey == "default_restart" else standby.id
        standby_id, primary_id, backup_id = standby.id, models["deepseek"].id, models["openai-api"].id
        primary_provider = providers["deepseek"].id
        database = await writer.scalar(text("SELECT current_database()"))

    async with get_db_session() as db:
        await configure_empty_normal_chat(db, agent_id)
        room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
        assert room is not None
        room_id = room.id
    monkeypatch.setenv("PATH", "/nonexistent")
    posted, release = asyncio.Event(), asyncio.Event()
    requests: list[str] = []

    async def upstream(request: web.Request) -> web.Response:
        requests.append(request.path)
        assert requests == ["/v1/responses"]
        assert request.headers.get("Authorization") == f"Bearer {SECONDARY_KEY}"
        body = await request.json()
        assert body["model"] == MODEL and body["stream"] is True and body["store"] is False
        assert body["input"][-1] == {"role": "user", "content": PROMPT}
        assert "tools" not in body
        posted.set()
        await release.wait()
        if journey == "upstream_error":
            return web.Response(status=503)
        return web.Response(content_type="text/event-stream", text=responses_sse({
            "id": "resp-synthetic-standby", "object": "response", "status": "completed", "model": MODEL,
            "output": [{"id": "synthetic-standby-message", "type": "message", "role": "assistant",
                        "status": "completed", "content": [{"type": "output_text", "text": ANSWER}]}],
            "usage": {"input_tokens": 9, "output_tokens": 6, "total_tokens": 15},
        }))

    async def headers(native) -> dict[str, str]:
        auth = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
        assert auth.status_code == 200, auth.text
        return {"Authorization": f"Bearer {auth.json()['access_token']}"}

    async def wait_round(expected: str) -> ConversationRound:
        async with asyncio.timeout(12):
            while True:
                async with committed_database() as db:
                    row = await db.get(ConversationRound, round_id)
                    assert row is not None
                    if row.status == expected:
                        return row
                    assert row.status not in {"SUCCEEDED", "ERROR_RESOLVED"}, row.last_error
                await asyncio.sleep(.05)

    server = web.Application()
    server.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    path = f"/api/chat/rooms/{room_id}/messages"
    payload = {"text": PROMPT, "client_message_id": str(uuid4())}
    try:
        await web.TCPSite(runner, "127.0.0.1", provider_port).start()
        async with AsyncExitStack() as initial:
            # Release the DB row only after the nested process has been stopped.
            lock = await initial.enter_async_context(committed_database.begin())
            native = await initial.enter_async_context(_standalone(unused_tcp_port_factory(), database, crash=restart))
            response = await native.post(path, headers=await headers(native), json=payload)
            if journey == "unqualified_active_primary":
                assert response.status_code == 501, response.text
                assert not requests
                return
            assert response.status_code == 201, response.text
            input_id = UUID(response.json()["id"])
            async with committed_database() as db:
                round_id = await db.scalar(select(ConversationRoundMessage.round_id).where(
                    ConversationRoundMessage.message_id == input_id, ConversationRoundMessage.role == "input"))
            assert round_id is not None
            await asyncio.wait_for(posted.wait(), timeout=8)
            if restart and journey != "ambiguous":
                await lock.execute(text("SELECT id FROM conversation_rounds WHERE id=:id FOR NO KEY UPDATE"),
                                   {"id": round_id})
                release.set()
                async with asyncio.timeout(8):
                    while True:
                        async with committed_database() as db:
                            receipt = await db.get(LLMCall, round_id)
                            assert receipt is not None
                            if receipt.status == "completed":
                                break
                        await asyncio.sleep(.05)
                process_barrier = await lock.get(ConversationRound, round_id)
                assert process_barrier is not None and process_barrier.status == "RUNNING"
            elif not restart:
                release.set()
                await wait_round("SUCCEEDED" if deliver else "ERROR_RESOLVED")
        if restart:
            async with committed_database.begin() as db:
                if journey == "reactivated_while_down":
                    provider = await db.get(LLMProvider, primary_provider)
                    assert provider is not None
                    provider.is_active = True
                if journey == "revoked_while_down":
                    await db.execute(delete(RolePrivilege).where(RolePrivilege.role_id == role_id,
                                                                 RolePrivilege.privilege_id == send_id))
                await db.execute(text("UPDATE conversation_rounds SET lease_expires_at=clock_timestamp()-interval '1 second' "
                                      "WHERE id=:id AND status='RUNNING'"), {"id": round_id})
            release.set()
        async with _standalone(unused_tcp_port_factory(), database) as native:
            final = await wait_round("SUCCEEDED" if deliver else "ERROR_RESOLVED")
            journal = await native.get(path, headers=await headers(native))
            assert journal.status_code == 200, journal.text
            assert [row["text"] for row in journal.json()["items"]] == ([PROMPT, ANSWER] if deliver else [PROMPT])
        async with committed_database() as db:
            [call] = (await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
            assert call.id == round_id and call.provider_code == "openai-api" and call.llm_id == backup_id
            assert call.fallback_from_llm_id == primary_id and call.fallback_profile_id == standby_id
            assert call.fallback_reason == "primary_provider_inactive_before_submission"
            assert await db.get(LLMProviderPermit, round_id) is None
            assert requests == ["/v1/responses"] and not final.effect_started
            if deliver:
                assert call.cost == pytest.approx((9 * 2 + 6 * 3) / 1_000_000)
                assert final.execution_result is not None and final.execution_result["cost"] == call.cost
    finally:
        release.set()
        await runner.cleanup()
