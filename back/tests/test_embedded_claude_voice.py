"""Verify that native and turn-based voice are independent of the work item harness."""

import asyncio
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from sqlalchemy import select

from app.agent import Agent, Title
from app.connection import Connection
from app.conversation import ConversationRound, ConversationRoundMessage
from app.harness import claude_driver
from app.harnesses.models import AgentHarness, Harness
from app.llm import transcription_service, tts_service
from app.llm.models import LLMCall
from app.llm.profile_models import LlmProfile
from app.messenger import Message, MessengerUser, Room, RoomUser
from app.services import ServiceModel
from app.voice import agent_voice_call_available, conversation_service, engine as voice_engine
from app.voice.models import AudioFrame, VoiceConversationStatus
from app.voice.realtime_engine import RealtimeAgentVoiceEngine
from app.voice.tests.test_engine import _Transport
from app.voice.turn_detection import SpeechUtterance
from bridge.openai.realtime import OpenAIRealtime
from core.database import middleware
from core.user.models import User
from core.util import get_encryption_service
from tests.test_embedded_claude_chat_effects import _gateway
from tests.test_inference_lifecycle import runtime  # noqa: F401 - shared provider fixture


@pytest.mark.asyncio
@pytest.mark.parametrize("assignment", ["claude_embedded", "openai_messages"])
async def test_native_voice_configuration_is_independent_of_the_work_harness(
    runtime, committed_database, monkeypatch, assignment,
):
    db, model, _, _ = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    external = assignment != "claude_embedded"
    model.provider.catalog_code = "openai-api"
    model.provider.api_key = get_encryption_service().encrypt("synthetic-openai-key")
    model.service_capabilities = ["realtime_conversation"]
    user = User(email=f"synthetic-native-voice-{uuid4()}@example.test", hashed_password="unused")
    db.add(user)
    await db.flush()
    agent = Agent(
        user_id=user.id, title_id=await db.scalar(select(Title.id).limit(1)),
        code=f"native-voice-{uuid4().hex}", first_name="Synthetic", last_name="Voice",
        agent_driver="openai_messages" if external else assignment,
        voice=f"realtime:{model.id}:voice%3Amarin",
    )
    db.add(agent)
    await db.flush()
    if external:
        harness = Harness(name="Synthetic external endpoint", provider_code=assignment,
                          driver_code=assignment, enabled=True, base_url="https://unused-external-runtime.invalid/v1",
                          model="synthetic")
        db.add(harness)
        await db.flush()
        agent.work_harness_id = harness.id
        db.add(AgentHarness(
            agent_id=agent.id, provider_code=assignment, harness_id=harness.id, lifecycle_status="ready",
            runtime_base_url="https://unused-external-runtime.invalid", runtime_model="synthetic",
            runtime_token_encrypted=get_encryption_service().encrypt("synthetic-credential"),
        ))
    await db.commit()
    native_session = AsyncMock(side_effect=AssertionError("provider connection should open only when audio starts"))
    monkeypatch.setattr(OpenAIRealtime, "create_realtime_session", native_session)
    monkeypatch.setattr(transcription_service, "transcription_available_for_agent", AsyncMock(return_value=False))

    async def create_engine():
        return await RealtimeAgentVoiceEngine.create(
            transport=_Transport(), handle=object(), agent_id=agent.id, session_id=uuid4(),
            room_id="synthetic-room", connection_id=None, language="fr",
            stop_requested=asyncio.Event(),
        )

    assert await agent_voice_call_available(agent.id)
    assert isinstance(await create_engine(), RealtimeAgentVoiceEngine)
    native_session.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("assignment", ["internal", "claude_embedded", "openai_messages"])
