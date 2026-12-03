"""Exercise the actual Chat control on an unchanged internal text driver."""

import asyncio
import json
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import httpx
import httpx2
import pytest
from aiohttp import web
from sqlalchemy import select

from app.chat.tests.test_native_facade import _scope as chat_scope
from app.agent import AgentRunCheckpoint
from app.conversation import ConversationTurn, control_round, controller, facade, scheduler
from app.conversation.checkpoint_journal import RoundCheckpointWriter, read_checkpoint_payload
from app.conversation.models import ConversationRound, ConversationRoundAttempt
from app.conversation.service import claim_next_round
from app.harness import conversation as harness, rust_reply
from app.llm import LlmProfile
from app.llm.facade import read_inference
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.models import Message
from app.messenger.service import handle_incoming
from core import settings
from core.database import get_db_session
from core.util import get_encryption_service
from tests.conftest import responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("unsupported", [
    "dev", "other_harness", "other_platform", "other_provider", "editor", "desktop",
    "attachment", "checkpoint", "fallback",
])
async def test_production_internal_reply_now_keeps_other_admissions(unsupported, monkeypatch):
    admit, save = AsyncMock(), AsyncMock()
    round_id = uuid4()
    turn = ConversationTurn(
        room_id=uuid4(), round_id=round_id, agent_id=700, language="en", objective="Suggest a fictional color.",
        messages=(), force_response=True, save_checkpoint=save, admit_inference=admit,
        messaging_context={"platform": "external" if unsupported == "other_platform" else "internal"},
        editor_tool_surface="document" if unsupported == "editor" else None,
        desktop_screen_session=uuid4() if unsupported == "desktop" else None,
        resume_checkpoint=AgentRunCheckpoint("internal", str(round_id), "running", data={"version": 5})
                          if unsupported == "checkpoint" else None,
    )
    model = SimpleNamespace(id=1, provider=SimpleNamespace(
        catalog_code="openrouter" if unsupported == "other_provider" else "openai-api",
    ))
    monkeypatch.setattr(settings, "APP_ENV", "dev" if unsupported == "dev" else "prod")
    monkeypatch.setattr(rust_reply, "runtime_binary", lambda _feature: Path("/synthetic/runtime"))
    monkeypatch.setattr(rust_reply, "runtime_supports", lambda *_args: True)
    monkeypatch.setattr(rust_reply, "rust_turn_protocol", lambda *_args: "responses")
    monkeypatch.setattr(rust_reply, "rust_openai_stateless", lambda _model: True)
    monkeypatch.setattr(rust_reply, "select_fallback", AsyncMock(
        return_value=(True, object() if unsupported == "fallback" else None)))

    outcome = await rust_reply.try_rust_reply(
        turn, model, selected=False, legacy_internal=unsupported != "other_harness",
        has_media=unsupported == "attachment", reasoning_effort=None, history=(),
        prompt=turn.objective, instructions="", context_metadata={}, preparation_cost=0, preparation_time=0,
    )

    assert outcome is None
    admit.assert_not_awaited()
    save.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("receipt", ["completed", "missing"])
