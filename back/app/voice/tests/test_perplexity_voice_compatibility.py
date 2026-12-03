"""Show that the historical Voice inlet reaches the SDK for a real configuration."""

import builtins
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
async def test_historical_perplexity_voice_uses_its_catalogue_model(inference_db, monkeypatch, unused_tcp_port, responses_sse):
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    db = inference_db
    agent, owner, _ = await _scope(db)
    suffix = uuid4().hex

    async def provider(catalog, path):
        value = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
        if value is None:
            value = LLMProvider(name=f"Synthetic {catalog}", catalog_code=catalog)
            db.add(value)
        value.is_active = True
        value.base_url = f"http://127.0.0.1:{unused_tcp_port}/{path}/v1"
        value.api_key = get_encryption_service().encrypt(f"key-{catalog}")
        return value

    perplexity = await provider("perplexity", "perplexity")
    media = await provider("deepseek", "media")
    model_name = "openai/gpt-5.6-luna"
    model = LLM(code=f"perplexity-{suffix}", label="Synthetic Perplexity", provider=perplexity, llm_name=model_name)
    stt = LLM(code=f"stt-{suffix}", label="Synthetic STT", provider=media, llm_name="mock-stt",
              primary_capability="transcription", service_capabilities=["transcription"])
    tts = LLM(code=f"tts-{suffix}", label="Synthetic TTS", provider=media, llm_name="mock-tts",
              primary_capability="speech", service_capabilities=["speech"])
    db.add_all([model, stt, tts])
    await db.flush()
    profile = LlmProfile(label="Synthetic direct Agent API", text_low_llm_id=model.id, transcription_llm_id=stt.id,
                         text_low_reasoning_effort="none")
    db.add(profile)
    await db.flush()
    agent.agent_driver, agent.profile_id, agent.voice = "internal", profile.id, f"tts:{tts.id}"
    agent_id, owner_id, model_id = agent.id, owner.id, model.id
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
    transcript_calls, model_calls, speech_calls, sdk_imports = [], [], [], []

    async def transcribe(request):
        assert request.headers["Authorization"] == "Bearer key-deepseek"
        assert pcm in await request.read()
        transcript_calls.append(prompt)
        return web.json_response({"text": prompt})

    async def respond(request):
        body = await request.json()
        model_calls.append(body)
        assert request.headers["Authorization"] == "Bearer key-perplexity"
        assert body["model"] == model_name and body["stream"] is True
        return web.Response(text=responses_sse({
            "id": "synthetic-perplexity-voice-ack", "object": "response", "created_at": 1,
            "model": model_name, "status": "completed",
            "output": [{"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                        "content": [{"type": "output_text", "text": answer, "annotations": []}]}],
            "usage": {"input_tokens": 9, "output_tokens": 6, "total_tokens": 15,
                      "cost": {"currency": "USD", "total_cost": 0.00023}, "tool_calls_details": {}},
        }), content_type="text/event-stream")

    async def synthesize(request):
        assert request.headers["Authorization"] == "Bearer key-deepseek"
        body = await request.json()
        assert body["model"] == "mock-tts" and body["response_format"] == "mp3"
        speech_calls.append(body["input"])
        return web.Response(body=mp3, content_type="audio/mpeg")

    sdk_installed = find_spec("pydantic_ai") is not None
    actual_import = builtins.__import__

    def observe_import(name, *args, **kwargs):
        if name == "pydantic_ai" or name.startswith("pydantic_ai."):
            sdk_imports.append(name)
        return actual_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", observe_import)
    app = web.Application()
    app.router.add_post("/media/v1/audio/transcriptions", transcribe)
    app.router.add_post("/media/v1/audio/speech", synthesize)
    app.router.add_post("/perplexity/v1/responses", respond)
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
    assert transcript_calls == [prompt]
    assert sdk_imports
    async with get_db_session() as observe:
        [round_] = list(await observe.scalars(select(ConversationRound).where(ConversationRound.voice_session_id == session_id)))
        assert round_.driver_code == "internal"
        calls = list(await observe.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_.id)))
        if sdk_installed:
            assert round_.status == "COMPLETED", round_.last_error
            assert len(model_calls) == 1 and speech_calls == [answer]
            [wire] = model_calls
            assert isinstance(wire["input"], list)
            print("Legacy Perplexity request envelope", sorted(wire), [
                (item.get("type"), item.get("role"), type(item.get("content")).__name__) for item in wire["input"]
            ])
            [call] = calls
            assert call.llm_id == model_id and call.provider_code == "perplexity"
        else:
            assert round_.status == "FAILED" and "No module named 'pydantic_ai'" in round_.last_error
            assert not model_calls and not speech_calls and not calls
