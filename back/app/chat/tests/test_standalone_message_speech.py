"""Play a published Chat message through the standalone HTTP and media paths."""

import asyncio
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import delete, func, select

from app.agent.models import Agent
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.profile_models import UserLlmPreferences
from app.llm.provider_models import LLM, LLMProvider
from app.messenger.models import File, Message, MessengerUser, Room, RoomUser
from app.voice.tests.test_native_pipeline import _speech_mp3
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges


@pytest.mark.asyncio
async def test_standalone_chat_plays_only_the_published_author_voice(committed_database, unused_tcp_port):
    suffix = uuid4().hex[:12]
    password = "Synthetic message playback 59"
    spoken = "Bonjour texte. Lisez la notice."
    markdown = "@task # **Bonjour** `texte`. 😀\n > Lisez [la notice](https://example.test).\n```\nsecret()\n```"
    async with committed_database.begin() as writer:
        author, owner, reader = await _scope(writer)
        for user in (owner, reader):
            user.email = user.email.replace("@example.test", "@example.com")
            user.hashed_password = encrypt_password(password)
            user.language = "en"
            await grant_privileges(writer, user.id, "CHAT_ACCESS", "CHAT_IMPERSONATE")
        connection = (await writer.scalars(select(Connection).where(Connection.agent_id == author.id))).one()
        provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic message speaker", catalog_code="openai-api")
            writer.add(provider)
        provider.provider_type = "openai_compatible"
        provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-author-voice")
        provider.is_active = True
        model = LLM(provider=provider, code=f"message-voice-{suffix}", label="Synthetic author model",
                    llm_name="gpt-4o-mini-tts", primary_capability="speech", service_capabilities=["speech"])
        personal = LLM(provider=provider, code=f"personal-voice-{suffix}", label="Synthetic personal preference",
                       llm_name="tts-1", primary_capability="speech", service_capabilities=["speech"])
        room = Room(connection_id=connection.id, external_id=f"visible-{suffix}", label="Playback",
                    conversation_type="text", kind="direct")
        elsewhere = Room(connection_id=connection.id, external_id=f"other-{suffix}", label="Other",
                         conversation_type="text", kind="direct")
        writer.add_all([model, personal, room, elsewhere])
        await writer.flush()
        author.voice = f"tts:{model.id}"
        writer.add(UserLlmPreferences(user_id=owner.id, voice_mode="tts", voice_llm_id=personal.id))
        peer = Agent(user_id=owner.id, title_id=author.title_id, code=f"pending-speaker-{suffix}",
                     first_name="Pending", last_name="Speaker", voice=f"tts:{model.id}", agent_driver="internal")
        unrelated = Agent(user_id=reader.id, title_id=author.title_id, code=f"other-speaker-{suffix}",
                          first_name="Other", last_name="Speaker", voice=f"tts:{model.id}", agent_driver="internal")
        writer.add_all([peer, unrelated])
        await writer.flush()
        human = MessengerUser(service_id=connection.service_id, external_id=f"user:{owner.id}",
                              display_name="Owner", galaris_user_id=owner.id)
        speaker = MessengerUser(service_id=connection.service_id, external_id=f"agent:{author.id}",
                                display_name="Author", is_ai=True, agent_id=author.id)
        pending_author = MessengerUser(service_id=connection.service_id, external_id=f"agent:{peer.id}",
                                      display_name="Pending", is_ai=True, agent_id=peer.id)
        blocked_author = MessengerUser(service_id=connection.service_id, external_id=f"agent:{unrelated.id}",
                                      display_name="Off scope", is_ai=True, agent_id=unrelated.id)
        writer.add_all([human, speaker, pending_author, blocked_author])
        await writer.flush()
        writer.add_all([RoomUser(room_id=room.id, user_id=member.id, role="owner" if member is human else "member")
                        for member in (human, speaker, pending_author, blocked_author)])
        writer.add_all([RoomUser(room_id=elsewhere.id, user_id=member.id, role="owner" if member is human else "member")
                        for member in (human, speaker)])

        def message(name, participant, body, location=room, *, draft=False):
            return Message(connection_id=connection.id, service_id=connection.service_id, platform="internal",
                           direction="inbound" if participant is human else "outbound", status="delivered",
                           remote_message_id=f"{suffix}-{name}", room_id=location.external_id,
                           messenger_room_id=location.id, sender_messenger_user_id=participant.id,
                           user_id=human.external_id, text=body,
                           metadata_={"sender_id": participant.external_id, "conversation_output_pending": draft})

        published = message("published", speaker, markdown)
        hidden = message("pending", pending_author, "Unpublished text", draft=True)
        foreign = message("elsewhere", speaker, "Other room text", elsewhere)
        by_human = message("human", human, "Human text")
        out_of_scope = message("unrelated", blocked_author, "Another author's text")
        no_text = message("empty", speaker, "   ")
        no_voice_text = message("markdown", speaker, "```code()``` 😀")
        too_long = message("too-long", speaker, "é" * 10_001)
        writer.add_all([published, hidden, foreign, by_human, out_of_scope, no_text, no_voice_text, too_long])
        await writer.flush()
        room_id, other_room_id, author_id, human_id = room.id, elsewhere.id, author.id, human.id
        hidden_id, foreign_id, human_message_id = hidden.id, foreign.id, by_human.id
        outside_id, message_id, blank_id, code_id, long_id = (
            out_of_scope.id, published.id, no_text.id, no_voice_text.id, too_long.id
        )
        no_dialogue_viewer = unrelated.id
        owner_email, reader_email, model_id, peer_id, personal_id = owner.email, reader.email, model.id, peer.id, personal.id
        counts = {
            table: await writer.scalar(select(func.count()).select_from(table))
            for table in (Message, File, LLMCall, LLMProviderPermit)
        }

    calls = []
    entered, release, closed = asyncio.Event(), asyncio.Event(), asyncio.Event()
    stage = "normal"
    mp3 = _speech_mp3(b"\x00\x18\x00\xe8" * 2400)

    async def speak(request):
        assert request.headers["Authorization"] == "Bearer synthetic-author-voice"
        assert request.headers["Accept"] == "audio/mpeg"
        payload = await request.json()
        assert payload == {"model": "gpt-4o-mini-tts", "voice": "alloy", "input": spoken,
                           "speed": 1.0, "response_format": "mp3"}
        calls.append(payload)
        if stage == "normal":
            return web.Response(body=mp3, content_type="audio/mpeg")
        if stage == "failure":
            return web.json_response({"debug": "opaque provider detail"}, status=503)
        response = web.StreamResponse(headers={"Content-Type": "audio/mpeg"})
        await response.prepare(request)
        await response.write(mp3[:100])
        entered.set()
        try:
            while not release.is_set():
                if request.transport is None or request.transport.is_closing():
                    closed.set()
                    return response
                await asyncio.sleep(.02)
            await response.write(mp3[100:])
            await response.write_eof()
            return response
        except asyncio.CancelledError:
            closed.set()
            raise

    app = web.Application()
    app.router.add_post("/v1/audio/speech", speak)
    upstream = web.AppRunner(app, handler_cancellation=True)
    await upstream.setup()
    try:
        await web.TCPSite(upstream, "127.0.0.1", unused_tcp_port).start()
        async with _standalone(settings.POSTGRES_DB) as native:
            async def login(email):
                native.cookies.clear()
                response = await native.post("/api/auth/login-json", json={"email": email, "password": password})
                assert response.status_code == 200, response.text
                return {"Authorization": f"Bearer {response.json()['access_token']}"}

            async def status(headers, *, room=room_id, **params):
                return await native.get(f"/api/chat/rooms/{room}/speech/status", headers=headers, params=params)

            async def play(headers, mid=message_id, *, room=room_id, language="fr-FR", **params):
                return await native.post(f"/api/chat/rooms/{room}/messages/{mid}/speech",
                                         headers=headers, params={"language": language, **params})

            mine, theirs = await login(owner_email), await login(reader_email)
            native.cookies.clear()
            available = await status(mine)
            assert available.status_code == 200, available.text
            assert available.json() == {"available_agent_ids": [author_id]}
            assert (await status(theirs)).status_code == 403
            assert (await status(theirs, agent_id=author_id)).status_code == 403
            delegated = await status(mine, agent_id=author_id)
            assert delegated.status_code == 200 and delegated.json() == available.json()
            assert (await status(mine, agent_id=0)).status_code == 422
            assert (await status({})).status_code == 401
            for missing in (hidden_id, outside_id, foreign_id, uuid4()):
                assert (await play(mine, missing)).status_code == 404
            assert (await play(mine, room=other_room_id)).status_code == 404
            for invalid in (human_message_id, blank_id, long_id):
                assert (await play(mine, invalid)).status_code == 422
            assert (await play(mine, code_id)).status_code == 502
            assert (await play(mine, language="01234567890")).status_code == 422
            assert (await play(theirs)).status_code == 403
            assert (await play(theirs, agent_id=no_dialogue_viewer)).status_code == 404
            assert (await play(theirs, agent_id=author_id)).status_code == 403
            assert calls == []

            # The selected viewer and its voice differ from the actual speaker.
            async with committed_database.begin() as writer:
                (await writer.get(Agent, peer_id)).voice = f"tts:{personal_id}"
            for params in ({}, {"agent_id": peer_id}):
                audio = await play(mine, **params)
                assert audio.status_code == 200, audio.text
                assert audio.content == mp3
                assert audio.headers["Content-Type"] == "audio/mpeg"
                assert audio.headers["Cache-Control"] == "private, no-store"
            assert len(calls) == 2
            async with committed_database.begin() as writer:
                (await writer.get(Agent, author_id)).voice = None
            assert (await status(mine)).json() == {"available_agent_ids": []}
            assert (await play(mine)).status_code == 503
            assert len(calls) == 2
            async with committed_database.begin() as writer:
                (await writer.get(Agent, author_id)).voice = f"tts:{personal_id}"
            assert (await status(mine)).json() == {"available_agent_ids": []}
            assert (await play(mine)).status_code == 501
            assert len(calls) == 2
            async with committed_database.begin() as writer:
                (await writer.get(Agent, author_id)).voice = f"tts:{model_id}"

            stage = "failure"
            failed = await play(mine)
            assert failed.status_code == 502 and "opaque provider detail" not in failed.text and len(calls) == 3

            stage = "cancel"
            playing = asyncio.create_task(play(mine))
            try:
                await asyncio.wait_for(entered.wait(), 4)
                playing.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await playing
                await asyncio.wait_for(closed.wait(), 4)
            finally:
                release.set()
            entered.clear()
            release.clear()

            stage = "unpublish"
            playing = asyncio.create_task(play(mine))
            try:
                await asyncio.wait_for(entered.wait(), 4)
                async with committed_database.begin() as writer:
                    source = await writer.get(Message, message_id)
                    source.metadata_ = {**source.metadata_, "conversation_output_pending": True}
            finally:
                release.set()
            rejected = await asyncio.wait_for(playing, 4)
            assert rejected.status_code == 404 and rejected.content != mp3
            async with committed_database.begin() as writer:
                source = await writer.get(Message, message_id)
                source.metadata_ = {**source.metadata_, "conversation_output_pending": False}
            entered.clear()
            release.clear()

            stage = "revoke"
            playing = asyncio.create_task(play(mine))
            try:
                await asyncio.wait_for(entered.wait(), 4)
                async with committed_database.begin() as writer:
                    await writer.execute(delete(RoomUser).where(RoomUser.room_id == room_id, RoomUser.user_id == human_id))
            finally:
                release.set()
            rejected = await asyncio.wait_for(playing, 4)
            assert rejected.status_code == 403 and rejected.content != mp3
            assert (await status(mine)).status_code == 403
            assert (await play(mine)).status_code == 403
            assert len(calls) == 6

        async with committed_database.begin() as writer:
            for table, count in counts.items():
                assert await writer.scalar(select(func.count()).select_from(table)) == count
    finally:
        release.set()
        await upstream.cleanup()
