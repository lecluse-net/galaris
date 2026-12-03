"""Ordinary text Chat keeps the actual baseline OpenRouter Responses envelope."""

import asyncio
import importlib.util
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.chat.tests.test_native_facade import _scope
from app.conversation.models import ConversationRound, ConversationRoundMessage
from app.llm import LLM, LLMProvider, LlmProfile
from app.llm.models import LLMCall, LLMProviderPermit
from app.messenger import create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.service import handle_incoming
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401

from .standalone_site import configure_empty_normal_chat
from .test_standalone_round import _standalone


MODEL = "deepseek/deepseek-v4.1-flash-1017"
PROMPT = "Describe one imaginary butterfly."
ANSWER = "The butterfly has green wings and silver dots."
FOLLOWUP = "What colour are the dots?"
FOLLOWUP_ANSWER = "The dots are silver."
KEY = "synthetic-openrouter-chat-key"
PRIVATE = "This is a synthetic private reasoning summary."


async def configure_openrouter(db, port):
    agent, owner, outsider = await _scope(db)
    await configure_empty_normal_chat(db, agent.id)
    await db.execute(text("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
    provider = (await db.scalars(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))).one()
    model = (await db.scalars(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == MODEL))).one()
    provider.base_url = f"http://127.0.0.1:{port}/api/v1"
    provider.api_key = get_encryption_service().encrypt(KEY)
    provider.is_active = True
    profile = LlmProfile(label="Synthetic ordinary OpenRouter Chat", text_low_llm_id=model.id,
                         text_low_reasoning_effort="low")
    db.add(profile)
    await db.flush()
    agent.agent_driver = "internal"
    agent.profile_id = profile.id
    return agent, owner, outsider, model, profile


def completed(response_id, answer=ANSWER, **usage):
    return {
        "id": response_id, "object": "response", "created_at": 1, "model": MODEL, "status": "completed",
        "output": [{
            "id": "answer", "type": "message", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "text": answer, "annotations": []}],
        }],
        "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15, **usage},
    }


