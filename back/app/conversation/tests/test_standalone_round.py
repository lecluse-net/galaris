"""Exercise a durable internal Chat round in the packaged standalone runtime."""

import asyncio
import os
from contextlib import asynccontextmanager
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.chat.tests.test_native_facade import _scope
from app.conversation.models import ConversationRound, ConversationRoundMessage
from app.conversation.service import control_round
from app.llm import LlmProfile
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.models import Message
from app.messenger.service import handle_incoming
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.native_runtime import NATIVE_RUNTIME_BINARY
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401


@asynccontextmanager
async def _standalone(port, database, *, crash=False):
    address = f"127.0.0.1:{port}"
    process = await asyncio.create_subprocess_exec(
        str(NATIVE_RUNTIME_BINARY), "serve-native-http", "--conversation-scheduler", address,
        env={**os.environ, "POSTGRES_DB": database}, stderr=asyncio.subprocess.PIPE,
    )
    try:
        async with httpx.AsyncClient(base_url=f"http://{address}") as client:
            async with asyncio.timeout(8):
                while True:
                    if process.returncode is not None:
                        _, error = await process.communicate()
                        pytest.fail(error.decode())
                    try:
                        if (await client.get("/api/health/ready")).status_code == 200:
                            break
                    except httpx.ConnectError:
                        pass
                    await asyncio.sleep(.05)
            yield client
    finally:
        if process.returncode is None:
            if crash:
                process.kill()
            else:
                process.terminate()
        _, error = await asyncio.wait_for(process.communicate(), timeout=12)
        if error:
            print(error.decode())


async def _round(db, agent, owner, body):
    room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
    assert room is not None
    published = await native_facade.publish_internal_message(
        user_id=owner.id, room_id=room.id, client_message_id=uuid4(),
        text=body, language="en", release_request_transaction=True,
    )
    assert published is not None
    round_ = await db.scalar(select(ConversationRound).join(ConversationRoundMessage).where(
        ConversationRoundMessage.message_id == published.id, ConversationRoundMessage.role == "input",
    ))
    assert round_ is not None
    assert round_.status == "FROZEN" and round_.attempt_count == 0 and not round_.response_only
    return round_, published.external_id