async def test_production_internal_reply_now_reuses_only_a_confirmed_stream(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, receipt,
):
    db = inference_db
    agent, owner, _ = await chat_scope(db)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic direct reply provider", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-internal-reply-key")
    provider.is_active = True
    llm = LLM(code=f"internal-reply-{uuid4()}", label="Synthetic direct reply", llm_name="gpt-5.4",
              provider=provider, cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Internal text reply", text_low_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    agent.agent_driver = "internal"
    agent.profile_id = profile.id
    agent.fallback_profile_id = None
    agent_id, owner_id = agent.id, owner.id
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id

    monkeypatch.setattr(settings, "APP_ENV", "prod")
    signal = Signal("synthetic-internal-reply")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    sdk = AsyncMock(side_effect=AssertionError("The internal Reply Now must not launch the SDK."))
    monkeypatch.setattr(harness, "create_agent", sdk)
    monkeypatch.setattr(harness, "dispatch_conversation", AsyncMock(
        side_effect=AssertionError("Reply Now may not redispatch the user request.")))
    monkeypatch.setattr(harness, "build_conversation_toolset", AsyncMock(
        side_effect=AssertionError("Reply Now may not mount tools.")))

    async def forbid_host_post(_transport, request):
        assert request.method == "GET", "The Responses POST is owned by Rust."
        return httpx.Response(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", forbid_host_post)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", forbid_host_post)
    events = []

    async def publish(room, event):
        assert room == room_id
        events.append(event)

    monkeypatch.setattr(facade, "publish_runtime_event", publish)
    checkpointed = asyncio.Event()
    inference_keys = []
    relay_flags = []
    relay = rust_reply.relay_native_turn

    async def observe_relay(*args, **kwargs):
        relay_flags.append(kwargs["replay"])
        key = kwargs["inference_id"]
        inferred = await relay(*args, **kwargs)
        if receipt == "completed" and not checkpointed.is_set():
            saved = await read_inference(key)
            assert saved.status == "completed" and len(saved.attempts) == 1
            inference_keys.append(key)
            checkpointed.set()
            await asyncio.Future()  # The worker never receives its committed result.
        return inferred

    monkeypatch.setattr(rust_reply, "relay_native_turn", observe_relay)
    if receipt == "missing":
        save = RoundCheckpointWriter.save

        async def hold_before_submission(writer, checkpoint):
            await save(writer, checkpoint)
            stored = checkpoint.data.get("rust_reply")
            if stored is not None and not checkpointed.is_set():
                key = UUID(stored["inference_id"])
                with pytest.raises(LookupError):
                    await read_inference(key)
                inference_keys.append(key)
                checkpointed.set()
                await asyncio.Future()

        monkeypatch.setattr(RoundCheckpointWriter, "save", hold_before_submission)

    requests = []
    question, answer = "Quelle couleur fictive proposez-vous ?", "Bleu comète."

    async def respond(request):
        body = await request.json()
        requests.append(body)
        assert request.headers.get("Authorization") == "Bearer synthetic-internal-reply-key"
        assert body["stream"] is True and body["store"] is False
        assert not body.get("tools") and question in json.dumps(body["input"], ensure_ascii=False)
        completed = {
            "id": "synthetic-internal-reply", "object": "response", "created_at": 1,
            "model": body["model"], "status": "completed", "output": [{
                "id": "answer", "type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "annotations": [], "text": answer}],
            }],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }
        return web.Response(text=responses_sse(completed), content_type="text/event-stream")

    async def start(round_id, name):
        async with get_db_session():
            claimed = await claim_next_round(name)
            assert claimed is not None and claimed.id == round_id and claimed.lease_token is not None
            lease = claimed.lease_token
        return lease, asyncio.create_task(scheduler._execute(round_id, lease))

    server = web.Application()
    server.router.add_post("/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(25):
            async with get_db_session():
                assert await native_facade.publish_internal_message(
                    user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=question,
                    release_request_transaction=True,
                ) is not None
            async with get_db_session() as observe:
                initial = await observe.scalar(select(ConversationRound).where(ConversationRound.room_id == room_id))
                assert initial is not None and initial.driver_code == "internal"
                assert initial.attempt_count == 0 and not initial.response_only and not initial.encrypted_checkpoint
                round_id = initial.id
                await control_round(room_id, round_id, "respond", expected_attempt=0)
                assert initial.response_only and initial.status == "FROZEN" and initial.lease_token is None

            old_lease, work = await start(round_id, "synthetic-internal-reply-original")
            waiting = asyncio.create_task(checkpointed.wait())
            try:
                await asyncio.wait({waiting, work}, return_when=asyncio.FIRST_COMPLETED)
                if not checkpointed.is_set():
                    async with get_db_session() as observe:
                        stopped = await observe.get(ConversationRound, round_id)
                        pytest.fail(f"Internal Reply Now stopped before a native checkpoint: {stopped.last_error}")
            finally:
                waiting.cancel()
                await asyncio.gather(waiting, return_exceptions=True)
            assert not work.done()
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
            assert work.cancelled()
            [key] = inference_keys
            async with get_db_session() as observe:
                stopped = await observe.get(ConversationRound, round_id)
                assert stopped.status == "FROZEN" and stopped.lease_token is None and stopped.response_only
                checkpoint = await asyncio.to_thread(read_checkpoint_payload, stopped.encrypted_checkpoint)
                plain = checkpoint["data"]["rust_reply"]
                assert checkpoint["driver_code"] == stopped.driver_code == "internal"
                assert plain["inference_id"] == str(key) and plain["origin"]["driver_code"] == "internal"
                assert plain["profile_slot"] is None and plain["round_attachments"] is None
                original_attempt = await observe.scalar(select(ConversationRoundAttempt).where(
                    ConversationRoundAttempt.round_id == round_id, ConversationRoundAttempt.lease_token == old_lease))
                assert original_attempt is not None and plain["origin"]["attempt_id"] == str(original_attempt.id)

            new_lease, work = await start(round_id, "synthetic-internal-reply-recovered")
            assert new_lease != old_lease
            await work
            async with get_db_session() as observe:
                final = await observe.get(ConversationRound, round_id)
                assert final.driver_code == "internal" and final.attempt_count == 2 and final.response_only
                outbound = (await observe.scalars(select(Message).where(
                    Message.messenger_room_id == room_id, Message.direction == "outbound"))).all()
                calls = (await observe.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
                if receipt == "completed":
                    assert final.status == "SUCCEEDED" and final.execution_result["result"] == answer, final.last_error
                    assert final.execution_result["metadata"]["inference_backend"] == "rust_conversation_reply"
                    assert relay_flags == [False, True] and len(requests) == 1
                    [call] = calls
                    assert call.status == "completed" and call.total_tokens == 15
                    assert final.execution_result["metadata"]["llm_call_ids"] == [str(call.id)]
                    assert [message.text for message in outbound] == [answer]
                    assert len([event for event in events if event.kind == "finished" and event.success]) == 1
                    assert (await read_inference(key)).request.embedded_origin.attempt_id == original_attempt.id
                else:
                    assert final.status in {"FROZEN", "ERROR_RESOLVED"} and final.last_error
                    assert relay_flags == [True] and not requests and not calls and not outbound
                    with pytest.raises(LookupError):
                        await read_inference(key)
            sdk.assert_not_awaited()
    finally:
        if work is not None and not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