@pytest.mark.asyncio
@pytest.mark.skipif(importlib.util.find_spec("pydantic_ai") is None, reason="Historical SDK wire oracle")
async def test_openrouter_ordinary_chat_historical_wire(
    inference_db, monkeypatch, unused_tcp_port, responses_sse,
):
    from app.agent import DispatchDecision, DispatchResult
    from app.agent.contracts import ConversationWorkAnalysis
    from app.conversation import controller, scheduler
    from app.conversation.service import claim_next_round
    from app.harness import conversation as harness
    from core import settings

    agent, owner, _, model, _ = await configure_openrouter(inference_db, unused_tcp_port)
    owner_id, agent_id, model_id = owner.id, agent.id, model.id
    await inference_db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    signal = Signal("synthetic-openrouter-ordinary-sdk")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    monkeypatch.setattr(harness, "dispatch_conversation", AsyncMock(return_value=DispatchResult(
        prompt="Synthetic routing", decision=DispatchDecision(route="EXEC"),
    )))
    monkeypatch.setattr(harness, "analyze_conversation_work", AsyncMock(return_value=ConversationWorkAnalysis()))
    open_sdk = AsyncMock(wraps=harness.create_agent)
    monkeypatch.setattr(harness, "create_agent", open_sdk)

    requests = []

    async def upstream(request):
        body = await request.json()
        requests.append((request.path, request.headers["Authorization"], body))
        index = len(requests)
        answer = ANSWER if index == 1 else FOLLOWUP_ANSWER
        return web.Response(text=responses_sse(completed(f"resp-synthetic-openrouter-sdk-{index}", answer, cost=.000023)),
                            content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        for prompt in (PROMPT, FOLLOWUP):
            async with get_db_session():
                saved = await native_facade.publish_internal_message(
                    user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=prompt,
                    language="en", release_request_transaction=True,
                )
                assert saved is not None
            async with get_db_session():
                claim = await claim_next_round("synthetic-openrouter-sdk-worker")
                assert claim is not None and claim.lease_token is not None
                assert claim.driver_code == "internal" and not claim.response_only
                round_id, lease = claim.id, claim.lease_token
            async with asyncio.timeout(25):
                await scheduler._execute(round_id, lease)
            async with get_db_session() as db:
                row = await db.get(ConversationRound, round_id)
                assert row and row.status == "SUCCEEDED", row.last_error if row else None
                call = (await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).one()
                assert call.status == "completed" and call.llm_id == model_id and call.provider_code == "openrouter"
                assert call.inference_cost == pytest.approx(.000023)
        assert open_sdk.await_count == len(requests) == 2
        for index, (path, authorization, body) in enumerate(requests):
            assert path == "/api/v1/responses" and authorization == f"Bearer {KEY}"
            check_controls(body)
            assert PROMPT in body["input"][0]["content"] and body["instructions"].strip()
            assert [item["role"] for item in body["input"]] == (["user", "assistant", "user"] if index else ["user"])
            if index:
                assert body["input"][1] == {"role": "assistant", "content": ANSWER}
                assert FOLLOWUP in body["input"][2]["content"]
    finally:
        await runner.cleanup()


def check_controls(body):
    assert {name: value for name, value in body.items() if name not in {"input", "instructions"}} == {
        "model": MODEL, "store": False, "stream": True, "temperature": 0.0, "reasoning": {"effort": "low"},
    }


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", [
    "lost_ack", "upstream_cost", "truncated", "wrong_model", "provider_rejected",
    "profile_changed", "unsupported_effort", "fallback_configured", "inherited_profile", "inherited_changed",
])
async def test_openrouter_autonomous_ordinary_chat(
    committed_database, monkeypatch, unused_tcp_port_factory, responses_sse, outcome,
):
    provider_port = unused_tcp_port_factory()
    password = "Synthetic OpenRouter Chat fixture 84"
    inherits = outcome in {"inherited_profile", "inherited_changed"}
    reaches_receipt = outcome in {"lost_ack", "upstream_cost", "profile_changed"} or inherits
    deliver = outcome in {"lost_ack", "upstream_cost", "inherited_profile"}
    expected_cost = .000019 if outcome == "upstream_cost" else .000023
    async with get_db_session() as db:
        agent, owner, outsider, model, profile = await configure_openrouter(db, provider_port)
        if outcome == "unsupported_effort":
            profile.text_low_reasoning_effort = "high"
        elif outcome == "fallback_configured":
            backup = await db.scalar(select(LLM).where(LLM.llm_name == "openai/gpt-5.4-nano"))
            assert backup is not None
            db.add(LlmProfile(label="Synthetic configured standby", is_default_fallback=True, text_low_llm_id=backup.id))
        if inherits:
            agent.profile_id = None
            applied = await db.execute(text("UPDATE public.params SET value=:value WHERE name='llm_profile_id'"),
                                       {"value": str(profile.id)})
            assert applied.rowcount == 1
        grants = list(await db.scalars(select(Privilege).where(Privilege.code.in_(("CHAT_ACCESS", "CHAT_SEND")))))
        assert {grant.code for grant in grants} == {"CHAT_ACCESS", "CHAT_SEND"}
        role = Role(code=f"synthetic-router-chat-{uuid4().hex[:8]}", privileges=grants)
        db.add(role)
        for user in (owner, outsider):
            user.email = user.email.replace("@example.test", "@example.com")
            user.hashed_password = encrypt_password(password)
        await db.flush()
        db.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in (owner, outsider)])
        agent_id, owner_id, model_id, profile_id = agent.id, owner.id, model.id, profile.id
        email, outsider_email = owner.email, outsider.email
        database = await db.scalar(text("SELECT current_database()"))
        room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
        assert room is not None
        room_id = room.id
    assert database is not None
    monkeypatch.setenv("PATH", "/nonexistent")
    posted, release = asyncio.Event(), asyncio.Event()
    seen = []
    upstream_id = "resp-synthetic-openrouter-autonomous-1"

    async def upstream(request):
        body = await request.json()
        seen.append((request.path, request.headers["Authorization"], body))
        posted.set()
        await release.wait()
        if outcome == "provider_rejected":
            return web.json_response({"error": {"message": "Synthetic provider refusal"}}, status=503)
        index = len(seen)
        terminal = completed(
            f"resp-synthetic-openrouter-autonomous-{index}", ANSWER if index == 1 else FOLLOWUP_ANSWER,
            cost_details={"upstream_inference_cost": .000019},
            input_tokens_details={"cached_tokens": 2, "cache_write_tokens": 1},
            output_tokens_details={"reasoning_tokens": 1},
        )
        if outcome != "upstream_cost":
            terminal["usage"]["cost"] = "0.000023"
        if outcome == "wrong_model":
            terminal["model"] = "deepseek/deepseek-v4-pro"
        terminal["output"].insert(0, {
            "id": "thought", "type": "reasoning", "status": "completed", "encrypted_content": PRIVATE,
            "summary": [{"type": "summary_text", "text": PRIVATE}],
        })
        stream = responses_sse(terminal)
        if outcome == "truncated":
            stream = "\n\n".join(stream.rstrip().split("\n\n")[:-1]) + "\n\n"
        return web.Response(text=stream, content_type="text/event-stream")

    async def login(client, user):
        client.cookies.clear()
        response = await client.post("/api/auth/login-json", json={"email": user, "password": password})
        assert response.status_code == 200, response.text
        return {"Authorization": f"Bearer {response.json()['access_token']}"}

    async def wait_round(round_id, expected):
        async with asyncio.timeout(12):
            while True:
                async with get_db_session() as db:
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
    endpoint = f"/api/chat/rooms/{room_id}/messages"
    payload = {"client_message_id": str(uuid4()), "text": PROMPT}
    try:
        await web.TCPSite(runner, "127.0.0.1", provider_port).start()
        async with get_db_session() as blocker:
            async with _standalone(unused_tcp_port_factory(), database, crash=reaches_receipt) as native:
                denied = await native.post(endpoint, headers=await login(native, outsider_email), json=payload)
                assert denied.status_code == 403
                headers = await login(native, email)
                response = await native.post(endpoint, headers=headers, json=payload)
                if outcome in {"unsupported_effort", "fallback_configured"}:
                    assert response.status_code == 501, response.text
                    assert seen == [] and await blocker.scalar(select(ConversationRound.id).where(
                        ConversationRound.room_id == room_id,
                    )) is None
                    return
                assert response.status_code == 201, response.text
                input_id = UUID(response.json()["id"])
                round_id = await blocker.scalar(select(ConversationRoundMessage.round_id).where(
                    ConversationRoundMessage.message_id == input_id, ConversationRoundMessage.role == "input",
                ))
                assert round_id is not None
                await asyncio.wait_for(posted.wait(), 8)
                if reaches_receipt:
                    await blocker.execute(text("SELECT id FROM conversation_rounds WHERE id=:id FOR NO KEY UPDATE"),
                                          {"id": round_id})
                    release.set()
                    async with asyncio.timeout(8):
                        while True:
                            saved = await blocker.get(LLMCall, round_id, populate_existing=True)
                            if saved and saved.status == "completed":
                                break
                            assert not saved or saved.status == "running"
                            await asyncio.sleep(.05)
                    assert saved.upstream_request_id == upstream_id
                else:
                    release.set()
                    await wait_round(round_id, "ERROR_RESOLVED")
        if reaches_receipt:
            async with get_db_session() as db:
                if outcome == "profile_changed":
                    await db.execute(text("UPDATE llm_profiles SET text_low_reasoning_effort='high' WHERE id=:id"),
                                     {"id": profile_id})
                elif outcome == "inherited_changed":
                    # The exact same text model and effort are not a proof of
                    # the original inherited profile's authority.
                    other = LlmProfile(label="Synthetic newly inherited profile", text_low_llm_id=model_id,
                                       text_low_reasoning_effort="low")
                    db.add(other)
                    await db.flush()
                    await db.execute(text("UPDATE public.params SET value=:value WHERE name='llm_profile_id'"),
                                     {"value": str(other.id)})
                assert await db.scalar(text("UPDATE conversation_rounds SET lease_expires_at = "
                    "clock_timestamp() - interval '1 second' WHERE id=:id AND status='RUNNING' RETURNING id"),
                    {"id": round_id}) == round_id
        async with _standalone(unused_tcp_port_factory(), database) as native:
            row = await wait_round(round_id, "SUCCEEDED" if deliver else "ERROR_RESOLVED")
            headers = await login(native, email)
            replay = await native.post(endpoint, headers=headers, json=payload)
            assert replay.status_code == 201 and replay.json()["id"] == str(input_id)
            timeline = await native.get(endpoint, headers=headers)
            assert timeline.status_code == 200
            assert [item["text"] for item in timeline.json()["items"]] == ([PROMPT, ANSWER] if deliver else [PROMPT])
            assert len(seen) == 1
            if outcome in {"lost_ack", "inherited_profile"}:
                followup = await native.post(endpoint, headers=headers, json={
                    "client_message_id": str(uuid4()), "text": FOLLOWUP,
                })
                assert followup.status_code == 201, followup.text
                async with get_db_session() as db:
                    followup_round = await db.scalar(select(ConversationRoundMessage.round_id).where(
                        ConversationRoundMessage.message_id == UUID(followup.json()["id"]),
                        ConversationRoundMessage.role == "input",
                    ))
                assert followup_round is not None
                continued = await wait_round(followup_round, "SUCCEEDED")
                assert continued.execution_result["result"] == FOLLOWUP_ANSWER
                [(second_path, second_token, second_body)] = seen[1:]
                assert second_path == "/api/v1/responses" and second_token == f"Bearer {KEY}"
                check_controls(second_body)
                assert second_body["input"] == [
                    {"role": "user", "content": PROMPT}, {"role": "assistant", "content": ANSWER},
                    {"role": "user", "content": FOLLOWUP},
                ]
        path, authorization, body = seen[0]
        assert path == "/api/v1/responses" and authorization == f"Bearer {KEY}"
        check_controls(body)
        assert body["input"] == [{"role": "user", "content": PROMPT}] and body["instructions"].strip()
        async with get_db_session() as db:
            call = (await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).one()
            assert call.id == round_id
            assert call.agent_id == agent_id and call.requester_user_id == owner_id and call.llm_id == model_id
            assert call.provider_code == "openrouter" and call.reasoning_effort == "low"
            assert call.fallback_profile_id is None and call.tool_calls == []
            assert PRIVATE not in str(call.usage)
            assert not call.reasoning and PRIVATE not in call.raw_response
            if reaches_receipt:
                assert call.id == saved.id and call.upstream_request_id == upstream_id
                assert call.status == "completed" and call.response_text == ANSWER
                assert (call.input_tokens, call.output_tokens, call.total_tokens) == (12, 3, 15)
                assert (call.cache_read_tokens, call.cache_write_tokens, call.reasoning_tokens) == (2, 1, 1)
                assert call.inference_cost == pytest.approx(expected_cost)
            else:
                assert call.status == "error" and not call.response_text and call.upstream_request_id is None
            if deliver:
                assert row.execution_result["cost"] == call.cost and row.execution_result["result"] == ANSWER
                assert row.execution_result["usage"]["cost_quality"] == "exact"
            else:
                assert row.delivery_state == "SKIPPED"
            assert await db.get(LLMProviderPermit, round_id) is None
    finally:
        release.set()
        await runner.cleanup()