@pytest.mark.asyncio
@pytest.mark.parametrize("lose_ack", [False, True])
async def test_standalone_round_has_one_physical_submission_and_only_committed_reply(
    inference_db, monkeypatch, unused_tcp_port_factory, responses_sse, lose_ack,
):
    db = inference_db
    agent, owner, member = await _scope(db)
    password = "Synthetic standalone room control 28"
    if not lose_ack:
        permissions = list(await db.scalars(select(Privilege).where(Privilege.code.in_(("CHAT_ACCESS", "CHAT_SEND")))))
        assert len(permissions) == 2
        role = Role(code=f"fixture-chat-respond-{uuid4().hex[:8]}", privileges=permissions)
        db.add(role)
        owner.hashed_password = member.hashed_password = encrypt_password(password)
        owner.email = owner.email.replace("@example.test", "@example.com")
        member.email = member.email.replace("@example.test", "@example.com")
        await db.flush()
        db.add_all([
            Assignment(user_id=owner.id, role_id=role.id, is_default=True),
            Assignment(user_id=member.id, role_id=role.id, is_default=True),
        ])
    provider_port = unused_tcp_port_factory()
    model_name = "gpt-4o-synthetic-round"
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic standalone round", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{provider_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-secret")
    provider.is_active = True
    blocker = None
    if not lose_ack:
        # Another legitimate call already holds the only provider permit.
        provider.max_concurrent_calls = 1
        blocker = LLMCall(provider_name=provider.name, started_at=datetime.now(timezone.utc))
        db.add(blocker)
        await db.flush()
        db.add(LLMProviderPermit(call_id=blocker.id, provider_id=provider.id, priority=1,
                                 expires_at=datetime.now(timezone.utc) + timedelta(minutes=1)))
    model = LLM(provider=provider, llm_name=model_name, code="standalone-round",
                label="Synthetic standalone round", cost_per_input_token=1, cost_per_output_token=2)
    db.add(model)
    await db.flush()
    profile = LlmProfile(label="Synthetic standalone round", text_low_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    signal = Signal("synthetic-standalone-round")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    request_text = "Give a short answer about a striped kite."
    reply_text = "A striped kite is easy to spot."
    round_, anchor = await _round(db, agent, owner, request_text)
    ordinary, _ = await _round(db, agent, owner, "This ordinary Chat turn still uses the full controller.")
    if lose_ack:
        # A round explicitly prepared by the existing Python controller is
        # also picked up by the same native worker after an upgrade.
        await control_round(round_.room_id, round_.id, "respond", expected_attempt=0)
        await db.refresh(round_)
        assert (round_.status, round_.response_only) == ("FROZEN", True)
    database = await db.scalar(text("SELECT current_database()"))

    posted = asyncio.Event()
    release = asyncio.Event()
    requests = []

    async def responses(request):
        requests.append(await request.json())
        posted.set()
        await release.wait()
        return web.Response(content_type="text/event-stream", text=responses_sse({
            "id": "resp-synthetic-chat", "object": "response", "status": "completed", "model": model_name,
            "output": [{"id": "synthetic-chat-message", "type": "message", "role": "assistant",
                        "status": "completed", "content": [{"type": "output_text", "text": reply_text}]}],
            "usage": {"input_tokens": 9, "output_tokens": 6, "total_tokens": 15},
        }))

    async def replies():
        return list(await db.scalars(select(Message).where(
            Message.messenger_room_id == round_.room_id, Message.direction == "outbound",
        )))

    async def wait_round(expected):
        async with asyncio.timeout(10):
            while True:
                await db.refresh(round_)
                if round_.status == expected:
                    return
                if round_.status in {"SUCCEEDED", "ERROR_RESOLVED"}:
                    pytest.fail(f"Unexpected terminal status {round_.status}: {round_.last_error}")
                await asyncio.sleep(.05)

    app = web.Application()
    app.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(app, shutdown_timeout=.5)
    await runner.setup()
    await web.TCPSite(runner, "127.0.0.1", provider_port).start()
    try:
        async with _standalone(unused_tcp_port_factory(), database, crash=lose_ack) as native:
            if not lose_ack:
                path = f"/api/chat/rooms/{round_.room_id}/activity/{round_.id}/control"

                async def login(email):
                    native.cookies.clear()
                    result = await native.post("/api/auth/login-json", json={"email": email, "password": password})
                    assert result.status_code == 200, result.text
                    return {"Authorization": f"Bearer {result.json()['access_token']}"}

                member_token = await login(member.email)
                owner_token = await login(owner.email)
                body = {"action": "respond", "expected_attempt": 0}
                denied = await native.post(path, headers=member_token, json=body)
                assert denied.status_code == 403
                stale = await native.post(path, headers=owner_token, json={**body, "expected_attempt": 1})
                assert stale.status_code == 409
                assert requests == []
                accepted = await native.post(path, headers=owner_token, json=body)
                assert accepted.status_code == 200, accepted.text
                assert accepted.json() == {"round_id": str(round_.id), "status": "FROZEN", "control_action": None}
                await wait_round("CLAIMED")
                with pytest.raises(TimeoutError):
                    await asyncio.wait_for(posted.wait(), timeout=.5)
                assert round_.attempt_count == 1 and await db.get(LLMCall, round_.id) is None
                assert blocker is not None
                permit = await db.get(LLMProviderPermit, blocker.id)
                assert permit is not None
                await db.delete(permit)
                await db.commit()
            await asyncio.wait_for(posted.wait(), timeout=8)
            assert len(requests) == 1
            body = requests[0]
            assert body["model"] == model_name and body["stream"] is True and body["store"] is False
            assert not body.get("tools") and not body.get("tool_choice")
            assert body["input"][-1] == {"role": "user", "content": request_text}
            assert await replies() == []
            call = await db.get(LLMCall, round_.id, populate_existing=True)
            assert call is not None and call.status == "running"
            assert call.conversation_round_id == round_.id and call.requester_user_id == owner.id
            if not lose_ack:
                # Freeze just the presentation transaction after the provider's durable
                # settlement can commit. No chat reply may escape before that commit.
                async with get_db_session() as holder:
                    await holder.execute(text("SELECT id FROM public.conversation_rounds WHERE id=:id FOR NO KEY UPDATE"),
                                         {"id": round_.id})
                    release.set()
                    async with asyncio.timeout(6):
                        while True:
                            await db.refresh(call)
                            if call.status == "completed":
                                break
                            await asyncio.sleep(.05)
                    assert call.upstream_request_id == "resp-synthetic-chat" and await replies() == []
                    page = await native.get(f"/api/chat/rooms/{round_.room_id}/messages", headers=owner_token)
                    assert page.status_code == 200 and reply_text not in page.text, page.text
                await wait_round("SUCCEEDED")
                page = await native.get(f"/api/chat/rooms/{round_.room_id}/messages", headers=owner_token)
                assert page.status_code == 200, page.text
                assert [item["text"] for item in page.json()["items"] if item["direction"] == "outbound"] == [reply_text]
        if lose_ack:
            # Simulate the passage of the lease deadline after process death. The
            # mock received a request, but the worker never saw the terminal ACK.
            await db.execute(text("UPDATE public.conversation_rounds SET lease_expires_at = now() - interval '1 second' "
                                  "WHERE id=:id"), {"id": round_.id})
            await db.commit()
            release.set()
        async with _standalone(unused_tcp_port_factory(), database):
            await wait_round("ERROR_RESOLVED" if lose_ack else "SUCCEEDED")
            await asyncio.sleep(.7)
            assert len(requests) == 1
            await db.refresh(call)
            assert round_.attempt_count == 1
            assert await db.get(LLMProviderPermit, round_.id) is None
            assert len((await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_.id))).all()) == 1
            if lose_ack:
                assert call.status == "error" and call.upstream_request_id is None
                assert round_.delivery_state == "SKIPPED" and await replies() == []
            else:
                [outbound] = await replies()
                assert outbound.text == reply_text and outbound.reply_to == anchor
                assert outbound.metadata_["conversation_round_id"] == str(round_.id)
                assert "conversation_output_pending" not in outbound.metadata_
                result = round_.execution_result
                assert result["schema_version"] == "galaris.execution-result/v1"
                assert result["success"] is True and result["result"] == reply_text
                assert result["messages"] == [{"type": "text", "content": reply_text}]
                assert result["metadata"]["run_id"] == str(round_.id)
                assert result["prompt"] == request_text and result["tools_used"] == []
                assert round_.delivery_state == "DELIVERED"
            await db.refresh(ordinary)
            assert ordinary.status == "FROZEN" and ordinary.attempt_count == 0
    finally:
        release.set()
        await runner.cleanup()
