"""Exercise the mounted SDK compatibility route for Mistral HTTP refusal."""

from importlib.util import find_spec
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.chat.tests.test_native_facade import _scope
from app.conversation import ConversationRound
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room
from app.voice import conversation_service
from app.voice.audio import FRAME_BYTES
from app.voice.engine import AgentVoiceEngine
from app.voice.tests.test_engine import _Transport
from app.voice.tests.test_native_pipeline import _speech_mp3
from app.voice.turn_detection import SpeechUtterance
from core.database import get_db_session
from core.settings import settings
from core.util import get_encryption_service
from tests import conftest as inference_fixtures

responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
async def test_historical_mistral_voice_preserves_explicit_503_fallback(inference_db, monkeypatch, unused_tcp_port, responses_sse):
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    db = inference_db
    agent, owner, _ = await _scope(db)
    suffix = uuid4().hex

    async def provider(catalog):
        value = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
        if value is None:
            value = LLMProvider(name=f"Synthetic {catalog}", catalog_code=catalog)
            db.add(value)
        value.is_active = True
        value.base_url = f"http://127.0.0.1:{unused_tcp_port}/{catalog}/v1"
        value.api_key = get_encryption_service().encrypt(f"key-{catalog}")
        return value

    mistral, openai = await provider("mistral"), await provider("openai-api")
    primary = LLM(code=f"mistral-{suffix}", label="Synthetic Mistral", provider=mistral, llm_name="mistral-small-2603")
    secondary = LLM(code=f"openai-{suffix}", label="Synthetic OpenAI", provider=openai, llm_name="gpt-4.1-mini",
                    cost_per_input_token=2.0, cost_per_output_token=3.0)
    stt = LLM(code=f"stt-{suffix}", label="Synthetic STT", provider=openai, llm_name="mock-stt",
              primary_capability="transcription", service_capabilities=["transcription"])
    tts = LLM(code=f"tts-{suffix}", label="Synthetic TTS", provider=openai, llm_name="mock-tts",
              primary_capability="speech", service_capabilities=["speech"])
    db.add_all([primary, secondary, stt, tts])
    await db.flush()
    profile = LlmProfile(label="Synthetic Mistral Voice", text_low_llm_id=primary.id, transcription_llm_id=stt.id,
                         text_low_reasoning_effort="none")
    backup = LlmProfile(label="Synthetic OpenAI Voice", text_low_llm_id=secondary.id)
    db.add_all([profile, backup])
    await db.flush()
    agent.agent_driver, agent.profile_id, agent.fallback_profile_id = "internal", profile.id, backup.id
    agent.voice = f"tts:{tts.id}"
    agent_id, owner_id, primary_id, secondary_id, backup_id = agent.id, owner.id, primary.id, secondary.id, backup.id
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    session = await conversation_service.start_session(
        agent_id=agent_id, connection_id=room.connection_id, transport_kind="internal", room_id=room.external_id,
        language="en", conversation_room_id=room.id,
    )
    session_id = session.id
    await db.commit()

    pcm = b"\x00\x18\x00\xe8" * (FRAME_BYTES // 4) * 15
    mp3 = _speech_mp3(pcm)
    prompt, answer = "Describe my synthetic paper kite.", "The paper kite has blue stripes."
    observed = []

    async def transcribe(request):
        assert request.headers["Authorization"] == "Bearer key-openai-api"
        assert pcm in await request.read()
        observed.append("stt")
        return web.json_response({"text": prompt})

    async def refuse(request):
        assert request.headers["Authorization"] == "Bearer key-mistral"
        body = await request.json()
        assert body["model"] == "mistral-small-2603" and body["stream"] is True
        observed.append("mistral-503")
        return web.json_response({"error": {"message": "Synthetic unavailability"}}, status=503)

    async def respond(request):
        assert request.headers["Authorization"] == "Bearer key-openai-api"
        body = await request.json()
        assert body["model"] == "gpt-4.1-mini" and body["stream"] is True
        observed.append("openai-responses")
        return web.Response(text=responses_sse({
            "id": "synthetic-openai-voice-ack", "object": "response", "created_at": 1,
            "model": "gpt-4.1-mini", "status": "completed",
            "output": [{"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                        "content": [{"type": "output_text", "text": answer, "annotations": []}]}],
            "usage": {"input_tokens": 9, "output_tokens": 6, "total_tokens": 15},
        }), content_type="text/event-stream")

    async def synthesize(request):
        assert request.headers["Authorization"] == "Bearer key-openai-api"
        body = await request.json()
        assert body["model"] == "mock-tts" and body["input"] == answer
        observed.append("tts")
        return web.Response(body=mp3, content_type="audio/mpeg")

    app = web.Application()
    app.router.add_post("/openai-api/v1/audio/transcriptions", transcribe)
    app.router.add_post("/openai-api/v1/audio/speech", synthesize)
    app.router.add_post("/mistral/v1/chat/completions", refuse)
    app.router.add_post("/openai-api/v1/responses", respond)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        engine = AgentVoiceEngine(
            transport=_Transport(), handle=object(), agent_id=agent_id, session_id=session_id,
            room_id=room.external_id, connection_id=room.connection_id, conversation_room_id=room.id,
            requester_user_id=owner_id, language="en", caller_external_id=f"user:{owner_id}",
        )
        await engine._respond(SpeechUtterance(pcm=pcm, duration_s=0.3, voiced_s=0.3, reason="silence"),
                              generation=0, turn_index=1)
    finally:
        await runner.cleanup()
    async with get_db_session() as observe:
        [round_] = list(await observe.scalars(select(ConversationRound).where(ConversationRound.voice_session_id == session_id)))
        assert round_.driver_code == "internal"
        calls = list(await observe.scalars(select(LLMCall).where(
            LLMCall.conversation_round_id == round_.id,
        ).order_by(LLMCall.created_at)))
        if find_spec("pydantic_ai") is None:
            assert round_.status == "FAILED" and "No module named 'pydantic_ai'" in round_.last_error
            assert observed == ["stt"] and not calls
        else:
            assert round_.status == "COMPLETED", (round_.last_error, observed)
            assert observed == ["stt", "mistral-503", "openai-responses", "tts"]
            rejected, completed = calls
            assert rejected.id != completed.id and rejected.llm_id == primary_id and rejected.status == "error"
            assert completed.llm_id == secondary_id and completed.status == "completed"
            assert (completed.fallback_from_llm_id, completed.fallback_profile_id) == (primary_id, backup_id)
            assert completed.fallback_reason and "503" in completed.fallback_reason
            assert completed.cost == pytest.approx(36 / 1_000_000)