async def test_cascaded_voice_uses_pydantic_and_the_exact_round(
    runtime, committed_database, monkeypatch, tmp_path, assignment,
):
    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    mode["concurrent"] = True
    user = User(email=f"synthetic-voice-{uuid4()}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic voice", text_low_llm_id=model.id, text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    external = assignment == "openai_messages"
    persisted_driver = "openai_messages" if external else "internal" if assignment == "internal" else "claude_embedded"
    agent = Agent(user_id=user.id, title_id=await db.scalar(select(Title.id).limit(1)),
                  code=f"synthetic-voice-{uuid4().hex}", first_name="Synthetic", last_name="Voice",
                  profile_id=profile.id, agent_driver=persisted_driver)
    db.add(agent)
    await db.flush()
    if external:
        harness = Harness(name="Synthetic external endpoint", provider_code=assignment,
                          driver_code=assignment, enabled=True, base_url="https://unused-external-runtime.invalid/v1",
                          model="synthetic")
        db.add(harness)
        await db.flush()
        agent.work_harness_id = harness.id
        db.add(AgentHarness(agent_id=agent.id, provider_code=assignment, harness_id=harness.id, lifecycle_status="ready",
            runtime_base_url="https://unused-external-runtime.invalid", runtime_model="synthetic",
            runtime_token_encrypted=get_encryption_service().encrypt("synthetic-credential")))
    chat = await db.scalar(select(ServiceModel).where(ServiceModel.code == "chat"))
    assert chat is not None
    connection = Connection(service_id=chat.id, agent_id=agent.id, active=True)
    db.add(connection)
    caller = MessengerUser(service_id=chat.id, galaris_user_id=user.id, external_id=f"caller-{uuid4()}")
    assistant = MessengerUser(service_id=chat.id, agent_id=agent.id, external_id=f"agent:{agent.id}", is_ai=True)
    db.add_all([caller, assistant])
    await db.flush()
    room = Room(connection_id=connection.id, external_id=str(uuid4()), label="Synthetic Audio",
                kind="direct", conversation_type="audio")
    db.add(room)
    await db.flush()
    db.add_all([RoomUser(room_id=room.id, user_id=member.id) for member in (caller, assistant)])
    await db.commit()
    session = await conversation_service.start_session(
        agent_id=agent.id, connection_id=connection.id, transport_kind="test", room_id=room.external_id,
        language="fr", conversation_room_id=room.id,
    )

    prompt = "Synthetic voice first question"
    spoken = []

    async def synthesize(agent_id, text, _options):
        assert agent_id == agent.id
        spoken.append(text)
        return tts_service.GeneratedSpeech(b"synthetic", "synthetic", "synthetic")

    async def decode(_audio):
        yield AudioFrame(b"\x00\x00" * 960)

    async def batch_only(*_args, **_kwargs):
        return None

    monkeypatch.setattr(tts_service, "generate_for_agent", synthesize)
    monkeypatch.setattr(tts_service, "create_realtime_speech_stream_for_agent", batch_only)
    monkeypatch.setattr(voice_engine, "encoded_audio_frames", decode)
    transport = _Transport()
    voice = voice_engine.AgentVoiceEngine(
        transport=transport, handle=object(), agent_id=agent.id, session_id=session.id,
        connection_id=connection.id, room_id=room.external_id, conversation_room_id=room.id,
        caller_external_id=caller.external_id, language="fr",
    )
    utterance = SpeechUtterance(pcm=b"synthetic", duration_s=0.4, voiced_s=0.4, reason="silence")
    async with _gateway(monkeypatch), asyncio.timeout(40):
        await voice._respond(utterance, 0, 1, transcript=prompt)

        rounds = list(await db.scalars(select(ConversationRound).where(ConversationRound.voice_session_id == session.id)
                                      .order_by(ConversationRound.sequence).execution_options(populate_existing=True)))
        final = rounds[-1]
        assert final.driver_code == "internal"
        assert final.status == "COMPLETED" and final.lease_token is None, final.last_error
        assert final.execution_result["result"] == "Bonjour !"
        assert len(spoken) == 1 and "Bonjour" in spoken[-1]
        outputs = list(await db.scalars(select(Message.text).join(
            ConversationRoundMessage, ConversationRoundMessage.message_id == Message.id,
        ).where(ConversationRoundMessage.round_id == final.id, ConversationRoundMessage.role == "output")))
        assert outputs == ["Bonjour !"]
        assert list(tmp_path.iterdir()) == []
        calls = list(await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.id).order_by(LLMCall.started_at)))
        assert len(calls) == len(requests)
        assert len(calls) == 1
        [call] = calls
        assert call.purpose == "conversation.audio"
        assert call.work_id is None and call.work_attempt_id is None
        assert call.agent_run_id == call.conversation_round_id == final.id
        persisted = await db.get(Agent, agent.id, populate_existing=True)
        assert persisted.agent_driver == persisted_driver
        await conversation_service.finish_session(session.id, VoiceConversationStatus.COMPLETED)
