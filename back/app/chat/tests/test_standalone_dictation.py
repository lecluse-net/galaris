"""The browser's multipart dictation contract on the isolated Rust HTTP listener."""

import asyncio
import io
from uuid import uuid4

import av
import pytest
from aiohttp import web
from sqlalchemy import delete, func, select

from app.agent.models import Agent
from app.chat.tests.test_native_facade import _scope
from app.llm import LLMCallPurpose, LlmProfile
from app.llm.budget_models import InferenceBudget
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room
from app.messenger.models import File, Message, MessengerUser, RoomUser
from core.database import get_db_session
from core.http.tests.test_native_http import _standalone
from core.params.consts import Params
from core.params.models import Param
from core.settings import settings
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges


def _webm() -> bytes:
    output = io.BytesIO()
    frame = av.AudioFrame(format="s16", layout="mono", samples=960)
    frame.planes[0].update(b"\x00\x18\x00\xe8" * 480)
    frame.sample_rate = 48_000
    with av.open(output, mode="w", format="webm") as container:
        stream = container.add_stream("libopus", rate=48_000)
        stream.layout = "mono"
        for packet in stream.encode(frame) + stream.encode(None):
            container.mux(packet)
    return output.getvalue()


@pytest.mark.asyncio
async def test_standalone_dictation_transcribes_only_for_the_authorized_room(committed_database, unused_tcp_port):
    password = "Synthetic microphone 47"
    recording = _webm()
    async with get_db_session() as db:
        agent, owner, stranger = await _scope(db)
        for user in (owner, stranger):
            user.email = user.email.replace("@example.test", "@example.com")
            user.hashed_password = encrypt_password(password)
            await grant_privileges(db, user.id, "CHAT_SEND")
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic dictation endpoint", catalog_code="openai-api")
            db.add(provider)
        provider.is_active = True
        provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-browser-dictation")
        suffix = uuid4().hex
        dialogue = LLM(code=f"dictation-agent-{suffix}", label="Synthetic agent STT", llm_name="gpt-4o-mini-transcribe",
                       primary_capability="transcription", service_capabilities=["transcription"], provider=provider)
        default = LLM(code=f"dictation-default-{suffix}", label="Synthetic default STT", llm_name="whisper-1",
                      primary_capability="transcription", service_capabilities=["transcription"], provider=provider)
        db.add_all([dialogue, default])
        await db.flush()
        own_profile = LlmProfile(label="Synthetic personal profile", transcription_llm_id=dialogue.id)
        instance_profile = LlmProfile(label="Synthetic instance profile", transcription_llm_id=default.id)
        db.add_all([own_profile, instance_profile])
        await db.flush()
        agent.profile_id = own_profile.id
        await db.merge(Param(name=Params.LLM_PROFILE_ID, value=str(instance_profile.id)))
        owner_id, agent_id, profile_id = owner.id, agent.id, own_profile.id
        dialogue_id, default_id = dialogue.id, default.id
        email, stranger_email = owner.email, stranger.email
    async with get_db_session():
        room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    path = f"/api/chat/rooms/{room.id}/dictation"
    async with committed_database.begin() as writer:
        member_id = await writer.scalar(select(MessengerUser.id).join(RoomUser, RoomUser.user_id == MessengerUser.id).where(
            RoomUser.room_id == room.id, MessengerUser.external_id == f"user:{owner_id}",
        ))
        assert member_id is not None
        file_count = await writer.scalar(select(func.count()).select_from(File))

    calls = []
    in_flight = asyncio.Event()
    release = asyncio.Event()

    async def transcribe(request):
        assert request.headers["Authorization"] == "Bearer synthetic-browser-dictation"
        data = await request.multipart()
        received = {}
        while (part := await data.next()) is not None:
            content = bytes(await part.read())
            if part.name == "file":
                assert part.filename == "dictation.webm"
                assert part.headers["Content-Type"] == "audio/webm"
                assert content == recording
            received[part.name] = content
        assert set(received) == {"language", "model", "file"} and received["language"] == b"fr"
        calls.append(received["model"])
        if len(calls) == 3:
            in_flight.set()
            await release.wait()
        return web.json_response({"text": "  Brouillon synthétique.  "}, headers={"x-request-id": "synthetic-stt-receipt"})

    app = web.Application()
    app.router.add_post("/v1/audio/transcriptions", transcribe)
    runner = web.AppRunner(app, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with _standalone(settings.POSTGRES_DB) as native:
            async def login(address):
                native.cookies.clear()
                response = await native.post("/api/auth/login-json", json={"email": address, "password": password})
                assert response.status_code == 200, response.text
                return {"Authorization": f"Bearer {response.json()['access_token']}"}

            async def post(headers, *, audio=recording, mime="audio/webm;codecs=opus", language="fr-FR"):
                return await native.post(path, headers=headers, data={"language": language},
                                         files={"audio": ("dictation.webm", audio, mime)})

            mine = await login(email)
            response = await post(mine)
            assert response.status_code == 200 and response.json() == {"text": "Brouillon synthétique."}, response.text
            assert calls == [b"gpt-4o-mini-transcribe"]
            stranger_headers = await login(stranger_email)
            assert (await post(stranger_headers)).status_code == 403
            assert (await post(mine, mime="image/png")).status_code == 415
            assert (await post(mine, audio=b"")).status_code == 422
            assert (await post(mine, language="x-too-long-locale")).status_code == 422
            assert (await post(mine, audio=b"x" * 2_000_001)).status_code == 413
            assert calls == [b"gpt-4o-mini-transcribe"]

            async with committed_database.begin() as writer:
                (await writer.get(LlmProfile, profile_id)).transcription_llm_id = None
            missing = await post(mine)
            assert missing.status_code == 503 and missing.json() == {"detail": "Voice transcription is not configured."}
            assert calls == [b"gpt-4o-mini-transcribe"]
            async with committed_database.begin() as writer:
                (await writer.get(Agent, agent_id)).profile_id = None
            response = await post(mine)
            assert response.status_code == 200 and response.json() == {"text": "Brouillon synthétique."}, response.text
            assert calls == [b"gpt-4o-mini-transcribe", b"whisper-1"]

            async with committed_database.begin() as writer:
                quota = await writer.get(InferenceBudget, owner_id)
                assert quota is not None
                quota.session_limit = 0
            budget = await post(mine)
            assert budget.status_code == 429 and budget.json()["detail"]["code"] == "inference_budget_exhausted"
            assert calls == [b"gpt-4o-mini-transcribe", b"whisper-1"]
            async with committed_database.begin() as writer:
                (await writer.get(InferenceBudget, owner_id)).session_limit = None
            pending = asyncio.create_task(post(mine))
            try:
                await asyncio.wait_for(in_flight.wait(), timeout=3)
                async with committed_database.begin() as writer:
                    await writer.execute(delete(RoomUser).where(RoomUser.room_id == room.id, RoomUser.user_id == member_id))
                release.set()
                revoked = await pending
                assert revoked.status_code == 403 and "Brouillon synthétique" not in revoked.text
            finally:
                release.set()
                if not pending.done():
                    pending.cancel()
                    await asyncio.gather(pending, return_exceptions=True)
            assert (await post(mine)).status_code == 403
            assert calls == [b"gpt-4o-mini-transcribe", b"whisper-1", b"whisper-1"]
    finally:
        await runner.cleanup()

    async with committed_database.begin() as writer:
        receipts = list(await writer.scalars(select(LLMCall).where(
            LLMCall.agent_id == agent_id, LLMCall.purpose == LLMCallPurpose.AUDIO_TRANSCRIPTION,
        ).order_by(LLMCall.started_at)))
        assert [receipt.llm_id for receipt in receipts] == [dialogue_id, default_id, default_id]
        assert all(receipt.status == "completed" and receipt.requester_user_id == receipt.user_id == owner_id
                   and receipt.upstream_request_id == "synthetic-stt-receipt" and receipt.conversation_round_id is None
                   and receipt.usage["audio_bytes"] == len(recording) for receipt in receipts)
        assert await writer.scalar(select(func.count()).select_from(Message).where(Message.messenger_room_id == room.id)) == 0
        assert await writer.scalar(select(func.count()).select_from(File)) == file_count
