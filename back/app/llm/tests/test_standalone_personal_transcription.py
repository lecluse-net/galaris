"""Use the editor's normal multipart entry point on the Rust listener."""

import asyncio
import base64
import io
import wave
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import func, select

from app.chat.tests.test_standalone_dictation import _webm
from app.llm.budget_models import InferenceBudget
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.profile_models import LlmProfile, UserLlmPreferences
from app.llm.provider_models import LLM, LLMProvider
from app.messenger.models import File, Message
from core.http.tests.test_native_http import _standalone
from core.params.consts import Params
from core.params.models import Param
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util import get_encryption_service


PATH = "/api/llm/me/transcription"


def _wav():
    data = io.BytesIO()
    with wave.open(data, "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(16_000)
        file.writeframes(b"\x00\x18\x00\xe8" * 800)
    return data.getvalue()


@pytest.mark.asyncio
async def test_standalone_editor_dictation_uses_exact_profile_and_keeps_only_the_receipt(committed_database, unused_tcp_port):
    browser_audio = _webm()
    imported_audio = _wav()
    encoded = base64.b64encode(browser_audio).decode()
    password = "Synthetic editorial recording 71"
    suffix = uuid4().hex[:12]
    transcript = "Un texte dicté dans l’éditeur."
    async with committed_database.begin() as writer:
        user = User(email=f"dictation-{suffix}@example.com", language="en", is_active=True,
                    hashed_password=encrypt_password(password))
        writer.add(user)
        models = []
        for catalog, prefix, key, model_name in [
            ("openrouter", "api/v1", "synthetic-router-stt", "openai/whisper-large-v3"),
            ("openai-api", "v1", "synthetic-direct-stt", "gpt-4o-mini-transcribe"),
        ]:
            provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
            if provider is None:
                provider = LLMProvider(name=f"Synthetic {catalog} STT", catalog_code=catalog)
                writer.add(provider)
            provider.provider_type = "openai_compatible"
            provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/{prefix}"
            provider.api_key = get_encryption_service().encrypt(key)
            provider.is_active = True
            provider.configuration = {}
            await writer.flush()
            model = await writer.scalar(select(LLM).where(
                LLM.llm_provider_id == provider.id, LLM.llm_name == model_name, LLM.deleted_at.is_(None)
            ))
            if model is None:
                model = LLM(provider=provider, code=f"micro-{catalog}-{suffix}", label="Synthetic transcription",
                            llm_name=model_name, primary_capability="transcription", service_capabilities=["transcription"])
                writer.add(model)
            models.append(model)
        await writer.flush()
        default = LlmProfile(label="Synthetic shared model", transcription_llm_id=models[0].id)
        personal = LlmProfile(label="Synthetic local choice", transcription_llm_id=models[1].id)
        empty = LlmProfile(label="Synthetic deliberate incomplete profile")
        writer.add_all([default, personal, empty])
        await writer.flush()
        await writer.merge(Param(name=Params.LLM_PROFILE_ID, value=str(default.id)))
        writer.add(InferenceBudget(user_id=user.id))
        user_id, email, personal_id, empty_id = user.id, user.email, personal.id, empty.id
        router_model, direct_model = (model.id for model in models)
        counts = {table: await writer.scalar(select(func.count()).select_from(table))
                  for table in (Message, File, LLMProviderPermit)}

    calls = []
    started, release, closed = asyncio.Event(), asyncio.Event(), asyncio.Event()
    stage = "normal"

    async def router(request):
        assert request.headers["Authorization"] == "Bearer synthetic-router-stt"
        assert await request.json() == {"model": "openai/whisper-large-v3", "language": "fr",
                                       "input_audio": {"data": encoded, "format": "webm"}}
        calls.append("router")
        current = stage
        if current == "failure":
            return web.json_response({"debug": "opaque provider detail"}, status=503)
        if current == "silence":
            return web.json_response({"text": "  "})
        if current != "normal":
            started.set()
            try:
                while not release.is_set():
                    if request.transport is None or request.transport.is_closing():
                        closed.set()
                        return web.Response()
                    await asyncio.sleep(.02)
            except asyncio.CancelledError:
                closed.set()
                raise
        return web.json_response({"text": f"  {transcript}  ", "echo": encoded, "usage": {
            "prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5,
            "cost_details": {"upstream_inference_cost": "0.00125"}, "input_audio": encoded,
        }}, headers={"x-request-id": "synthetic-editor-router-receipt"})

    async def direct(request):
        assert request.headers["Authorization"] == "Bearer synthetic-direct-stt"
        data = await request.multipart()
        parts = {}
        while (part := await data.next()) is not None:
            parts[part.name] = bytes(await part.read())
            if part.name == "file":
                assert part.filename == "dictation.wav"
                assert part.headers["Content-Type"] == "audio/x-wav"
        assert parts == {"language": b"fr", "model": b"gpt-4o-mini-transcribe", "file": imported_audio}
        calls.append("direct")
        return web.json_response({"text": transcript, "usage": {"input_tokens": 5, "output_tokens": 3}},
                                 headers={"x-request-id": "synthetic-editor-direct-receipt"})

    async def receipts():
        async with committed_database() as reader:
            return list(await reader.scalars(select(LLMCall).where(
                LLMCall.requester_user_id == user_id, LLMCall.purpose == "audio.transcription"
            ).order_by(LLMCall.started_at, LLMCall.id)))

    app = web.Application()
    app.router.add_post("/api/v1/audio/transcriptions", router)
    app.router.add_post("/v1/audio/transcriptions", direct)
    runner = web.AppRunner(app, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with _standalone(settings.POSTGRES_DB) as native:
            login = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert login.status_code == 200, login.text
            mine = {"Authorization": f"Bearer {login.json()['access_token']}"}
            native.cookies.clear()

            async def post(*, headers=mine, audio=browser_audio, mime="audio/webm;codecs=opus", language="fr-Latn-FR", field="file"):
                return await native.post(PATH, headers=headers,
                                         data={"language": language}, files={field: ("local-secret.webm", audio, mime)})

            result = await post()
            assert result.status_code == 200, result.text
            assert result.json() == {"text": transcript}
            assert result.headers["Cache-Control"] == "no-store"
            assert calls == ["router"]
            trace = (await receipts())[0]
            assert trace.llm_id == router_model and trace.provider_code == "openrouter"
            assert trace.requester_user_id == trace.user_id == user_id
            assert trace.agent_id is trace.task_id is trace.conversation_round_id is None
            assert trace.status == "completed" and trace.response_text == transcript
            assert trace.upstream_request_id == "synthetic-editor-router-receipt"
            assert trace.inference_cost == pytest.approx(0.00125)
            assert trace.input_tokens == 2 and trace.output_tokens == 3
            assert trace.usage["audio_bytes"] == len(browser_audio)
            assert "input_audio" not in trace.usage and encoded not in trace.raw_response
            assert trace.request_messages == [{"role": "user", "content":
                f"Audio transcription request\nfilename: dictation.webm\nmime_type: audio/webm\nsize_bytes: {len(browser_audio)}\nlanguage: fr-Latn-FR"}]

            assert (await post(headers={})).status_code == 401
            assert (await post(audio=b"")).status_code == 400
            assert (await post(mime="image/png")).status_code == 400
            assert (await post(field="audio")).status_code == 422
            assert (await post(language="é" * 21)).status_code == 422
            assert (await post(audio=b"x" * (20 * 1024 * 1024 + 1))).status_code == 413
            assert len(await receipts()) == 1 and calls == ["router"]

            async with committed_database.begin() as writer:
                writer.add(UserLlmPreferences(user_id=user_id, profile_id=personal_id))
            assert (await post(audio=imported_audio, mime="audio/x-wav")).json() == {"text": transcript}
            direct_receipt = (await receipts())[1]
            assert direct_receipt.llm_id == direct_model and direct_receipt.provider_code == "openai-api"
            assert direct_receipt.upstream_request_id == "synthetic-editor-direct-receipt"
            async with committed_database.begin() as writer:
                preferences = await writer.scalar(select(UserLlmPreferences).where(UserLlmPreferences.user_id == user_id))
                preferences.profile_id = empty_id
            assert (await post()).status_code == 400
            assert calls == ["router", "direct"]
            async with committed_database.begin() as writer:
                preferences = await writer.scalar(select(UserLlmPreferences).where(UserLlmPreferences.user_id == user_id))
                preferences.profile_id = None
                (await writer.get(InferenceBudget, user_id)).session_limit = 0
            denied = await post()
            assert denied.status_code == 429 and denied.json()["detail"]["code"] == "inference_budget_exhausted"
            assert len(await receipts()) == 2 and calls == ["router", "direct"]
            async with committed_database.begin() as writer:
                (await writer.get(InferenceBudget, user_id)).session_limit = None

            stage = "failure"
            failed = await post()
            assert failed.status_code == 502 and "opaque provider detail" not in failed.text
            stage = "silence"
            assert (await post()).status_code == 502

            stage = "cancel"
            request = asyncio.create_task(post())
            try:
                await asyncio.wait_for(started.wait(), 5)
                request.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await request
                await asyncio.wait_for(closed.wait(), 5)
            finally:
                release.set()
            async with asyncio.timeout(5):
                while (await receipts())[-1].status == "running":
                    await asyncio.sleep(.02)
            assert (await receipts())[-1].status == "cancelled"
            started.clear()
            release.clear()

            stage = "profile-revocation"
            request = asyncio.create_task(post())
            try:
                await asyncio.wait_for(started.wait(), 5)
                async with committed_database.begin() as writer:
                    preferences = await writer.scalar(select(UserLlmPreferences).where(UserLlmPreferences.user_id == user_id))
                    preferences.profile_id = personal_id
            finally:
                release.set()
            assert (await asyncio.wait_for(request, 5)).status_code == 400
            async with committed_database.begin() as writer:
                preferences = await writer.scalar(select(UserLlmPreferences).where(UserLlmPreferences.user_id == user_id))
                preferences.profile_id = None
            started.clear()
            release.clear()

            stage = "account-revocation"
            request = asyncio.create_task(post())
            try:
                await asyncio.wait_for(started.wait(), 5)
                async with committed_database.begin() as writer:
                    (await writer.get(User, user_id)).is_active = False
            finally:
                release.set()
            rejected = await asyncio.wait_for(request, 5)
            assert rejected.status_code == 401 and transcript not in rejected.text
            assert calls == ["router", "direct", "router", "router", "router", "router", "router"]

        assert [trace.status for trace in await receipts()] == [
            "completed", "completed", "error", "error", "cancelled", "completed", "completed"
        ]
        async with committed_database.begin() as writer:
            for table, count in counts.items():
                assert await writer.scalar(select(func.count()).select_from(table)) == count
    finally:
        release.set()
        await runner.cleanup()
