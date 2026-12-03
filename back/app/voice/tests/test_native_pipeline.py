"""Qualify a real voice turn against synthetic STT, model and TTS endpoints."""

import asyncio
import builtins
import io
import json
import os
import sys
from pathlib import Path
from uuid import uuid4

import av
import pytest
from aiohttp import web
from fastmcp.server.providers.proxy import ProxyTool
from sqlalchemy import select
from sse_starlette.sse import AppStatus

from app.agent import conversation_driver_for_agent
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import ConversationRound, ConversationRoundAttempt, ConversationRoundMessage
from app.conversation import controller, scheduler
from app.conversation.checkpoint_journal import RoundCheckpointWriter, read_checkpoint_payload
from app.conversation.service import claim_next_round
from app.harness import conversation as harness, rust_tool_turn
from app.harness.contracts import RUST_HARNESS_CODE
from app.harness.tests.test_rust_external_reads import remote_service
from app.llm import LLMCallPurpose, LlmProfile
from app.llm.models import LLMCall, LLMInference, LLMInferenceAttempt
from app.llm.provider_models import LLM, LLMProvider
from app.memory import acquisition_service
from app.memory.models import MemoryItem
from app.messenger import Message, create_internal_room
from app.services import ServiceModel, mcp_loader, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from app.voice import conversation_service
from app.voice.audio import FRAME_BYTES
from app.voice.engine import AgentVoiceEngine
from app.voice.tests.test_engine import _Transport
from app.voice.turn_detection import SpeechUtterance
from core.database import get_db_session
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


chat_completions_sse = inference_fixtures.chat_completions_sse


