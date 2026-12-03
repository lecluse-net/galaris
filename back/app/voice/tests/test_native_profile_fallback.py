"""Check the exact leased Voice fallback before and after physical submission."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import ConversationRound, ConversationRoundAttempt, controller, scheduler
from app.conversation.checkpoint_journal import RoundCheckpointWriter
from app.conversation.service import claim_next_round
from app.harness import conversation as harness, rust_tool_turn
from app.harness.contracts import RUST_HARNESS_CODE
from app.harness.rust_profile import FallbackTarget
from app.llm import LLMCallPurpose, LlmProfile
from app.llm.models import LLMCall, LLMInference
from app.llm.provider_models import LLM, LLMProvider
from app.memory import acquisition_service
from app.memory.models import MemoryItem
from app.messenger import create_internal_room
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from app.voice import conversation_service
from app.voice.audio import FRAME_BYTES
from app.voice.engine import AgentVoiceEngine
from app.voice.tests.test_engine import _Transport
from app.voice.tests.test_native_pipeline import _speech_mp3
from app.voice.turn_detection import SpeechUtterance
from core import native_runtime
from core.database import get_db_session
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params import runtime_settings
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


def test_non_voice_fallback_keeps_the_legacy_checkpoint_payload():
    # The old structured checkpoint parser forbids unknown keys.  Its exact
    # payload must pass through the new reader and writer without a Voice key.
    legacy = {
        "profile_id": 2, "model_id": 4, "model_code": "synthetic-secondary", "model_name": "synthetic-chat",
        "provider_id": 8, "provider_url": "https://synthetic.example.test/v1", "reasoning_effort": None,
        "openai_responses": False, "chat_profile": None, "responses_profile": None,
        "protocol": "chat", "rust_transport": True, "protocol_fallback": None,
    }
    state = FallbackTarget.model_validate(legacy)
    assert state.model_dump(mode="json") == legacy
    voice = state.model_copy(update={"voice_cross_protocol": True})
    assert voice.model_dump(mode="json")["voice_cross_protocol"] is True


@pytest.mark.asyncio
@pytest.mark.parametrize(("gateway", "scenario"), [
    pytest.param(gateway, scenario, id=f"{'gateway' if gateway else 'cross'}-{scenario}")
    for gateway in (False, True)
    for scenario in ("old-runtime", "inactive", "secondary-replay", "primary-503", "partial", "after-approval", "primary-success")
])
async def test_voice_profile_fallback_never_switches_after_submission(
    inference_db, monkeypatch, unused_tcp_port, chat_completions_sse, responses_sse, gateway, scenario,
):
    if runtime_binary(RuntimeFeature.VOICE_SECONDARY_PROTOCOL_FALLBACK) is None:
        pytest.skip("The packaged image has no governed Voice protocol fallback.")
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

    async def provider(code, *, active=True, private=False):
        value = None if private else await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == code))
        if value is None:
            value = LLMProvider(name=f"Synthetic {code}", catalog_code=None if private else code)
            db.add(value)
        value.base_url = f"http://127.0.0.1:{unused_tcp_port}/{'private' if private else 'v1'}"
        value.api_key = get_encryption_service().encrypt(f"synthetic-{code}")
        value.is_active = active
        return value

    switch = scenario in {"inactive", "secondary-replay"}
    needs_approval = scenario in {"secondary-replay", "after-approval"}
    primary_code = "private-gateway" if gateway else "deepseek"
    primary_name = "private-voice-chat" if gateway else "deepseek-chat"
    secondary_code = "deepseek" if gateway else "openai-api"
    secondary_name = "deepseek-chat" if gateway else "gpt-5.4"
    secondary_protocol = "chat" if gateway else "responses"
    primary = await provider(primary_code, active=not switch, private=gateway)
    secondary = await provider(secondary_code)
    suffix = uuid4().hex
    chat = LLM(provider=primary, code=f"voice-primary-{suffix}", label="Synthetic Voice primary", llm_name=primary_name)
    backup = LLM(provider=secondary, code=f"voice-backup-{suffix}", label="Synthetic Voice backup", llm_name=secondary_name)
    stt = LLM(provider=secondary, code=f"voice-stt-{suffix}", label="Synthetic STT", llm_name="synthetic-stt",
              primary_capability="transcription", service_capabilities=["transcription"])
    tts = LLM(provider=secondary, code=f"voice-tts-{suffix}", label="Synthetic TTS", llm_name="synthetic-tts",
              primary_capability="speech", service_capabilities=["speech"])
    db.add_all([chat, backup, stt, tts])
    await db.flush()
    profile = LlmProfile(label="Synthetic Voice primary", text_low_llm_id=chat.id, transcription_llm_id=stt.id)
    fallback = LlmProfile(label="Synthetic Voice fallback", text_low_llm_id=backup.id)
    db.add_all([profile, fallback])
    await db.flush()
    agent.profile_id, agent.fallback_profile_id = profile.id, fallback.id
    agent.agent_driver = "internal"
    agent.voice = f"tts:{tts.id}"
    agent_id, owner_id = agent.id, owner.id
    primary_provider_id, primary_id, secondary_id, profile_id = primary.id, chat.id, backup.id, fallback.id
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    session = await conversation_service.start_session(
        agent_id=agent_id, connection_id=room.connection_id, transport_kind="internal",
        room_id=room.external_id, language="en", conversation_room_id=room.id,
    )
    if scenario == "old-runtime":
        version_support = native_runtime.runtime_supports
        monkeypatch.setattr(native_runtime, "runtime_supports", lambda binary, feature:
                            feature != RuntimeFeature.VOICE_SECONDARY_PROTOCOL_FALLBACK and version_support(binary, feature))
        historical = await conversation_service.start_turn(
            session_id=session.id, transcript="Use the configured synthetic backup.", run_id=uuid4(),
        )
        assert historical.driver_code == "internal" and historical.lease_token is None
        return
    if scenario == "inactive":
        monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", 1)
    voice = AgentVoiceEngine(
        transport=_Transport(), handle=object(), agent_id=agent_id, session_id=session.id,
        room_id=room.external_id, connection_id=room.connection_id, conversation_room_id=room.id,
        requester_user_id=owner_id, language="en",
    )

    audio = b"\x00\x18\x00\xe8" * (FRAME_BYTES // 4) * 15
    speech = _speech_mp3(audio)
    transcript = "Remember the synthetic fallback preference." if needs_approval else "Answer the synthetic Voice question."
    answer, draft = "The synthetic fallback answer.", "The unfinished synthetic draft."
    arguments = json.dumps({"fact": {"predicate": "voice_fallback_test", "value": "synthetic"}})
    requests, transcriptions, spoken = [], [], []
    acquisitions = []
    if needs_approval:
        original_acquire = acquisition_service.acquire_memory

        async def observe_acquisition(data, *args, **kwargs):
            if data.agent_id == agent_id:
                acquisitions.append(data.source_ref)
            return await original_acquire(data, *args, **kwargs)

        monkeypatch.setattr(acquisition_service, "acquire_memory", observe_acquisition)

    async def transcribe(request):
        fields = {}
        reader = await request.multipart()
        while (part := await reader.next()) is not None:
            fields[part.name] = bytes(await part.read())
        assert fields["model"] == b"synthetic-stt" and fields["file"].endswith(audio)
        transcriptions.append(fields)
        return web.json_response({"text": transcript})

    async def synthesize(request):
        body = await request.json()
        assert body["model"] == "synthetic-tts"
        spoken.append(body["input"])
        return web.Response(body=speech, content_type="audio/mpeg")

    async def respond_primary(request):
        assert request.headers["Authorization"] == f"Bearer synthetic-{primary_code}"
        body = await request.json()
        requests.append(("primary", body))
        assert body["model"] == primary_name and transcript in json.dumps(body["messages"])
        if scenario == "primary-success":
            return web.Response(text=chat_completions_sse(body["model"], text=answer), content_type="text/event-stream")
        if scenario == "primary-503":
            return web.json_response({"error": {"message": "Synthetic unavailable primary"}}, status=503)
        if scenario == "partial":
            return web.Response(text=chat_completions_sse(body["model"], text=draft, terminal=False),
                                content_type="text/event-stream")
        assert scenario == "after-approval" and len(requests) == 1
        wire = chat_completions_sse(body["model"], tool=("memory_remember", "voice-tool", arguments))
        return web.Response(text=wire, content_type="text/event-stream")

    async def respond_secondary(request):
        assert request.headers["Authorization"] == f"Bearer synthetic-{secondary_code}"
        body = await request.json()
        requests.append(("secondary", body))
        assert switch and body["model"] == secondary_name
        if gateway:
            assert body["stream"] is True and transcript in json.dumps(body["messages"])
            if scenario == "inactive":
                assert not body.get("tools")
            if needs_approval and len(requests) == 1:
                assert "memory_remember" in {tool["function"]["name"] for tool in body["tools"]}
                wire = chat_completions_sse(body["model"], tool=("memory_remember", "voice-tool", arguments))
            else:
                if needs_approval:
                    [receipt] = [item for item in body["messages"] if item.get("role") == "tool"]
                    assert receipt["tool_call_id"] == "voice-tool" and json.loads(receipt["content"])["created"] is True
                wire = chat_completions_sse(body["model"], text=answer)
            return web.Response(text=wire, content_type="text/event-stream")
        assert body["store"] is False and "previous_response_id" not in body and transcript in json.dumps(body["input"])
        if scenario == "inactive":
            assert not body.get("tools")
        if needs_approval and len(requests) == 1:
            assert "memory_remember" in {tool["name"] for tool in body["tools"]}
            output = {"type": "function_call", "id": "synthetic-item", "call_id": "voice-tool", "status": "completed",
                      "name": "memory_remember", "arguments": arguments}
        else:
            if needs_approval:
                [receipt] = [item for item in body["input"] if item.get("type") == "function_call_output"]
                assert receipt["call_id"] == "voice-tool" and json.loads(receipt["output"])["created"] is True
            output = {"type": "message", "id": "synthetic-answer", "role": "assistant", "status": "completed",
                      "content": [{"type": "output_text", "text": answer, "annotations": []}]}
        wire = responses_sse({
            "id": f"synthetic-voice-response-{len(requests)}", "object": "response", "created_at": 1,
            "model": body["model"], "status": "completed", "output": [output],
            "usage": {"input_tokens": 9, "output_tokens": 3, "total_tokens": 12},
        })
        return web.Response(text=wire, content_type="text/event-stream")

    original_save = RoundCheckpointWriter.save
    if scenario == "after-approval":
        async def disable_after_effect(self, checkpoint):
            await original_save(self, checkpoint)
            if any(effect["tool_name"] == "memory_remember" and effect["status"] == "completed"
                   for effect in checkpoint.data.get("effects", [])):
                async with get_db_session() as observe:
                    (await observe.get(LLMProvider, primary_provider_id)).is_active = False

        monkeypatch.setattr(RoundCheckpointWriter, "save", disable_after_effect)

    cut_after_terminal = gateway and scenario == "secondary-replay"
    terminal_saved = asyncio.Event()
    if cut_after_terminal:
        original_relay = rust_tool_turn.relay_native_turn

        async def hold_terminal(*args, **kwargs):
            result = await original_relay(*args, **kwargs)
            if not kwargs["replay"] and len(requests) == 2:
                terminal_saved.set()
                await asyncio.Future()
            return result

        monkeypatch.setattr(rust_tool_turn, "relay_native_turn", hold_terminal)

    webapp = web.Application()
    webapp.router.add_post("/v1/audio/transcriptions", transcribe)
    webapp.router.add_post("/v1/audio/speech", synthesize)
    webapp.router.add_post(f"/{'private' if gateway else 'v1'}/chat/completions", respond_primary)
    webapp.router.add_post(f"/v1/{'chat/completions' if gateway else 'responses'}", respond_secondary)
    runner = web.AppRunner(webapp, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(35):
            await voice._respond(SpeechUtterance(pcm=audio, duration_s=0.3, voiced_s=0.3, reason="silence"),
                                 generation=0, turn_index=1)
            async with get_db_session() as observe:
                [saved] = list(await observe.scalars(select(ConversationRound).where(
                    ConversationRound.voice_session_id == session.id,
                )))
                round_id = saved.id
                assert saved.driver_code == RUST_HARNESS_CODE and saved.lease_token is None, saved.last_error
                if needs_approval:
                    assert saved.status == "WAITING_APPROVAL", saved.last_error
                    context_key = f"voice:{session.id}:round:{round_id}"
                    [approval] = list(await observe.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == context_key,
                    )))
                    approval_id = approval.id
                    assert await answer_action(approval_id, user_id=owner_id, approved=True)
            if needs_approval:
                assert await wake_authorization_context(agent_id, context_key)
                monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
                monkeypatch.setattr(scheduler, "_shutdown_requested", False)
                async def claim():
                    async with get_db_session():
                        resumed = await claim_next_round("voice-fallback-profile")
                        assert resumed is not None and resumed.id == round_id and resumed.lease_token is not None
                        return resumed.lease_token

                lease = await claim()
                if cut_after_terminal:
                    worker = asyncio.create_task(scheduler._execute(round_id, lease))
                    terminal = asyncio.create_task(terminal_saved.wait())
                    try:
                        await asyncio.wait({worker, terminal}, return_when=asyncio.FIRST_COMPLETED)
                        assert terminal_saved.is_set() and len(requests) == 2
                    finally:
                        worker.cancel()
                        terminal.cancel()
                        await asyncio.gather(worker, terminal, return_exceptions=True)
                    async with get_db_session() as observe:
                        interrupted = await observe.get(ConversationRound, round_id)
                        assert interrupted.status == "FROZEN" and interrupted.lease_token is None
                    recovered_lease = await claim()
                    assert recovered_lease != lease
                    lease = recovered_lease
                await scheduler._execute(round_id, lease)
    finally:
        await runner.cleanup()

    assert len(transcriptions) == 1
    assert len(acquisitions) == int(needs_approval)
    assert [route for route, _ in requests] == (["secondary"] * (2 if needs_approval else 1) if switch else ["primary"])
    async with get_db_session() as observe:
        saved = await observe.get(ConversationRound, round_id)
        calls = list(await observe.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id)))
        journals = list(await observe.scalars(select(LLMInference).where(LLMInference.request["conversation_round_id"].astext == str(round_id))))
        assert len(calls) == len(journals) == len(requests)
        assert all(call.purpose == LLMCallPurpose.CONVERSATION_AUDIO for call in calls)
        if switch:
            assert saved.status == "COMPLETED" and saved.execution_result["result"] == answer, saved.last_error
            assert all(call.llm_id == secondary_id and call.fallback_from_llm_id == primary_id
                       and call.fallback_profile_id == profile_id and call.status == "completed"
                       and call.fallback_reason == "primary_provider_inactive_before_submission" for call in calls)
            assert all(row.request["protocol"] == secondary_protocol and row.request["rust_transport"]
                       and not row.request["sdk_request"] for row in journals)
            assert spoken == ([] if needs_approval else [answer])
        else:
            terminal = "COMPLETED" if scenario == "primary-success" else "ERROR_RESOLVED" if needs_approval else "FAILED"
            assert saved.status == terminal, saved.last_error
            assert calls[0].llm_id == primary_id and calls[0].fallback_from_llm_id is None
            assert journals[0].request["protocol"] == "chat" and not journals[0].request["sdk_request"]
            assert journals[0].request["rust_transport"] is not gateway
            if scenario != "partial":
                assert spoken == ([answer] if scenario == "primary-success" else [])
            if needs_approval:
                assert "inactive after submission" in saved.last_error
        if needs_approval:
            assert (await observe.get(ActionAuthorization, approval_id)).status == "completed"
            attempts = list(await observe.scalars(select(ConversationRoundAttempt).where(
                ConversationRoundAttempt.round_id == round_id,
            ).order_by(ConversationRoundAttempt.attempt_number)))
            assert [attempt.status for attempt in attempts] == [
                "WAITING_APPROVAL", *(["INTERRUPTED"] if cut_after_terminal else []), "SUCCESS" if switch else "ERROR",
            ]
            items = list(await observe.scalars(select(MemoryItem.id).where(
                MemoryItem.owner_agent_id == agent_id,
                MemoryItem.metadata_["atomic_fact"]["predicate"].as_string() == "voice_fallback_test",
            )))
            assert len(items) == 1
