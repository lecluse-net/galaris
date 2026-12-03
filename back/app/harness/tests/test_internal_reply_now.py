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
from app.conversation import ConversationOutcome, ConversationTurn, control_round, controller, facade, scheduler
from app.conversation.checkpoint_journal import RoundCheckpointWriter, read_checkpoint_payload
from app.conversation.models import ConversationRound, ConversationRoundAttempt
from app.conversation.service import claim_next_round, complete_round
from app.harness import conversation as harness, rust_profile, rust_reply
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
from core.params import runtime_settings
from core.util import get_encryption_service
from tests.conftest import chat_completions_sse, responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("unsupported", [
    "dev", "other_harness", "other_platform", "other_provider", "editor", "desktop",
    "attachment", "checkpoint", "fallback", "other_chat_endpoint", "other_chat_effort", "inactive_chat_provider",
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
    direct_chat = unsupported in {"other_chat_endpoint", "other_chat_effort", "inactive_chat_provider"}
    provider_code = "anthropic-api" if direct_chat else "openrouter" if unsupported == "other_provider" else "openai-api"
    model = SimpleNamespace(id=1, llm_name="claude-sonnet-4-6" if direct_chat else "gpt-5.4", provider=SimpleNamespace(
        catalog_code=provider_code, is_active=unsupported != "inactive_chat_provider",
        base_url="https://gateway.example.test/v1" if unsupported == "other_chat_endpoint" else "https://api.anthropic.com/v1",
    ))
    monkeypatch.setattr(settings, "APP_ENV", "dev" if unsupported == "dev" else "prod")
    monkeypatch.setattr(rust_reply, "runtime_binary", lambda _feature: Path("/synthetic/runtime"))
    monkeypatch.setattr(rust_reply, "runtime_supports", lambda *_args: True)
    monkeypatch.setattr(rust_profile, "runtime_supports", lambda *_args: True)
    monkeypatch.setattr(rust_reply, "rust_turn_protocol", lambda *_args: "chat" if direct_chat else "responses")
    monkeypatch.setattr(rust_reply, "rust_openai_stateless", lambda _model: True)
    target = rust_profile.FallbackTarget(
        profile_id=1, model_id=2, model_code="unavailable", model_name="unavailable",
        provider_id=2, provider_url="https://gateway.example.test/v1", reasoning_effort=None,
    )
    monkeypatch.setattr(rust_reply.llm_service, "get_llm", AsyncMock(return_value=None))
    monkeypatch.setattr(rust_reply, "select_fallback", AsyncMock(
        return_value=(True, target if unsupported == "fallback" else None)))

    outcome = await rust_reply.try_rust_reply(
        turn, model, selected=False, legacy_internal=unsupported != "other_harness",
        has_media=unsupported == "attachment",
        reasoning_effort=("high" if unsupported == "other_chat_effort" else "none") if direct_chat else None, history=(),
        prompt=turn.objective, instructions="", context_metadata={}, preparation_cost=0, preparation_time=0,
    )

    assert outcome is None
    admit.assert_not_awaited()
    save.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("catalog,model_name,effort,receipt,backup", [
    *((catalog, model, effort, receipt, None) for catalog, model, effort in [
        ("openai-api", "gpt-5.4", None),
        ("mistral", "mistral-small-latest", None),
        ("anthropic-api", "claude-sonnet-4-6", "none"),
        ("gemini", "gemini-2.5-flash", "low"),
        ("deepseek", "deepseek-v4-pro", "none"),
        ("deepseek", "deepseek-v4-pro", "high"),
    ] for receipt in ("completed", "missing", "truncated")),
    *(pytest.param("openai-api", "gpt-5.4", None, receipt, ("openai-api", "gpt-5.2", None),
                   id=f"with-backup-responses-{receipt}")
      for receipt in ("completed", "fallback", "fallback_drift", "missing_backup", "truncated", "invalid", "budget")),
    *(pytest.param("mistral", "mistral-small-latest", None, receipt, ("anthropic-api", "claude-sonnet-4-6", "none"),
                   id=f"with-backup-chat-{receipt}")
      for receipt in ("completed", "fallback", "fallback_drift", "missing_backup", "truncated", "invalid", "budget")),
    *(pytest.param("mistral", "mistral-small-latest", None, receipt, ("openai-api", "gpt-5.4", None),
                   id=f"cross-protocol-{receipt}")
      for receipt in ("completed", "fallback", "fallback_drift", "missing_backup", "truncated", "ambiguous", "invalid", "budget")),
    *(pytest.param("openai-api", "gpt-5.4", None, receipt, ("anthropic-api", "claude-sonnet-4-6", "none"),
                   id=f"reverse-cross-protocol-{receipt}")
      for receipt in ("completed", "fallback", "fallback_drift", "missing_backup", "truncated", "ambiguous", "invalid", "budget")),
])
async def test_production_internal_reply_now_reuses_only_a_confirmed_stream(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, receipt, catalog, model_name, effort,
    backup,
):
    db = inference_db
    backup_used = receipt in {"fallback", "fallback_drift", "missing_backup"}
    cross_protocol = backup is not None and (catalog == "openai-api") != (backup[0] == "openai-api")
    failure_without_backup = {"truncated", "ambiguous", "invalid", "budget"}
    agent, owner, _ = await chat_scope(db)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
    if provider is None:
        provider = LLMProvider(name="Synthetic direct reply provider", catalog_code=catalog)
        db.add(provider)
    base_path = "/v1beta/openai" if catalog == "gemini" else "/v1"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}{base_path}"
    provider.api_key = get_encryption_service().encrypt("synthetic-internal-reply-key")
    provider.is_active = True
    llm = LLM(code=f"internal-reply-{uuid4()}", label="Synthetic direct reply", llm_name=model_name,
              provider=provider, cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Internal text reply", text_low_llm_id=llm.id, text_low_reasoning_effort=effort)
    db.add(profile)
    await db.flush()
    agent.agent_driver = "internal"
    agent.profile_id = profile.id
    agent.fallback_profile_id = None
    primary_id = llm.id
    backup_profile_id = backup_id = None
    if backup is not None:
        backup_catalog, backup_name, backup_effort = backup
        backup_provider = provider
        if backup_catalog != catalog:
            backup_provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == backup_catalog))
            if backup_provider is None:
                backup_provider = LLMProvider(name="Synthetic backup reply provider", catalog_code=backup_catalog)
                db.add(backup_provider)
            backup_provider.base_url = provider.base_url
            backup_provider.api_key = get_encryption_service().encrypt("synthetic-backup-reply-key")
            backup_provider.is_active = True
        backup_llm = LLM(code=f"reply-backup-{uuid4()}", label="Synthetic reply backup", llm_name=backup_name,
                         provider=backup_provider, cost_per_input_token=1, cost_per_output_token=2)
        db.add(backup_llm)
        await db.flush()
        backup_profile = LlmProfile(label="Synthetic secondary reply profile", text_low_llm_id=backup_llm.id,
                                    text_low_reasoning_effort=backup_effort)
        db.add(backup_profile)
        await db.flush()
        backup_profile_id, backup_id = backup_profile.id, backup_llm.id
        agent.fallback_profile_id = backup_profile_id
    agent_id, owner_id = agent.id, owner.id
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id

    monkeypatch.setattr(settings, "APP_ENV", "prod")
    if receipt == "budget":
        monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", 1)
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
        assert request.method == "GET", "The provider POST is owned by Rust."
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
        if receipt in {"completed", "fallback", "fallback_drift"} and not checkpointed.is_set():
            saved = await read_inference(key)
            assert saved.status == "completed" and len(saved.attempts) == 1
            inference_keys.append(key)
            checkpointed.set()
            await asyncio.Future()  # The worker never receives its committed result.
        return inferred

    monkeypatch.setattr(rust_reply, "relay_native_turn", observe_relay)
    if receipt in {"missing", "missing_backup"}:
        save = RoundCheckpointWriter.save

        async def hold_before_submission(writer, checkpoint):
            await save(writer, checkpoint)
            stored = checkpoint.data.get("rust_reply")
            if stored is not None and not checkpointed.is_set():
                if receipt == "missing_backup":
                    slot = stored["profile_slot"]
                    if not slot["failed_primary_id"]:
                        return
                    assert (await read_inference(UUID(slot["failed_primary_id"]))).status == "failed"
                    key = UUID(slot["id"])
                else:
                    key = UUID(stored["inference_id"])
                with pytest.raises(LookupError):
                    await read_inference(key)
                inference_keys.append(key)
                checkpointed.set()
                await asyncio.Future()

        monkeypatch.setattr(RoundCheckpointWriter, "save", hold_before_submission)

    requests = []
    question, answer = "Quelle couleur fictive proposez-vous ?", "Bleu comète."
    earlier_question, earlier_answer = "Quel motif fictif proposez-vous ?", "Un damier argenté."
    earlier_outputs = []
    reasoning = "Check the synthetic color privately." if catalog == "deepseek" and effort == "high" else ""

    def provider_path(code):
        return f"{base_path}/{'responses' if code == 'openai-api' else 'chat/completions'}"

    async def respond(request):
        body = await request.json()
        requests.append(body)
        on_backup = backup is not None and body["model"] == backup[1]
        active_catalog, active_name, _ = backup if on_backup else (catalog, model_name, effort)
        expected_key = ("synthetic-backup-reply-key" if active_catalog != catalog else "synthetic-internal-reply-key")
        assert request.headers.get("Authorization") == f"Bearer {expected_key}"
        assert body["stream"] is True and body["model"] == active_name and not body.get("tools")
        assert request.path == provider_path(active_catalog)
        if active_catalog != "openai-api":
            assert question in json.dumps(body["messages"], ensure_ascii=False)
            assert not {"previous_response_id", "store"} & body.keys()
            if active_catalog == "gemini":
                assert body["reasoning_effort"] == "low" and "thinking" not in body
            elif active_catalog == "deepseek":
                assert body["thinking"] == {"type": "enabled" if reasoning else "disabled"}
                if reasoning:
                    assert body["reasoning_effort"] == "high"
            else:
                assert "reasoning_effort" not in body and "thinking" not in body
        else:
            assert body["store"] is False
            assert not {"messages", "previous_response_id", "conversation"} & body.keys()
            assert question in json.dumps(body["input"], ensure_ascii=False)
        if cross_protocol:
            messages = body["input"] if active_catalog == "openai-api" else body["messages"]
            observed = []
            for entry in messages:
                # The public order survives the provider change even though
                # content and instructions use different wire representations.
                serialized = json.dumps(entry, ensure_ascii=False)
                observed.extend((entry["role"], phrase) for phrase in (earlier_question, earlier_answer, question)
                                if phrase in serialized)
            assert observed == [("user", earlier_question), ("assistant", earlier_answer), ("user", question)]
        if not on_backup and receipt == "ambiguous":
            assert request.transport is not None
            request.transport.close()
            return web.Response()
        if not on_backup and (backup_used or receipt in {"invalid", "budget"}):
            return web.json_response({"error": {"message": "Synthetic refusal"}},
                                     status=400 if receipt == "invalid" else 503)
        if active_catalog != "openai-api":
            wire = chat_completions_sse(active_name, text=answer, reasoning=reasoning, terminal=receipt != "truncated")
            return web.Response(text=wire, content_type="text/event-stream")
        completed = {
            "id": "synthetic-internal-reply", "object": "response", "created_at": 1,
            "model": body["model"], "status": "completed", "output": [{
                "id": "answer", "type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "annotations": [], "text": answer}],
            }],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }
        wire = responses_sse(completed)
        if receipt == "truncated":
            wire = "\n\n".join(wire.split("\n\n")[:4]) + "\n\n"
        return web.Response(text=wire, content_type="text/event-stream")

    async def start(round_id, name):
        async with get_db_session():
            claimed = await claim_next_round(name)
            assert claimed is not None and claimed.id == round_id and claimed.lease_token is not None
            lease = claimed.lease_token
        return lease, asyncio.create_task(scheduler._execute(round_id, lease))

    server = web.Application()
    server.router.add_post(provider_path(catalog), respond)
    if cross_protocol and backup is not None:
        server.router.add_post(provider_path(backup[0]), respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(25):
            if cross_protocol:
                async with get_db_session():
                    assert await native_facade.publish_internal_message(
                        user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=earlier_question,
                        release_request_transaction=True,
                    ) is not None
                async with get_db_session() as observe:
                    past = await claim_next_round("synthetic-reply-history")
                    assert past is not None and past.room_id == room_id and past.lease_token is not None
                    assert await complete_round(past.id, ConversationOutcome(text=earlier_answer),
                                                lease_token=past.lease_token) == "SUCCEEDED"
                    earlier_outputs = list(await observe.scalars(select(Message.id).where(
                        Message.messenger_room_id == room_id, Message.direction == "outbound")))
                    assert len(earlier_outputs) == 1
            async with get_db_session():
                assert await native_facade.publish_internal_message(
                    user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=question,
                    release_request_transaction=True,
                ) is not None
            async with get_db_session() as observe:
                initial = await observe.scalar(select(ConversationRound).where(
                    ConversationRound.room_id == room_id, ConversationRound.status == "FROZEN"))
                assert initial is not None and initial.driver_code == "internal"
                assert initial.attempt_count == 0 and not initial.response_only and not initial.encrypted_checkpoint
                round_id = initial.id
                await control_round(room_id, round_id, "respond", expected_attempt=0)
                assert initial.response_only and initial.status == "FROZEN" and initial.lease_token is None

            old_lease, work = await start(round_id, "synthetic-internal-reply-original")
            if receipt in failure_without_backup:
                await work
                async with get_db_session() as observe:
                    final = await observe.get(ConversationRound, round_id)
                    assert final.status != "SUCCEEDED" and final.last_error
                    assert final.driver_code == "internal" and final.attempt_count == 1
                    calls = (await observe.scalars(select(LLMCall).where(
                        LLMCall.conversation_round_id == round_id))).all()
                    [call] = calls
                    assert call.provider_code == catalog and call.status != "completed" and call.fallback_from_llm_id is None
                    assert not (await observe.scalars(select(Message).where(
                        Message.messenger_room_id == room_id, Message.direction == "outbound",
                        Message.id.not_in(earlier_outputs)))).first()
                assert relay_flags == [False] and len(requests) == 1
                sdk.assert_not_awaited()
                return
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
                assert plain["origin"]["driver_code"] == "internal"
                assert plain["protocol"] == ("responses" if catalog == "openai-api" else "chat")
                assert plain["round_attachments"] is None
                if backup is None:
                    assert plain["inference_id"] == str(key)
                    assert plain["profile_slot"] is None and plain["fallback"] is None
                else:
                    assert plain["fallback"]["model_id"] == backup_id and plain["fallback"]["profile_id"] == backup_profile_id
                    assert plain["fallback"]["protocol"] == (
                        ("responses" if backup[0] == "openai-api" else "chat") if cross_protocol else None)
                    assert plain["profile_slot"]["id"] == str(key)
                    assert plain["profile_slot"]["primary_spent"] is backup_used
                    if backup_used:
                        assert plain["profile_slot"]["failed_primary_id"] == plain["inference_id"]
                        assert plain["inference_id"] != str(key)
                    else:
                        assert plain["profile_slot"]["failed_primary_id"] is None
                        assert plain["inference_id"] == str(key)
                original_attempt = await observe.scalar(select(ConversationRoundAttempt).where(
                    ConversationRoundAttempt.round_id == round_id, ConversationRoundAttempt.lease_token == old_lease))
                assert original_attempt is not None and plain["origin"]["attempt_id"] == str(original_attempt.id)
                if receipt == "fallback_drift":
                    assert backup_profile_id is not None
                    changed_profile = await observe.get(LlmProfile, backup_profile_id)
                    changed_profile.text_low_llm_id = primary_id
                    await observe.commit()

            new_lease, work = await start(round_id, "synthetic-internal-reply-recovered")
            assert new_lease != old_lease
            await work
            async with get_db_session() as observe:
                final = await observe.get(ConversationRound, round_id)
                assert final.driver_code == "internal" and final.attempt_count == 2 and final.response_only
                outbound = (await observe.scalars(select(Message).where(
                    Message.messenger_room_id == room_id, Message.direction == "outbound",
                    Message.id.not_in(earlier_outputs)))).all()
                calls = (await observe.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
                if receipt in {"completed", "fallback", "missing_backup"}:
                    assert final.status == "SUCCEEDED" and final.execution_result["result"] == answer, final.last_error
                    assert final.execution_result["metadata"]["inference_backend"] == "rust_conversation_reply"
                    if not backup_used:
                        assert relay_flags == [False, True] and len(requests) == 1
                        [call] = calls
                        assert call.fallback_from_llm_id is None
                    else:
                        assert backup is not None
                        assert relay_flags == ([False, False] if receipt == "missing_backup" else [False, False, True])
                        assert [request["model"] for request in requests] == [model_name, backup[1]]
                        [failed] = [entry for entry in calls if entry.llm_id == primary_id]
                        [call] = [entry for entry in calls if entry.llm_id == backup_id]
                        assert failed.status != "completed" and failed.fallback_from_llm_id is None
                        assert call.fallback_from_llm_id == primary_id and call.fallback_profile_id == backup_profile_id
                        assert "503" in call.fallback_reason
                        assert final.execution_result["metadata"]["llm_call_ids"] == [str(failed.id), str(call.id)]
                        assert final.execution_result["cost"] == pytest.approx(failed.cost + call.cost)
                    assert call.status == "completed" and call.total_tokens == 15
                    expected_catalog, expected_model, _ = backup if backup_used else (catalog, model_name, effort)
                    assert call.provider_code == expected_catalog and call.effective_model == expected_model
                    if not backup_used:
                        assert final.execution_result["metadata"]["llm_call_ids"] == [str(call.id)]
                    assert [message.text for message in outbound] == [answer]
                    assert len([event for event in events
                                if event.round_id == round_id and event.kind == "finished" and event.success]) == 1
                    saved_attempt = (await read_inference(key)).request.embedded_origin.attempt_id
                    if receipt == "missing_backup":
                        replacement = await observe.scalar(select(ConversationRoundAttempt).where(
                            ConversationRoundAttempt.round_id == round_id, ConversationRoundAttempt.lease_token == new_lease))
                        assert replacement is not None and saved_attempt == replacement.id != original_attempt.id
                    else:
                        assert saved_attempt == original_attempt.id
                elif receipt == "fallback_drift":
                    assert final.status in {"FROZEN", "ERROR_RESOLVED"} and final.last_error
                    assert relay_flags == [False, False] and len(requests) == len(calls) == 2 and not outbound
                    assert (await read_inference(key)).status == "completed"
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