def _speech_mp3(pcm: bytes) -> bytes:
    buffer = io.BytesIO()
    frame = av.AudioFrame(format="s16", layout="mono", samples=len(pcm) // 2)
    frame.planes[0].update(pcm)
    frame.sample_rate = 48_000
    with av.open(buffer, mode="w", format="mp3") as dst:
        stream = dst.add_stream("libmp3lame", rate=48_000)
        for packet in stream.encode(frame) + stream.encode(None):
            dst.mux(packet)
    return buffer.getvalue()


@pytest.mark.asyncio
@pytest.mark.parametrize(("approval", "configured_driver", "external_catalog"), [
    pytest.param("none", RUST_HARNESS_CODE, None, id="rust-live"),
    pytest.param("none", "internal", None, id="internal-live"),
    pytest.param("none", "claude_embedded", None, id="claude-task-native-voice"),
    pytest.param("accept", "internal", None, id="internal-approval"),
    pytest.param("none", "internal", "read", id="external-live"),
    pytest.param("recover", "internal", "read", id="external-recovery"),
    pytest.param("recover", "internal", "revoked", id="external-revoked-during-recovery"),
    pytest.param("none", "internal", "sse-read", id="sse-live"),
    pytest.param("recover", "internal", "sse-read", id="sse-recovery"),
    pytest.param("recover", "internal", "sse-revoked", id="sse-revoked-during-recovery"),
    pytest.param("none", "internal", "sse-mixed", id="sse-read-write-compatibility"),
    pytest.param("none", "internal", "stdio-read", id="stdio-live"),
    pytest.param("accept", "internal", "stdio-read", id="stdio-recovery"),
    pytest.param("accept", "internal", "stdio-revoked", id="stdio-revoked-during-recovery"),
    pytest.param("accept", "internal", "stdio-ask-read", id="stdio-ask-approved-once"),
    pytest.param("deny", "internal", "stdio-ask-read", id="stdio-ask-denied"),
    pytest.param("accept", "internal", "stdio-ask-revoked", id="stdio-ask-revoked-after-approval"),
    pytest.param("recover", "internal", "stdio-ask-read", id="stdio-ask-consumed-at-recovery"),
    pytest.param("none", "internal", "stdio-unknown", id="stdio-unknown-compatibility"),
    pytest.param("none", "internal", "write", id="external-write-compatibility"),
    pytest.param("none", "internal", "unknown", id="external-unknown-compatibility"),
    pytest.param("none", "internal", "legacy", id="external-legacy-compatibility"),
    pytest.param("deny", RUST_HARNESS_CODE, None, id="rust-denial"),
    pytest.param("recover", "internal", None, id="internal-recovery"),
])
async def test_leased_voice_turn_uses_native_inference_without_the_sdk(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, approval, configured_driver, external_catalog, tmp_path,
):
    if external_catalog is None:
        await _exercise_native_voice_turn(
            inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, approval, configured_driver, None, None, None,
        )
        return
    if external_catalog.startswith("stdio-"):
        trace = tmp_path / "voice-stdio-calls"
        await _exercise_native_voice_turn(
            inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, approval, configured_driver,
            external_catalog.removeprefix("stdio-"), None, "stdio", trace,
        )
        return
    monkeypatch.setattr(AppStatus, "should_exit", False)
    for key in tuple(os.environ):
        if key.lower() in {"http_proxy", "https_proxy", "all_proxy", "ssl_cert_file", "ssl_cert_dir"}:
            monkeypatch.delenv(key)
    transport = "sse" if external_catalog.startswith("sse-") else "http"
    catalog = external_catalog.removeprefix("sse-")
    async with remote_service(transport, legacy=catalog == "legacy") as remote:
        await _exercise_native_voice_turn(
            inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, approval, configured_driver,
            catalog, remote, transport,
        )


@pytest.mark.asyncio
@pytest.mark.parametrize("approval", ["none", "deny", "recover", "secondary"])
async def test_configured_voice_chat_gateway_keeps_the_governed_turn(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, approval,
):
    await _exercise_native_voice_turn(
        inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, approval, "internal",
        None, None, None, configured_gateway=True,
    )


async def _exercise_native_voice_turn(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, approval, configured_driver,
    external_catalog, remote, transport, stdio_trace=None, *, configured_gateway=False,
):
    db = inference_db
    agent, owner, _ = await _scope(db)
    await grant_privileges(db, owner.id, "PERMISSION_DECIDE")
    await sync_integrated_service_connections(agent.id)
    connections = dict((await db.execute(select(ServiceModel.code, Connection.id).join(
        Connection, Connection.service_id == ServiceModel.id,
    ).where(Connection.agent_id == agent.id))).all())
    if "process" in connections:
        await set_connection_function_state(connections["process"], "process_start_conversation", "disabled", commit=False)
    await set_connection_function_state(connections["memory"], "memory_remember", "ask", commit=False)

    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "deepseek"))
    if provider is None:
        provider = LLMProvider(name="Synthetic conversation provider", catalog_code="deepseek")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    suffix = uuid4().hex[:8]
    chat_path = "/configured" if configured_gateway else "/v1"
    chat_model = "custom-voice-dialogue" if configured_gateway else "deepseek-chat"
    chat_provider = provider
    if configured_gateway:
        chat_provider = LLMProvider(
            name=f"Synthetic private voice gateway {suffix}", provider_type="openai_compatible",
            base_url=f"http://127.0.0.1:{unused_tcp_port}{chat_path}",
            api_key=get_encryption_service().encrypt("synthetic-gateway-key"), is_active=True,
        )
    llm = LLM(code=f"voice-llm-{suffix}", label="Synthetic dialogue", llm_name=chat_model, provider=chat_provider)
    stt = LLM(code=f"voice-stt-{suffix}", label="Synthetic transcription", llm_name="synthetic-stt",
              primary_capability="transcription", service_capabilities=["transcription"], provider=provider)
    tts = LLM(code=f"voice-tts-{suffix}", label="Synthetic synthesis", llm_name="synthetic-tts",
              primary_capability="speech", service_capabilities=["speech"], provider=provider)
    db.add_all([llm, stt, tts])
    await db.flush()
    profile = LlmProfile(label="Synthetic voice profile", text_low_llm_id=llm.id, transcription_llm_id=stt.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    agent.agent_driver = configured_driver
    agent.voice = f"tts:{tts.id}"
    if approval == "secondary":
        secondary_provider = LLMProvider(name=f"Synthetic unsupported secondary {suffix}", provider_type="ollama",
                                         base_url=f"http://127.0.0.1:{unused_tcp_port}/unsupported", is_active=True)
        secondary_model = LLM(code=f"voice-secondary-{suffix}", label="Synthetic secondary",
                              llm_name="synthetic-local-model", provider=secondary_provider)
        db.add(secondary_model)
        await db.flush()
        secondary_profile = LlmProfile(label="Synthetic secondary voice profile", text_low_llm_id=secondary_model.id)
        db.add(secondary_profile)
        await db.flush()
        agent.fallback_profile_id = secondary_profile.id
    agent_id, owner_id = agent.id, owner.id
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    room_id, room_external_id, connection_id = room.id, room.external_id, room.connection_id
    session = await conversation_service.start_session(
        agent_id=agent_id, connection_id=connection_id, transport_kind="internal",
        room_id=room_external_id, language="en", conversation_room_id=room_id,
    )
    await db.commit()
    session_id = session.id
    if approval == "secondary":
        legacy = await conversation_service.start_turn(
            session_id=session_id, transcript="Use the configured synthetic conversation profile.", run_id=uuid4(),
        )
        assert legacy.driver_code == "internal" and legacy.lease_token is None
        assert await db.scalar(select(LLMCall.id).where(LLMCall.conversation_round_id == legacy.id)) is None
        return

    tool_name = "memory_remember"
    external_read = external_catalog in {"read", "revoked", "ask-read", "ask-revoked"}
    revoke_read = external_catalog in {"revoked", "ask-revoked"}
    is_stdio = stdio_trace is not None
    stdio_once = is_stdio and external_catalog in {"ask-read", "ask-revoked"}
    stdio_approval = is_stdio and approval != "none" and not stdio_once
    spent_approval = stdio_once and approval == "recover"
    item_code = "SYN-42" if is_stdio else "TEST-42"
    read_receipt = "Synthetic label" if is_stdio else {"code": item_code, "value": "Synthetic result"}

    def remote_calls():
        if stdio_trace is not None:
            return [item_code for line in stdio_trace.read_text().splitlines() if line == "lookup"] if stdio_trace.exists() else []
        return remote[2] if remote is not None else []

    if remote is not None or is_stdio:
        service_code = f"voice-inventory-{suffix}"
        selected = {"write": ["mutate"], "unknown": ["missing"], "mixed": ["lookup", "mutate"]}.get(external_catalog, ["lookup"])
        if is_stdio:
            fake = Path(__file__).parents[2] / "services/tests/stdio_fixture.py"
            config = {"type": "stdio", "command": sys.executable, "args": [str(fake), str(stdio_trace), "enabled"],
                      "env": {"MCP_FIXTURE_VALUE": "synthetic configured"}}
        else:
            config = {"type": transport, "url": remote[0], "headers": {"Authorization": "Bearer synthetic-mcp-key"}}
        integration = ServiceModel(
            code=service_code, label="Synthetic voice inventory",
            mcp_config=config,
            conversation_tools={"external": selected},
        )
        db.add(integration)
        await db.flush()
        link = Connection(service_id=integration.id, agent_id=agent_id, active=True)
        db.add(link)
        await db.flush()
        for name in selected:
            ask = stdio_once or (not is_stdio and approval != "none")
            await set_connection_function_state(link.id, name, "ask" if ask else "enabled", commit=False)
        await db.commit()
        if not external_read:
            legacy = await conversation_service.start_turn(
                session_id=session_id, transcript="Use the configured synthetic extension.", run_id=uuid4(),
            )
            assert legacy.driver_code == "internal" and legacy.lease_token is None and not remote_calls()
            link.active = False
            await db.commit()
            assert await conversation_driver_for_agent(agent_id, voice=True) == RUST_HARNESS_CODE
            assert await conversation_driver_for_agent(agent_id) == "internal"
            await db.refresh(legacy)
            assert legacy.driver_code == "internal" and legacy.lease_token is None
            return
        tool_name = f"{service_code}_lookup"
        sdk_tool_call = ProxyTool.run

        async def call_with_sdk(proxy, arguments, context=None):
            if proxy.name == "lookup" and mcp_loader.dispatch_connection.get() is not None:
                pytest.fail("The governed Voice read used the compatibility MCP tools/call.")
            return await sdk_tool_call(proxy, arguments, context)

        monkeypatch.setattr(ProxyTool, "run", call_with_sdk)

    audio = b"\x00\x18\x00\xe8" * (FRAME_BYTES // 4) * 15
    speech = _speech_mp3(audio)
    utterance = SpeechUtterance(pcm=audio, duration_s=0.3, voiced_s=0.3, reason="silence")
    requires_approval = approval != "none"
    approved = approval in {"accept", "recover"}
    governed_tool = requires_approval or external_read
    transcript = (f"Look up inventory code {item_code}." if external_read else
                  "Remember that my synthetic report format is PDF." if requires_approval else "What is the synthetic answer?")
    answer = "The synthetic answer is ready."
    if approval == "deny":
        answer = "I did not read the synthetic inventory." if external_read else "I did not save the synthetic preference."
    requests, transcriptions, spoken, receipts = [], [], [], []
    acquisitions = []
    import_attempts = []
    original_import = builtins.__import__
    original_acquire = acquisition_service.acquire_memory

    async def observe_acquisition(data, *args, **kwargs):
        if data.agent_id == agent_id and data.title == "Synthetic voice preference":
            acquisitions.append(data.source_ref)
        return await original_acquire(data, *args, **kwargs)

    monkeypatch.setattr(acquisition_service, "acquire_memory", observe_acquisition)

    def forbid_sdk(name, *args, **kwargs):
        if name == "pydantic_ai" or name.startswith("pydantic_ai."):
            import_attempts.append(name)
            raise ImportError("Voice must not load Pydantic AI on this route.")
        return original_import(name, *args, **kwargs)

    async def transcribe(request):
        parts = {}
        reader = await request.multipart()
        while (part := await reader.next()) is not None:
            parts[part.name] = bytes(await part.read())
        assert parts["model"] == b"synthetic-stt" and parts["language"] == b"en"
        assert parts["file"].startswith(b"RIFF") and parts["file"].endswith(audio)
        transcriptions.append(parts)
        return web.json_response({"text": transcript})

    async def respond(request):
        body = await request.json()
        requests.append(body)
        assert body["model"] == chat_model and body["stream"] is True and transcript in json.dumps(body)
        if configured_gateway:
            assert request.headers["Authorization"] == "Bearer synthetic-gateway-key"
        memory_args = json.dumps({
            "fact": {"predicate": "voice_report_format", "value": "pdf"}, "title": "Synthetic voice preference",
        })
        if governed_tool and len(requests) == 1:
            names = {tool["function"]["name"] for tool in body["tools"]}
            assert tool_name in names
            if external_read:
                assert f"{service_code}_mutate" not in names and f"{service_code}_unselected" not in names
            arguments = json.dumps({"code": item_code}) if external_read else memory_args
            body_text = chat_completions_sse(body["model"], tool=(tool_name, "voice-tool", arguments))
        elif stdio_approval and len(requests) == 2:
            [read] = [item for item in body["messages"] if item.get("role") == "tool"]
            assert read["tool_call_id"] == "voice-tool" and json.loads(read["content"]) == read_receipt
            receipts.append(json.loads(read["content"]))
            body_text = chat_completions_sse(body["model"], tool=("memory_remember", "voice-memory", memory_args))
        else:
            if governed_tool:
                expected_id = "voice-memory" if stdio_approval else "voice-tool"
                [receipt] = [item for item in body["messages"] if item.get("role") == "tool"
                             and item.get("tool_call_id") == expected_id]
                receipts.append(json.loads(receipt["content"]))
            body_text = chat_completions_sse(body["model"], text=answer)
        return web.Response(text=body_text, content_type="text/event-stream")

    async def synthesize(request):
        body = await request.json()
        assert body["model"] == "synthetic-tts" and body["response_format"] == "mp3"
        spoken.append(body["input"])
        return web.Response(body=speech, content_type="audio/mpeg")

    app = web.Application()
    app.router.add_post("/v1/audio/transcriptions", transcribe)
    app.router.add_post(f"{chat_path}/chat/completions", respond)
    app.router.add_post("/v1/audio/speech", synthesize)
    runner = web.AppRunner(app, handler_cancellation=True)
    after_effect, after_provider = asyncio.Event(), asyncio.Event()
    if approval == "recover":
        original_save = RoundCheckpointWriter.save
        original_relay = rust_tool_turn.relay_native_turn

        async def hold_after_effect(self, checkpoint):
            await original_save(self, checkpoint)
            if not after_effect.is_set() and any(
                effect["tool_name"] == tool_name and effect["status"] == "completed"
                for effect in checkpoint.data.get("effects", [])
            ):
                after_effect.set()
                await asyncio.Future()

        async def hold_after_provider(*args, **kwargs):
            result = await original_relay(*args, **kwargs)
            if not kwargs["replay"] and len(requests) == 2 and not after_provider.is_set():
                after_provider.set()
                await asyncio.Future()
            return result

        monkeypatch.setattr(RoundCheckpointWriter, "save", hold_after_effect)
        monkeypatch.setattr(rust_tool_turn, "relay_native_turn", hold_after_provider)

    async def claim(round_id):
        async with get_db_session():
            claimed = await claim_next_round("voice-approval-recovery")
            assert claimed is not None and claimed.id == round_id and claimed.lease_token is not None
            assert claimed.driver_code == RUST_HARNESS_CODE
            lease = claimed.lease_token
        return lease, asyncio.create_task(scheduler._execute(round_id, lease))

    async def interrupt_at(event, execution, round_id):
        waiting = asyncio.create_task(event.wait())
        try:
            await asyncio.wait({waiting, execution}, return_when=asyncio.FIRST_COMPLETED)
            if not event.is_set():
                await execution
                async with get_db_session() as observe:
                    saved = await observe.get(ConversationRound, round_id)
                    pytest.fail(f"The voice worker stopped before the durable boundary: {saved.last_error}")
        finally:
            waiting.cancel()
            execution.cancel()
            await asyncio.gather(waiting, execution, return_exceptions=True)
        assert execution.cancelled()

    await runner.setup()
    recovery = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        monkeypatch.setattr(builtins, "__import__", forbid_sdk)
        voice = AgentVoiceEngine(
            transport=_Transport(), handle=object(), agent_id=agent_id, session_id=session_id,
            room_id=room_external_id, connection_id=connection_id, conversation_room_id=room_id,
            requester_user_id=owner_id, language="en",
        )
        async with asyncio.timeout(30):
            await voice._respond(utterance, generation=0, turn_index=1)
            async with get_db_session() as observe:
                [saved] = list(await observe.scalars(select(ConversationRound).where(
                    ConversationRound.voice_session_id == session_id,
                )))
                round_id = saved.id
                assert saved.driver_code == RUST_HARNESS_CODE and saved.lease_token is None, saved.last_error
                assert saved.status == ("WAITING_APPROVAL" if requires_approval else "COMPLETED"), saved.last_error
                assert saved.execution_result["metadata"]["inference_backend"] == "rust_conversation_tools"
                if requires_approval:
                    [approval_row] = list(await observe.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == f"voice:{session_id}:round:{round_id}",
                    )))
                    authorization_id = approval_row.id
                    assert saved.execution_result["authorization_requests"] == [str(approval_row.id)]
                    assert approval_row.status == "pending" and len(requests) == (2 if stdio_approval else 1) and not spoken
                    if stdio_approval:
                        assert remote_calls() == [item_code] and not acquisitions
                        assert approval_row.capability_name == "memory_remember"
                    elif external_read:
                        assert not remote_calls() and approval_row.capability_name == "lookup"
                    assert await answer_action(authorization_id, user_id=owner_id, approved=approved,
                                               remember=external_read and not is_stdio)
            if requires_approval:
                assert await wake_authorization_context(agent_id, f"voice:{session_id}:round:{round_id}")
                if is_stdio and revoke_read:
                    async with get_db_session():
                        await set_connection_function_state(link.id, "lookup", "disabled")
                monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
                monkeypatch.setattr(scheduler, "_shutdown_requested", False)
                lease, recovery = await claim(round_id)
                if approval == "recover":
                    await interrupt_at(after_effect, recovery, round_id)
                    assert len(requests) == 1 and not receipts and not spoken
                    if external_read:
                        assert remote_calls() == [item_code]
                    else:
                        assert len(acquisitions) == 1
                    async with get_db_session() as observe:
                        boundary = await observe.get(ConversationRound, round_id)
                        assert boundary.status == "FROZEN" and boundary.lease_token is None, boundary.last_error
                        assert (await observe.get(ActionAuthorization, authorization_id)).status == "completed"
                        checkpoint = await asyncio.to_thread(read_checkpoint_payload, boundary.encrypted_checkpoint)
                        [effect] = checkpoint["data"]["effects"]
                        assert effect["tool_name"] == tool_name and effect["status"] == "completed"
                        if external_read:
                            assert effect["result"] == read_receipt
                        if revoke_read:
                            await set_connection_function_state(link.id, "lookup", "disabled")
                    next_lease, recovery = await claim(round_id)
                    assert next_lease != lease
                    if not revoke_read and not spent_approval:
                        await interrupt_at(after_provider, recovery, round_id)
                        assert len(requests) == 2 and len(receipts) == 1 and not spoken
                        final_lease, recovery = await claim(round_id)
                        assert final_lease not in {lease, next_lease}
                await recovery
                # The scheduler owns a textual handoff, not the released audio stream.
                assert not spoken and voice._outbound.empty()
            else:
                assert spoken == [answer]
                assert voice._outbound.qsize() > 0
    finally:
        monkeypatch.setattr(builtins, "__import__", original_import)
        if recovery is not None and not recovery.done():
            recovery.cancel()
            await asyncio.gather(recovery, return_exceptions=True)
        await runner.cleanup()

    async with get_db_session() as observe:
        saved = await observe.get(ConversationRound, round_id)
        attempts = list(await observe.scalars(select(ConversationRoundAttempt).where(
            ConversationRoundAttempt.round_id == round_id,
        ).order_by(ConversationRoundAttempt.attempt_number)))
        calls = list(await observe.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id)))
        linked_messages = (await observe.execute(select(ConversationRoundMessage.role, Message.text).join(
            Message, ConversationRoundMessage.message_id == Message.id,
        ).where(ConversationRoundMessage.round_id == round_id).order_by(ConversationRoundMessage.role))).all()
        assert all(call.purpose == LLMCallPurpose.CONVERSATION_AUDIO and call.status == "completed" for call in calls)
        assert len(transcriptions) == 1 and import_attempts == []
        if configured_gateway:
            submitted = list(await observe.scalars(select(LLMInference).join(
                LLMInferenceAttempt, LLMInferenceAttempt.inference_id == LLMInference.id,
            ).join(LLMCall, LLMCall.inference_attempt_id == LLMInferenceAttempt.id).where(
                LLMCall.conversation_round_id == round_id,
            )))
            assert len(submitted) == len(calls)
            for inference in submitted:
                wire = inference.request
                assert wire["rust_chat_stream"] is True and wire["rust_transport"] is False and wire["sdk_request"] is False
                assert wire["embedded_origin"]["audio"] is True
                assert wire["profile_fallback"] is None and wire["allow_profile_fallback"] is False
                assert inference.status == "completed"
        if revoke_read or spent_approval:
            assert saved.status in {"FROZEN", "ERROR_RESOLVED"} and saved.lease_token is None
            assert [attempt.status for attempt in attempts] == [
                "WAITING_APPROVAL", *(["INTERRUPTED"] if approval == "recover" else []), "ERROR",
            ]
            assert len(calls) == len(requests) == (2 if stdio_approval else 1)
            assert receipts == ([read_receipt] if stdio_approval else [])
            assert remote_calls() == ([] if stdio_once and revoke_read else [item_code])
            if spent_approval:
                prior = await observe.get(ActionAuthorization, authorization_id)
                assert prior.status == "completed" and prior.encrypted_receipt
                assert len(list(await observe.scalars(select(ActionAuthorization.id).where(
                    ActionAuthorization.context_key == prior.context_key,
                )))) == 1
            assert not acquisitions
            assert linked_messages == [("input", transcript)]
            return
        assert saved.status == "COMPLETED" and saved.encrypted_checkpoint is None, saved.last_error
        assert [attempt.status for attempt in attempts] == [
            *(["WAITING_APPROVAL"] if requires_approval else []),
            *(["INTERRUPTED", "INTERRUPTED"] if approval == "recover" else []),
            "SUCCESS",
        ]
        assert len(calls) == len(requests) == (3 if stdio_approval else 2 if governed_tool else 1)
        assert linked_messages == [("input", transcript), ("output", answer)]
        if requires_approval:
            assert (await observe.get(ActionAuthorization, authorization_id)).status == ("completed" if approved else "denied")
        if external_read:
            if stdio_once and not approved:
                assert receipts == [{"status": "error", "authorization_status": "denied"}]
                assert remote_calls() == []
            else:
                assert receipts[0] == read_receipt
                assert remote_calls() == [item_code] * (2 if stdio_approval else 3 if approval == "recover" else 1)
        if stdio_approval or requires_approval and not external_read:
            if stdio_approval:
                assert len(receipts) == 2
                receipt = receipts[1]
            else:
                [receipt] = receipts
            if not approved:
                assert receipt == {"status": "error", "authorization_status": "denied"}
            memory_ids = list(await observe.scalars(select(MemoryItem.id).where(
                MemoryItem.owner_agent_id == agent_id,
                MemoryItem.metadata_["atomic_fact"]["predicate"].as_string() == "voice_report_format",
            )))
            assert len(memory_ids) == int(approved)
            if approved:
                assert receipt["memory_id"] == str(memory_ids[0]) and receipt["created"] is True
    assert len(acquisitions) == int(approved and (stdio_approval or not external_read))
    await db.refresh(agent)
    assert agent.agent_driver == configured_driver
