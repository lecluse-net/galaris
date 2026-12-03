"""Exercise portable Responses Voice and its durable boundary without a provider SDK."""

import asyncio
import builtins
import json
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import ConversationRound, ConversationRoundAttempt, ConversationRoundMessage, controller, scheduler
from app.conversation.service import claim_next_round
from app.harness import conversation as harness, rust_tool_turn
from app.harness.contracts import RUST_HARNESS_CODE
from app.llm import LLMCallPurpose, LlmProfile
from app.llm.models import LLMCall, LLMInference
from app.llm.provider_models import LLM, LLMProvider
from app.memory import MessengerContactObservation, acquisition_service, observe_messenger_contact
from app.memory.models import MemoryItem
from app.messenger import Message, create_internal_room
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from app.voice import conversation_service
from app.voice.audio import FRAME_BYTES
from app.voice.engine import AgentVoiceEngine
from app.voice.tests.test_engine import _Transport
from app.voice.tests.test_native_pipeline import _speech_mp3
from app.voice.turn_detection import SpeechUtterance
from core.database import get_db_session
from core.params import runtime_settings
from core.settings import settings
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("scenario", "provider_code"), [
    pytest.param(scenario, provider, id=f"{scenario}-{provider}")
    for scenario in (
        "live", "recover", "revoked", "unacknowledged", "wrong-profile", "unsupported-secondary",
        "backup-live", "backup-inactive", "backup-recover", "backup-unacknowledged", "backup-503", "backup-after-approval",
    )
    for provider in ("fireworks", "groq")
] + [
    pytest.param(scenario, "mammouth", id=f"{scenario}-mammouth")
    for scenario in ("multi-turn", "multi-turn-high", "recover", "revoked", "unacknowledged", "preset", "backup-unqualified")
] + [
    pytest.param(scenario, "huggingface", id=f"{scenario}-huggingface")
    for scenario in ("multi-turn", "recover", "revoked", "unacknowledged", "503", "wrong-profile", "preset",
                     "subscription", "unsupported-secondary", "backup-unqualified")
])
async def test_portable_voice_commits_only_acknowledged_responses(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, scenario, provider_code,
):
    if provider_code == "huggingface":
        monkeypatch.setattr(settings, "APP_ENV", "prod")
    high_reasoning = scenario == "multi-turn-high"
    if high_reasoning:
        scenario = "multi-turn"
    has_backup = scenario.startswith("backup-")
    scenario = scenario.removeprefix("backup-") if has_backup else scenario
    switched = has_backup and scenario in {"inactive", "recover"}
    finished_live = scenario in {"live", "inactive", "multi-turn"}
    needs_approval = scenario in {"recover", "revoked", "after-approval"}
    effect_committed = scenario in {"recover", "after-approval"}
    if scenario == "inactive":
        monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", 1)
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

    async def provider(code, path):
        entry = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == code))
        if entry is None:
            entry = LLMProvider(name=f"Synthetic {code}", catalog_code=code)
            db.add(entry)
        entry.is_active = True
        entry.base_url = f"http://127.0.0.1:{unused_tcp_port}/{path}"
        entry.api_key = get_encryption_service().encrypt(f"synthetic-{code}")
        return entry

    primary = await provider(provider_code, "inference/v1")
    primary.is_active = not switched
    media = await provider("deepseek", "audio-provider/v1")
    if scenario == "wrong-profile":
        primary.provider_type = "ollama"
    suffix = uuid4().hex
    model_name = {"fireworks": "accounts/fireworks/models/synthetic", "groq": "openai/gpt-oss-20b",
                  "huggingface": "openai/gpt-oss-120b",
                  "mammouth": "gpt-6-astra" if high_reasoning else "gpt-4.1-mini"}[provider_code]
    model = LLM(code=f"voice-{provider_code}-{suffix}", label="Synthetic portable Voice", llm_name=model_name, provider=primary)
    if provider_code == "huggingface":
        model.cost_per_input_token, model.cost_per_output_token = 2.0, 3.0
    if scenario == "subscription":
        model.is_subscription = True
    if scenario == "preset":
        model.llm_name = "mammouth-recommended" if provider_code == "mammouth" else "synthetic-recommended"
        model.resource_type = "preset"
    stt = LLM(code=f"voice-stt-{suffix}", label="Synthetic STT", llm_name="synthetic-stt", provider=media,
              primary_capability="transcription", service_capabilities=["transcription"])
    tts = LLM(code=f"voice-tts-{suffix}", label="Synthetic TTS", llm_name="synthetic-tts", provider=media,
              primary_capability="speech", service_capabilities=["speech"])
    db.add_all([model, stt, tts])
    await db.flush()
    profile = LlmProfile(label="Synthetic portable Voice profile", text_low_llm_id=model.id, transcription_llm_id=stt.id)
    if provider_code == "mammouth":
        profile.text_low_reasoning_effort = "high" if high_reasoning else "none"
    elif provider_code == "huggingface":
        profile.text_low_reasoning_effort = "none"
    db.add(profile)
    await db.flush()
    agent.agent_driver, agent.profile_id, agent.voice = "internal", profile.id, f"tts:{tts.id}"
    backup_id = fallback_id = None
    backup_name = "gpt-5.4"
    if has_backup or scenario == "unsupported-secondary":
        backup_provider = await provider("openai-api", "backup-provider/v1") if has_backup else media
        backup = LLM(code=f"voice-backup-{suffix}", label="Synthetic secondary", provider=backup_provider,
                     llm_name=backup_name if has_backup else "deepseek-chat")
        db.add(backup)
        await db.flush()
        fallback = LlmProfile(label="Synthetic Voice backup", text_low_llm_id=backup.id)
        db.add(fallback)
        await db.flush()
        agent.fallback_profile_id = fallback.id
        backup_id, fallback_id = backup.id, fallback.id
    agent_id, owner_id, model_id = agent.id, owner.id, model.id
    primary_id = primary.id
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    caller_external_id = f"user:{owner_id}"
    contact_id = None
    if scenario == "multi-turn":
        # A normal call with one identified participant projects this contact
        # before running the engine. Unresolved callers get no room history.
        contact_id = await observe_messenger_contact(MessengerContactObservation(
            owner_agent_id=agent_id, messaging_id="internal", user_id=caller_external_id,
            galaris_user_id=owner_id, display_name="Synthetic caller",
        ))
    session = await conversation_service.start_session(
        agent_id=agent_id, connection_id=room.connection_id, transport_kind="internal",
        room_id=room.external_id, language="en", conversation_room_id=room.id,
        contact_memory_item_id=contact_id, participant_external_ids=(caller_external_id,) if contact_id else (),
    )
    session_id = session.id
    if scenario in {"wrong-profile", "unsupported-secondary", "unqualified", "preset", "subscription"}:
        historical = await conversation_service.start_turn(session_id=session_id, transcript="Synthetic request", run_id=uuid4())
        assert historical.driver_code == "internal" and historical.lease_token is None
        assert await db.scalar(select(LLMCall.id).where(LLMCall.conversation_round_id == historical.id)) is None
        return
    if scenario == "inactive":
        monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", 1)

    voice = AgentVoiceEngine(
        transport=_Transport(), handle=object(), agent_id=agent_id, session_id=session_id,
        room_id=room.external_id, connection_id=room.connection_id, conversation_room_id=room.id,
        requester_user_id=owner_id, language="en", contact_memory_item_id=contact_id,
        caller_external_id=caller_external_id if contact_id else "voice-caller",
    )
    clock = datetime.now(timezone.utc).replace(microsecond=0)
    if scenario == "multi-turn":
        # Two exchanges can share a wall-clock second. Preserve a deterministic
        # trusted local event order while exercising normal journal persistence.
        original_input = conversation_service.record_turn_input
        original_outputs = conversation_service.record_turn_outputs
        input_count = output_count = 0

        async def record_input(round_id, text, *, occurred_at=None):
            nonlocal input_count
            input_count += 1
            return await original_input(round_id, text, occurred_at=clock + timedelta(milliseconds=20 * input_count - 10))

        async def record_outputs(round_id, messages, *, response_sequence=1, occurred_at=None):
            nonlocal output_count
            output_count += 1
            return await original_outputs(round_id, messages, response_sequence=response_sequence,
                                          occurred_at=clock + timedelta(milliseconds=20 * output_count))

        monkeypatch.setattr(conversation_service, "record_turn_input", record_input)
        monkeypatch.setattr(conversation_service, "record_turn_outputs", record_outputs)
    audio = b"\x00\x18\x00\xe8" * (FRAME_BYTES // 4) * 15
    speech = _speech_mp3(audio)
    transcript, answer = "Check my synthetic format preference.", "The synthetic format is ready."
    followup, followup_answer = "Does it apply tomorrow as well?", "Yes, use the same synthetic format tomorrow."
    requests, transcriptions, spoken, acquisitions = [], [], [], []
    sdk_imports = []
    original_acquire = acquisition_service.acquire_memory

    async def observe_acquisition(data, *args, **kwargs):
        if data.agent_id == agent_id:
            acquisitions.append(data.source_ref)
        return await original_acquire(data, *args, **kwargs)

    monkeypatch.setattr(acquisition_service, "acquire_memory", observe_acquisition)

    async def transcribe(request):
        assert request.headers["Authorization"] == "Bearer synthetic-deepseek"
        fields = {}
        reader = await request.multipart()
        while (part := await reader.next()) is not None:
            fields[part.name] = bytes(await part.read())
        assert fields["model"] == b"synthetic-stt" and fields["file"].endswith(audio)
        transcriptions.append(fields)
        return web.json_response({"text": followup if len(transcriptions) == 2 and scenario == "multi-turn" else transcript})

    async def synthesize(request):
        assert request.headers["Authorization"] == "Bearer synthetic-deepseek"
        body = await request.json()
        assert body["model"] == "synthetic-tts" and body["response_format"] == "mp3"
        spoken.append(body["input"])
        return web.Response(body=speech, content_type="audio/mpeg")

    async def respond(request):
        is_backup = request.path == "/backup-provider/v1/responses"
        assert is_backup == switched
        credential = "openai-api" if is_backup else provider_code
        upstream_model = backup_name if is_backup else model_name
        assert request.headers["Authorization"] == f"Bearer synthetic-{credential}"
        assert request.headers["Accept"] == "text/event-stream"
        body = await request.json()
        requests.append(body)
        assert body["model"] == upstream_model and body["stream"] is True
        if is_backup or provider_code in {"fireworks", "mammouth"}:
            assert body["store"] is False
        else:
            assert "store" not in body  # Groq and Hugging Face omit this field.
        assert "previous_response_id" not in body
        if not is_backup:
            assert "include" not in body
        if scenario == "inactive":
            assert not body.get("tools")
        if scenario == "503":
            return web.json_response({"error": {"message": "Synthetic provider refusal"}}, status=503)
        if provider_code == "mammouth":
            assert body["reasoning"] == {"effort": "high" if high_reasoning else "none"}
        is_followup = scenario == "multi-turn" and len(requests) == 2
        expected_text = followup if is_followup else transcript
        assert expected_text in json.dumps(body["input"])
        if is_followup:
            history = body["input"]
            matching = []
            for role, text in (("user", transcript), ("assistant", answer), ("user", followup)):
                positions = [i for i, item in enumerate(history)
                             if item.get("role") == role and text in json.dumps(item)]
                assert len(positions) == 1, (role, text, history)
                matching.extend(positions)
            assert matching == sorted(set(matching))
            assert all(json.dumps(history).count(text) == 1 for text in (transcript, answer, followup))
            assert "synthetic-wire-response-1" not in json.dumps(body)
            assert "provider-private-mammouth-reasoning" not in json.dumps(body)
            assert "Synthetic private reasoning item." not in json.dumps(body)
            assert "function_call_output" not in json.dumps(history)
        output = [{"type": "message", "id": "synthetic-answer", "role": "assistant", "status": "completed",
                   "content": [{"type": "output_text", "text": followup_answer if is_followup else answer,
                                "annotations": []}]}]
        if high_reasoning and not is_followup:
            output.insert(0, {
                "type": "reasoning", "id": "provider-private-mammouth-reasoning", "status": "completed",
                "summary": [{"type": "summary_text", "text": "Synthetic private reasoning item."}],
            })
        if not finished_live:
            if len(requests) == 1:
                assert "memory_remember" in {tool["name"] for tool in body["tools"]}
                output = [{"type": "function_call", "id": "provider-item-only", "call_id": "voice-effect-call",
                           "status": "completed", "name": "memory_remember", "arguments": json.dumps({
                               "fact": {"predicate": "voice_portable_format", "value": "synthetic"},
                           })}]
            else:
                assert scenario == "recover" and len(requests) == 2
                [call] = [item for item in body["input"] if item.get("type") == "function_call"]
                [receipt] = [item for item in body["input"] if item.get("type") == "function_call_output"]
                assert call["call_id"] == receipt["call_id"] == "voice-effect-call"
                assert "synthetic-wire-response-1" not in json.dumps(body)
                if not is_backup:
                    assert "id" not in call and "provider-item-only" not in json.dumps(body)
                assert json.loads(receipt["output"])["created"] is True
        wire = responses_sse({
            "id": f"synthetic-wire-response-{len(requests)}", "object": "response", "created_at": 1,
            "model": upstream_model, "status": "completed", "output": output,
            "usage": {"input_tokens": 9, "output_tokens": 3, "total_tokens": 12},
        })
        if scenario == "unacknowledged":
            events = wire.strip().split("\n\n")
            assert json.loads(events[-1].removeprefix("data: "))["type"] == "response.completed"
            wire = "\n\n".join(events[:-1]) + "\n\n"
        return web.Response(text=wire, content_type="text/event-stream")

    terminal_saved = asyncio.Event()
    if scenario == "recover":
        original_relay = rust_tool_turn.relay_native_turn

        async def hold_terminal(*args, **kwargs):
            result = await original_relay(*args, **kwargs)
            if not kwargs["replay"] and len(requests) == 2:
                terminal_saved.set()
                await asyncio.Future()
            return result

        monkeypatch.setattr(rust_tool_turn, "relay_native_turn", hold_terminal)

    async def claim(round_id):
        async with get_db_session():
            resumed = await claim_next_round("voice-portable-recovery")
            assert resumed is not None and resumed.id == round_id and resumed.lease_token is not None
            assert resumed.driver_code == RUST_HARNESS_CODE
            return resumed.lease_token

    webapp = web.Application()
    webapp.router.add_post("/audio-provider/v1/audio/transcriptions", transcribe)
    webapp.router.add_post("/audio-provider/v1/audio/speech", synthesize)
    webapp.router.add_post("/inference/v1/responses", respond)
    webapp.router.add_post("/backup-provider/v1/responses", respond)
    runner = web.AppRunner(webapp, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        if provider_code in {"mammouth", "huggingface"}:
            original_import = builtins.__import__

            def observe_import(name, *args, **kwargs):
                if name == "pydantic_ai" or name.startswith("pydantic_ai."):
                    sdk_imports.append(name)
                return original_import(name, *args, **kwargs)

            monkeypatch.setattr(builtins, "__import__", observe_import)
        async with asyncio.timeout(35):
            utterance = SpeechUtterance(pcm=audio, duration_s=0.3, voiced_s=0.3, reason="silence")
            await voice._respond(utterance, generation=0, turn_index=1)
            async with get_db_session() as observe:
                [saved] = list(await observe.scalars(select(ConversationRound).where(
                    ConversationRound.voice_session_id == session_id,
                )))
                round_id = saved.id
                assert saved.driver_code == RUST_HARNESS_CODE and saved.lease_token is None, (
                    saved.status, saved.last_error, tuple(sdk_imports), len(requests), len(transcriptions), len(spoken),
                )
                context_key = f"voice:{session_id}:round:{round_id}"
                authorizations = list(await observe.scalars(select(ActionAuthorization).where(
                    ActionAuthorization.context_key == context_key,
                )))
                if needs_approval:
                    assert saved.status == "WAITING_APPROVAL", saved.last_error
                    [approval] = authorizations
                    assert approval.capability_name == "memory_remember" and approval.status == "pending"
                    approval_id = approval.id
                    assert await answer_action(approval_id, user_id=owner_id, approved=True)
                else:
                    assert not authorizations
            if needs_approval:
                assert not acquisitions and len(requests) == 1 and not spoken
                assert await wake_authorization_context(agent_id, context_key)
                if scenario == "revoked":
                    async with get_db_session():
                        await set_connection_function_state(connections["memory"], "memory_remember", "disabled")
                elif scenario == "after-approval":
                    async with get_db_session() as observe:
                        (await observe.get(LLMProvider, primary_id)).is_active = False
                monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
                monkeypatch.setattr(scheduler, "_shutdown_requested", False)
                lease = await claim(round_id)
                if scenario == "recover":
                    worker = asyncio.create_task(scheduler._execute(round_id, lease))
                    terminal = asyncio.create_task(terminal_saved.wait())
                    try:
                        await asyncio.wait({worker, terminal}, return_when=asyncio.FIRST_COMPLETED)
                        assert terminal_saved.is_set() and len(requests) == 2 and len(acquisitions) == 1
                    finally:
                        worker.cancel()
                        terminal.cancel()
                        await asyncio.gather(worker, terminal, return_exceptions=True)
                    async with get_db_session() as observe:
                        interrupted = await observe.get(ConversationRound, round_id)
                        assert interrupted.status == "FROZEN" and interrupted.lease_token is None
                    recovered_lease = await claim(round_id)
                    assert recovered_lease != lease
                    lease = recovered_lease
                await scheduler._execute(round_id, lease)
            if scenario == "multi-turn":
                await voice._respond(utterance, generation=0, turn_index=2)
                async with get_db_session() as observe:
                    [first, second] = list(await observe.scalars(select(ConversationRound).where(
                        ConversationRound.voice_session_id == session_id,
                    ).order_by(ConversationRound.sequence)))
                    assert first.id == round_id and first.status == "COMPLETED"
                    rows = list((await observe.execute(select(
                        ConversationRoundMessage.role, Message.created_at, Message.journal_position,
                    ).join(Message, Message.id == ConversationRoundMessage.message_id).where(
                        ConversationRoundMessage.round_id.in_([first.id, second.id]),
                    ).order_by(Message.journal_position))).all())
                    assert [row.created_at for row in rows[:3]] == [
                        clock + timedelta(milliseconds=offset) for offset in (10, 20, 30)
                    ], (rows, [(item["role"], item["content"]) for item in requests[-1]["input"]])
                    assert second.driver_code == RUST_HARNESS_CODE and second.status == "COMPLETED", second.last_error
                    assert second.execution_result["result"] == followup_answer
                    assert first.contact_memory_item_id == second.contact_memory_item_id == contact_id
                    second_id = second.id
    finally:
        await runner.cleanup()

    assert not sdk_imports
    assert len(transcriptions) == (2 if scenario == "multi-turn" else 1)
    assert len(requests) == (2 if scenario in {"recover", "multi-turn"} else 1)
    assert spoken == ([answer, followup_answer] if scenario == "multi-turn" else [answer] if finished_live else [])
    assert len(acquisitions) == int(effect_committed)
    async with get_db_session() as observe:
        saved = await observe.get(ConversationRound, round_id)
        calls = list(await observe.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id)))
        journals = list(await observe.scalars(select(LLMInference).where(LLMInference.request["conversation_round_id"].astext == str(round_id))))
        assert len(calls) == len(journals) == (1 if scenario == "multi-turn" else len(requests))
        if scenario == "multi-turn":
            second_call = await observe.scalar(select(LLMCall).where(LLMCall.conversation_round_id == second_id))
            assert second_call is not None
            [second_journal] = list(await observe.scalars(select(LLMInference).where(
                LLMInference.request["conversation_round_id"].astext == str(second_id),
            )))
            assert second_journal.status == "completed" and not second_journal.request["sdk_request"]
            assert second_journal.request["protocol"] == "responses" and second_journal.request["rust_transport"]
        assert all(call.llm_id == (backup_id if switched else model_id)
                   and call.purpose == LLMCallPurpose.CONVERSATION_AUDIO for call in calls)
        if provider_code == "huggingface":
            accounted = [*calls, second_call] if scenario == "multi-turn" else calls
            for call in accounted:
                assert call.provider_code == provider_code
                if scenario in {"503", "unacknowledged"}:
                    assert (call.input_tokens, call.output_tokens, call.cost) == (0, 0, 0.0)
                else:
                    assert (call.input_tokens, call.output_tokens, call.total_tokens) == (9, 3, 12)
                    assert (call.cost, call.inference_cost) == pytest.approx((27 / 1_000_000,) * 2)
        if switched:
            assert all(call.fallback_from_llm_id == model_id and call.fallback_profile_id == fallback_id
                       and call.fallback_reason == "primary_provider_inactive_before_submission" for call in calls)
        else:
            assert all(call.fallback_from_llm_id is None for call in calls)
        assert all(row.request["protocol"] == "responses" and row.request["rust_transport"]
                   and not row.request["sdk_request"] and row.request["embedded_origin"]["audio"] for row in journals)
        if finished_live or scenario == "recover":
            assert saved.status == "COMPLETED" and saved.execution_result["result"] == answer, saved.last_error
            assert all(row.status == "completed" for row in journals)
        else:
            assert saved.status in {"FAILED", "ERROR_RESOLVED", "FROZEN"} and saved.lease_token is None, saved.last_error
            assert journals[0].status == ("failed" if scenario in {"unacknowledged", "503"} else "completed")
            if scenario == "after-approval":
                assert "inactive after submission" in saved.last_error
        if needs_approval:
            attempts = list(await observe.scalars(select(ConversationRoundAttempt).where(
                ConversationRoundAttempt.round_id == round_id,
            ).order_by(ConversationRoundAttempt.attempt_number)))
            assert [attempt.status for attempt in attempts] == (
                ["WAITING_APPROVAL", "INTERRUPTED", "SUCCESS"] if scenario == "recover" else ["WAITING_APPROVAL", "ERROR"]
            )
            if effect_committed:
                decided = await observe.get(ActionAuthorization, approval_id)
                assert decided.status == "completed" and decided.encrypted_receipt
        items = list(await observe.scalars(select(MemoryItem.id).where(
            MemoryItem.owner_agent_id == agent_id, MemoryItem.metadata_["atomic_fact"]["predicate"].as_string() == "voice_portable_format",
        )))
        assert len(items) == int(effect_committed)
