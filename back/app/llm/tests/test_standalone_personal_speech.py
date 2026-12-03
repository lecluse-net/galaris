"""Qualify the editor's actual personal speech endpoint on the Rust listener."""

import asyncio
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import func, select

from app.llm.budget_models import InferenceBudget
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.personal_service import speech_chunk
from app.llm.profile_models import UserLlmPreferences
from app.llm.provider_models import LLM, LLMProvider
from app.messenger.models import File, Message
from app.voice.tests.test_native_pipeline import _speech_mp3
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util import get_encryption_service


PATH = "/api/llm/me/speech"


@pytest.mark.asyncio
async def test_standalone_editor_speech_preserves_chunks_quota_and_active_account(committed_database, unused_tcp_port):
    password = "Synthetic personal audio 38"
    suffix = uuid4().hex[:12]
    async with committed_database.begin() as writer:
        owner = User(email=f"speech-{suffix}@example.com", language="en", is_active=True,
                     hashed_password=encrypt_password(password))
        other = User(email=f"speech-other-{suffix}@example.com", language="en", is_active=True,
                     hashed_password=encrypt_password(password))
        writer.add_all([owner, other])
        provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic speech endpoint", catalog_code="openai-api")
            writer.add(provider)
        provider.provider_type = "openai_compatible"
        provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-personal-voice")
        provider.is_active = True
        voice = LLM(provider=provider, code=f"voice-tts-{suffix}", label="Synthetic speech model",
                    llm_name="gpt-4o-mini-tts", primary_capability="speech", service_capabilities=["speech"])
        writer.add(voice)
        await writer.flush()
        writer.add(UserLlmPreferences(user_id=owner.id, voice_llm_id=voice.id, voice_mode="tts"))
        writer.add(InferenceBudget(user_id=owner.id))
        email, other_email, owner_id, voice_id = owner.email, other.email, owner.id, voice.id
        files_before = await writer.scalar(select(func.count()).select_from(File))
        messages_before = await writer.scalar(select(func.count()).select_from(Message))

    html = (
        "<h1>À écouter &amp; à relire</h1><p>Une phrase &amp; une pause.<br>Reprise.</p>"
        "<ul><li>Première</li><li>Deuxième</li></ul>"
        "<table><tr><th>Entrée</th><th>Valeur</th></tr><tr><td>Microscope</td><td>42</td></tr></table>"
        "<p>" + "Texte synthétique 🌍. " * 140 + "Fin.</p>"
        '<script>ignored_script()</script><style>.secret{color:red}</style>'
    )
    mp3 = _speech_mp3(b"\x00\x18\x00\xe8" * 2400)
    bodies = []
    stage = "normal"
    entered, closed, release = asyncio.Event(), asyncio.Event(), asyncio.Event()

    async def speak(request):
        assert request.headers["Authorization"] == "Bearer synthetic-personal-voice"
        assert request.headers["Accept"] == "audio/mpeg"
        assert request.headers["Accept-Encoding"] == "identity"
        body = await request.json()
        assert body == {"model": "gpt-4o-mini-tts", "input": body["input"], "voice": "alloy",
                        "speed": 1.0, "response_format": "mp3"}
        assert "ignored_script" not in body["input"] and ".secret" not in body["input"]
        bodies.append(body["input"])
        mode = stage
        if mode == "normal":
            return web.Response(body=mp3, content_type="audio/mpeg")
        if mode == "failure":
            return web.json_response({"error": "synthetic private provider detail"}, status=503)
        reply = web.StreamResponse(headers={"Content-Type": "audio/mpeg"})
        await reply.prepare(request)
        await reply.write(mp3[:100])
        entered.set()
        try:
            while not release.is_set():
                if request.transport is None or request.transport.is_closing():
                    closed.set()
                    return reply
                await asyncio.sleep(.02)
            await reply.write(mp3[100:])
            await reply.write_eof()
            return reply
        except asyncio.CancelledError:
            closed.set()
            raise

    application = web.Application()
    application.router.add_post("/v1/audio/speech", speak)
    upstream = web.AppRunner(application, handler_cancellation=True)
    await upstream.setup()
    try:
        await web.TCPSite(upstream, "127.0.0.1", unused_tcp_port).start()
        async with _standalone(settings.POSTGRES_DB) as native:
            async def login(address):
                native.cookies.clear()
                response = await native.post("/api/auth/login-json", json={"email": address, "password": password})
                assert response.status_code == 200, response.text
                return {"Authorization": f"Bearer {response.json()['access_token']}"}

            async def post(headers, *, offset=0, source=html):
                return await native.post(PATH, headers=headers, json={"html": source, "offset": offset})

            mine = await login(email)
            expected, next_offset, done = speech_chunk(html, 0)
            assert not done
            first = await post(mine)
            assert first.status_code == 200, first.text
            assert first.headers["Content-Type"] == "audio/mpeg" and first.headers["Cache-Control"] == "no-store"
            assert first.content == mp3 and first.headers["X-Next-Offset"] == str(next_offset)
            assert first.headers["X-Speech-Done"] == "false" and bodies == [expected.strip()]
            second_text, last_offset, done = speech_chunk(html, next_offset)
            second = await post(mine, offset=next_offset)
            assert done and second.status_code == 200 and second.content == mp3
            assert second.headers["X-Next-Offset"] == str(last_offset) and second.headers["X-Speech-Done"] == "true"
            assert bodies == [expected.strip(), second_text.strip()]

            assert (await post(mine, offset=-1)).status_code == 422
            assert (await post(mine, offset=last_offset)).status_code == 400
            assert (await post(mine, source="<script>not a text fragment</script>")).status_code == 400
            assert (await post({})).status_code == 401
            other_credentials = await login(other_email)
            assert (await post(other_credentials)).status_code == 400
            assert len(bodies) == 2
            async with committed_database.begin() as writer:
                (await writer.get(InferenceBudget, owner_id)).session_limit = 0
            rejected = await post(mine)
            assert rejected.status_code == 429 and rejected.json()["detail"]["code"] == "inference_budget_exhausted"
            assert len(bodies) == 2
            async with committed_database.begin() as writer:
                (await writer.get(InferenceBudget, owner_id)).session_limit = None

            stage = "failure"
            failed = await post(mine)
            assert failed.status_code == 502 and "private provider detail" not in failed.text and len(bodies) == 3

            stage = "cancel"
            interrupted = asyncio.create_task(post(mine))
            try:
                await asyncio.wait_for(entered.wait(), 3)
                interrupted.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await interrupted
                await asyncio.wait_for(closed.wait(), 3)
                assert len(bodies) == 4
            finally:
                if not interrupted.done():
                    interrupted.cancel()
                    await asyncio.gather(interrupted, return_exceptions=True)

            stage = "revoked"
            entered.clear()
            pending = asyncio.create_task(post(mine))
            try:
                await asyncio.wait_for(entered.wait(), 3)
                async with committed_database.begin() as writer:
                    (await writer.get(User, owner_id)).is_active = False
                release.set()
                revoked = await pending
                assert revoked.status_code == 401 and revoked.headers["Content-Type"].startswith("application/json")
                assert len(bodies) == 5
                assert (await post(mine)).status_code == 401 and len(bodies) == 5
            finally:
                release.set()
                if not pending.done():
                    pending.cancel()
                    await asyncio.gather(pending, return_exceptions=True)
    finally:
        release.set()
        await upstream.cleanup()

    async with committed_database.begin() as writer:
        assert await writer.scalar(select(LLMCall.id).where(LLMCall.llm_id == voice_id)) is None
        assert await writer.scalar(select(func.count()).select_from(LLMProviderPermit)) == 0
        assert await writer.scalar(select(func.count()).select_from(File)) == files_before
        assert await writer.scalar(select(func.count()).select_from(Message)) == messages_before
