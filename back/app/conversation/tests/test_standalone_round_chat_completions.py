"""The autonomous Chat sends one tool-free, metered Chat Completions request."""

import asyncio
import json
from contextlib import AsyncExitStack
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import delete, select, text

from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation.models import ConversationRound, ConversationRoundMessage, ConversationTaskLink
from app.llm import LLM, LLMProvider, LlmProfile
from app.llm.models import LLMCall, LLMProviderPermit
from app.messenger import create_internal_room
from app.services.authorization_models import ActionAuthorization
from app.services.models import Service
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import get_db_session
from core.user.user_service import encrypt_password
from core.util import get_encryption_service

from .standalone_site import configure_empty_normal_chat
from .test_standalone_round import _round, _standalone


PROMPT = "Describe the colours of an imaginary kite in one sentence."
ANSWER = "The imaginary kite has blue stripes and a yellow tail."


@pytest.mark.asyncio
@pytest.mark.parametrize("catalog,model_name,outcome", [
    *(("anthropic-api", "claude-sonnet-4-6", outcome)
      for outcome in ("completed_receipt_restart", "unexpected_tool", "task_catalogue", "respond_completed")),
    *(("deepseek", "deepseek-v4-pro", outcome)
      for outcome in ("completed_receipt_restart", "profile_changed", "unexpected_tool", "task_catalogue", "wrong_model",
                      "truncated", "unexpected_reasoning", "fallback_writer", "respond_completed", "respond_profile_changed",
                      "respond_revoked", "respond_ambiguous", "respond_busy_delivery", "normal_busy_delivery",
                      "respond_busy_revoked")),
    *(("gemini", "gemini-3.5-flash-lite", outcome)
      for outcome in ("completed_receipt_restart", "profile_changed", "task_catalogue", "wrong_effort",
                      "wrong_model", "truncated", "invalid_usage", "respond_completed", "respond_revoked")),
])
async def test_standalone_normal_chat_completions(
    committed_database, monkeypatch, unused_tcp_port_factory, catalog: str, model_name: str, outcome: str,
) -> None:
    deepseek = catalog == "deepseek"
    gemini = catalog == "gemini"
    effort = "low" if gemini else "none"
    compatibility_base = "/v1beta/openai" if gemini else "/v1"
    explicit = outcome.startswith("respond_")
    key = f"synthetic-{catalog}-standalone-key"
    upstream_id = f"chatcmpl-synthetic-{catalog}-round"
    provider_port = unused_tcp_port_factory()
    password = "Synthetic standalone Chat fixture 37"
    async with get_db_session() as db:
        agent, owner, outsider = await _scope(db)
        await configure_empty_normal_chat(db, agent.id)
        codes = ("CHAT_ACCESS", "CHAT_SEND", "PERMISSION_DECIDE")
        grants = list(await db.scalars(select(Privilege).where(Privilege.code.in_(codes))))
        assert {grant.code for grant in grants} == set(codes)
        role = Role(code=f"synthetic-direct-chat-{uuid4().hex[:8]}", privileges=grants)
        db.add(role)
        for user in (owner, outsider):
            user.email = user.email.replace("@example.test", "@example.com")
            user.hashed_password = encrypt_password(password)
        await db.flush()
        db.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in (owner, outsider)])
        await db.execute(text("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
        if provider is None:
            provider = LLMProvider(name="Synthetic direct Chat", catalog_code=catalog)
            db.add(provider)
        provider.base_url = f"http://127.0.0.1:{provider_port}{compatibility_base}"
        provider.api_key = get_encryption_service().encrypt(key)
        provider.is_active = True
        await db.flush()
        model = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == model_name))
        if model is None:
            model = LLM(provider=provider, llm_name=model_name, code=f"synthetic-chat-{uuid4().hex}",
                        label="Synthetic direct Chat", cost_per_input_token=1, cost_per_output_token=2)
            db.add(model)
            await db.flush()
        if deepseek or gemini:
            model.cost_per_input_token, model.cost_per_cached_input_token, model.cost_per_output_token = 2, 1, 3
        profile = LlmProfile(label="Synthetic normal Chat", text_low_llm_id=model.id,
                             text_low_reasoning_effort="high" if outcome == "wrong_effort" else effort)
        db.add(profile)
        await db.flush()
        agent.agent_driver = "internal"
        agent.profile_id = profile.id
        backup_profile_id = None
        if outcome == "fallback_writer":
            backup = LLM(provider=provider, llm_name="deepseek-v4-flash-test", code=f"synthetic-backup-{uuid4().hex}",
                         label="Synthetic standby")
            db.add(backup)
            await db.flush()
            standby = LlmProfile(label="Synthetic standby", text_low_llm_id=backup.id)
            db.add(standby)
            await db.flush()
            backup_profile_id = standby.id
        if outcome == "task_catalogue":
            service = await db.scalar(select(Service).where(Service.code == "task"))
            assert service is not None
            service.conversation_tools = {"native": ["task_run"]}
            account = await db.scalar(select(Connection).where(Connection.agent_id == agent.id,
                                      Connection.service_id == service.id, Connection.active.is_(True)))
            assert account is not None
            await set_connection_function_state(account.id, "task_run", "ask", commit=False)
        if explicit:
            staged, _ = await _round(db, agent, owner, PROMPT)
            room_id, round_id = staged.room_id, staged.id
            input_id = await db.scalar(select(ConversationRoundMessage.message_id).where(
                ConversationRoundMessage.round_id == round_id, ConversationRoundMessage.role == "input"))
            assert input_id is not None
        else:
            room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
            assert room is not None
            room_id = room.id
        agent_id, owner_id, model_id = agent.id, owner.id, model.id
        role_id = role.id
        send_id = next(grant.id for grant in grants if grant.code == "CHAT_SEND")
        profile_id = profile.id
        owner_email, outsider_email = owner.email, outsider.email
        database = await db.scalar(text("SELECT current_database()"))
    assert database is not None
    monkeypatch.setenv("PATH", "/nonexistent")

    allowed = asyncio.Event()
    posted = asyncio.Event()
    requests: list[dict] = []

    async def upstream(request: web.Request) -> web.Response:
        body = await request.json()
        requests.append(body)
        assert len(requests) == 1 and request.path == f"{compatibility_base}/chat/completions"
        assert request.headers["Authorization"] == f"Bearer {key}" and "x-api-key" not in request.headers
        expected = {"model", "messages", "stream", "stream_options"}
        if deepseek:
            expected.add("thinking")
            assert body["thinking"] == {"type": "disabled"}
        if gemini:
            expected.add("reasoning_effort")
            assert body["reasoning_effort"] == effort
        assert set(body) == expected
        assert body["model"] == model_name and body["stream"] is True and body["stream_options"] == {"include_usage": True}
        assert [message["role"] for message in body["messages"]] == ["system", "user"]
        assert body["messages"][-1]["content"] == PROMPT
        if explicit:
            assert "The user chose Reply now." in body["messages"][0]["content"]
        posted.set()
        await allowed.wait()
        delta = {"role": "assistant", "content": ANSWER}
        if outcome == "unexpected_tool":
            delta["tool_calls"] = [{"index": 0, "id": "synthetic-tool", "type": "function",
                                    "function": {"name": "task_run", "arguments": "{}"}}]
        if outcome == "unexpected_reasoning" or gemini:
            delta["reasoning_content"] = "Unexpected private fixture data."
        common = {"id": upstream_id, "object": "chat.completion.chunk",
                  "model": "deepseek-v4-flash" if outcome == "wrong_model" else model_name}
        usage = ({"prompt_tokens": 9, "completion_tokens": 6, "total_tokens": 15,
                  "prompt_cache_hit_tokens": 3, "prompt_cache_miss_tokens": 6} if deepseek else
                  {"prompt_tokens": 9, "completion_tokens": 6, "total_tokens": 15, "cost": 0.000021})
        if gemini:
            usage = {"prompt_tokens": 9, "completion_tokens": 6,
                     "total_tokens": 18 if outcome == "invalid_usage" else 17,
                     "prompt_tokens_details": {"cached_tokens": 3},
                     "completion_tokens_details": {"reasoning_tokens": 2}}
        frames = [
            {**common, "choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {**common, "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
            {**common, "choices": [], "usage": usage},
        ]
        return web.Response(content_type="text/event-stream", text="".join(
            f"data: {json.dumps(frame)}\n\n" for frame in frames) + ("" if outcome == "truncated" else "data: [DONE]\n\n"))

    async def login(native, email: str) -> dict[str, str]:
        native.cookies.clear()
        response = await native.post("/api/auth/login-json", json={"email": email, "password": password})
        assert response.status_code == 200, response.text
        return {"Authorization": f"Bearer {response.json()['access_token']}"}

    async def wait_round(expected: str) -> ConversationRound:
        async with asyncio.timeout(12):
            while True:
                async with get_db_session() as db:
                    round_ = await db.get(ConversationRound, round_id)
                    assert round_ is not None
                    if round_.status == expected:
                        return round_
                    assert round_.status not in {"SUCCEEDED", "ERROR_RESOLVED"}, round_.last_error
                await asyncio.sleep(.05)

    server = web.Application()
    server.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    path = f"/api/chat/rooms/{room_id}/messages"
    payload = {"client_message_id": str(uuid4()), "text": PROMPT}
    busy_delivery = outcome in {"respond_busy_delivery", "normal_busy_delivery", "respond_busy_revoked"}
    restart = (explicit and not busy_delivery) or outcome in {"completed_receipt_restart", "profile_changed"}
    deliver = outcome in {"completed_receipt_restart", "respond_completed", "respond_busy_delivery", "normal_busy_delivery"}
    ambiguous = outcome == "respond_ambiguous"
    try:
        await web.TCPSite(runner, "127.0.0.1", provider_port).start()
        async with AsyncExitStack() as initial:
            blocker = await initial.enter_async_context(get_db_session())
            native = await initial.enter_async_context(_standalone(unused_tcp_port_factory(), database, crash=restart))
            control = f"/api/chat/rooms/{room_id}/activity/{round_id}/control" if explicit else path
            command = {"action": "respond", "expected_attempt": 0} if explicit else payload
            forbidden = await native.post(control, headers=await login(native, outsider_email), json=command)
            assert forbidden.status_code == 403, forbidden.text
            headers = await login(native, owner_email)
            if explicit:
                stale = await native.post(control, headers=headers, json={**command, "expected_attempt": 1})
                assert stale.status_code == 409, stale.text
                assert not requests
            if outcome == "fallback_writer":
                assert backup_profile_id is not None
                await blocker.execute(text("SELECT pg_advisory_xact_lock(hashtext('app.llm.default-fallback-profile'))"))
                await blocker.execute(text("UPDATE public.llm_profiles SET is_default_fallback=true WHERE id=:id"),
                                      {"id": backup_profile_id})
                async with asyncio.timeout(4):
                    waiting = await native.post(path, headers=headers, json=payload)
                assert waiting.status_code == 409, waiting.text
                await blocker.commit()
            response = await native.post(control, headers=headers, json=command)
            if outcome in {"task_catalogue", "fallback_writer", "wrong_effort"}:
                assert response.status_code == 501, response.text
                assert not requests
                assert await blocker.scalar(select(ConversationRound.id).where(ConversationRound.room_id == room_id)) is None
                journal = await native.get(path, headers=headers)
                assert journal.status_code == 200 and not journal.json()["items"]
                return
            if explicit:
                assert response.status_code == 200, response.text
                assert response.json()["round_id"] == str(round_id)
            else:
                assert response.status_code == 201, response.text
                input_id = UUID(response.json()["id"])
                round_id = await blocker.scalar(select(ConversationRound.id).join(ConversationRoundMessage).where(
                    ConversationRound.room_id == room_id, ConversationRoundMessage.message_id == input_id,
                    ConversationRoundMessage.role == "input",
                ))
            assert round_id is not None
            await asyncio.wait_for(posted.wait(), timeout=8)
            if restart and not ambiguous:
                await blocker.execute(text("SELECT id FROM public.conversation_rounds WHERE id=:id FOR NO KEY UPDATE"),
                                      {"id": round_id})
            if busy_delivery:
                # This writer closes without changing the configured profile.
                # A contention-only proof must not discard the paid result.
                await blocker.execute(text("SELECT pg_advisory_xact_lock(hashtext('app.llm.default-fallback-profile'))"))
            if not ambiguous:
                allowed.set()
            if ambiguous:
                call = await blocker.get(LLMCall, round_id)
                assert call is not None and call.status == "running"
            elif restart or busy_delivery:
                async with asyncio.timeout(8):
                    while True:
                        call = await blocker.get(LLMCall, round_id, populate_existing=True)
                        if call is not None and call.status == "completed":
                            assert call.upstream_request_id == upstream_id
                            break
                        assert call is None or call.status == "running"
                        await asyncio.sleep(.05)
                journal = await native.get(path, headers=headers)
                assert journal.status_code == 200 and [row["id"] for row in journal.json()["items"]] == [str(input_id)]
                if busy_delivery:
                    with pytest.raises(TimeoutError):
                        await asyncio.wait_for(wait_round("SUCCEEDED"), timeout=.6)
                    if outcome == "respond_busy_revoked":
                        await blocker.execute(delete(RolePrivilege).where(RolePrivilege.role_id == role_id,
                                                                         RolePrivilege.privilege_id == send_id))
                    await blocker.commit()
                    await wait_round("SUCCEEDED" if deliver else "ERROR_RESOLVED")
            else:
                await wait_round("ERROR_RESOLVED")
        if restart:
            async with get_db_session() as db:
                if outcome in {"profile_changed", "respond_profile_changed"}:
                    await db.execute(text("UPDATE public.llm_profiles SET text_low_reasoning_effort='high' WHERE id=:id"),
                                     {"id": profile_id})
                if outcome == "respond_revoked":
                    await db.execute(delete(RolePrivilege).where(RolePrivilege.role_id == role_id,
                                                                 RolePrivilege.privilege_id == send_id))
                expired = await db.scalar(text("UPDATE public.conversation_rounds "
                    "SET lease_expires_at=clock_timestamp()-interval '1 second' "
                    "WHERE id=:id AND status='RUNNING' RETURNING id"), {"id": round_id})
                assert expired == round_id
            allowed.set()
        async with _standalone(unused_tcp_port_factory(), database) as native:
            final = await wait_round("SUCCEEDED" if deliver else "ERROR_RESOLVED")
            headers = await login(native, owner_email)
            if not explicit:
                replay = await native.post(path, headers=headers, json=payload)
                assert replay.status_code == 201 and replay.json()["id"] == str(input_id), replay.text
            journal = await native.get(path, headers=headers)
            assert journal.status_code == 200
            entry, *replies = journal.json()["items"]
            assert entry["id"] == str(input_id)
            assert [reply["text"] for reply in replies] == ([ANSWER] if deliver else [])
        async with get_db_session() as db:
            [call] = (await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
            assert call.id == round_id and call.llm_id == model_id and call.requester_user_id == owner_id
            assert call.agent_id == agent_id and call.provider_code == catalog and call.reasoning_effort == effort
            assert call.purpose == "conversation.text" and call.requested_model == call.effective_model == model_name
            assert call.tool_calls == [] and await db.get(LLMProviderPermit, round_id) is None
            assert await db.scalar(select(ActionAuthorization.id).where(ActionAuthorization.agent_id == agent_id)) is None
            assert await db.scalar(select(ConversationTaskLink.id).where(ConversationTaskLink.round_id == round_id)) is None
            assert len(requests) == 1 and not final.effect_started
            if (restart and not ambiguous) or busy_delivery:
                assert call.status == "completed" and call.upstream_request_id == upstream_id
                assert (call.input_tokens, call.output_tokens, call.cache_read_tokens) == (
                    9, 8 if gemini else 6, 3 if deepseek or gemini else 0,
                )
                if gemini:
                    assert call.reasoning_tokens == 2 and call.response_text == ANSWER
                    assert not call.reasoning and "Unexpected private fixture data." not in call.raw_response
            if deliver:
                assert final.delivery_state == "DELIVERED" and final.execution_result is not None
                assert final.execution_result["result"] == ANSWER and final.execution_result["cost"] == call.cost > 0
                assert final.execution_result["usage"]["requests"] == 1
                assert final.execution_result["usage"]["token_quality"] == "exact"
                if deepseek or gemini:
                    output = 8 if gemini else 6
                    assert call.cost == pytest.approx((6 * 2 + 3 + output * 3) / 1_000_000)
            else:
                assert call.status == ("completed" if (restart and not ambiguous) or busy_delivery else "error")
                assert final.delivery_state == "SKIPPED"
    finally:
        allowed.set()
        await runner.cleanup()
