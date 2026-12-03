"""Leave a historical Deep room through Composer, then get a real ordinary answer."""

import asyncio
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select, text

from app.chat.tests.test_native_facade import _scope
from app.chat.tests.test_standalone_room_write import ANSWER, MODEL, QUESTION, _hold_provider
from app.conversation.models import ConversationRound, ConversationRoundMessage, DeepRoomMode, DeepSession, DeepSubmission
from app.conversation.tests.standalone_site import configure_empty_normal_chat
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room
from app.messenger.models import Message, MessengerUser, RoomUser
from core.database import get_db_session
from core.socket.tests.test_socket_standalone import mounted_socket
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges
from tests.conftest import responses_sse  # noqa: F401


@pytest.mark.asyncio
async def test_standalone_deep_exit_preserves_pending_history_and_resumes_normal_chat(
    committed_database, unused_tcp_port_factory, responses_sse,
):
    password = "Synthetic dialogue exit fixture 74"
    port = unused_tcp_port_factory()
    async with get_db_session() as writer:
        agent, owner, outsider = await _scope(writer)
        for person in (owner, outsider):
            person.email = person.email.replace("@example.test", "@example.com")
            person.hashed_password = encrypt_password(password)
            await grant_privileges(writer, person.id, "CHAT_ACCESS", "CHAT_SEND")
        await configure_empty_normal_chat(writer, agent.id)
        await writer.execute(text("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
        provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic exit provider", catalog_code="openai-api")
            writer.add(provider)
        provider.base_url = f"http://127.0.0.1:{port}/v1"
        provider.is_active = True
        provider.api_key = get_encryption_service().encrypt("synthetic-exit-provider-key")
        await writer.flush()
        model = LLM(provider=provider, code=f"deep-exit-{uuid4().hex[:8]}", llm_name=MODEL,
                    label="Synthetic ordinary reply", cost_per_input_token=1, cost_per_output_token=2)
        writer.add(model)
        await writer.flush()
        profile = LlmProfile(label="Synthetic exit conversation profile", text_low_llm_id=model.id, decision_llm_id=None)
        writer.add(profile)
        await writer.flush()
        agent.profile_id = profile.id
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic Deep exit")
        assert room is not None
        room_id, agent_id, owner_id = room.id, agent.id, owner.id
        service_id = await writer.scalar(text("SELECT service_id FROM public.connections WHERE id=:id"),
                                         {"id": room.connection_id})
        human = await writer.scalar(select(MessengerUser).join(RoomUser, RoomUser.user_id == MessengerUser.id).where(
            RoomUser.room_id == room_id, RoomUser.role == "owner", MessengerUser.galaris_user_id == owner_id,
        ))
        assert human is not None
        earlier_text = "Synthetic historical request assigned earlier"
        historic = Message(connection_id=room.connection_id, service_id=service_id, platform="internal",
                           remote_message_id=str(uuid4()), direction="inbound", messenger_room_id=room_id,
                           messenger_user_id=human.id, sender_messenger_user_id=human.id,
                           user_id=human.external_id, requester_user_id=owner_id,
                           text=earlier_text, status="admitted")
        session = DeepSession(room_id=room_id, agent_id=agent_id, requester_user_id=owner_id,
                              driver_code="internal", target={"opaque":"synthetic previous driver selection"})
        writer.add_all([historic, session, DeepRoomMode(room_id=room_id, enabled=True)])
        await writer.flush()
        checkpoint = "synthetic previously encrypted checkpoint witness"
        waiting = DeepSubmission(message_id=historic.id, session_id=session.id, state="waiting_approval",
                                 last_sequence=7, encrypted_checkpoint=checkpoint)
        writer.add(waiting)
        await writer.flush()
        waiting_id, session_id = waiting.id, session.id
        identities = owner.email, outsider.email
        await writer.commit()

    route = f"/api/chat/rooms/{room_id}/messages"
    draft = f"/api/chat/rooms/{room_id}/draft"
    draft_id = uuid4()
    command = "\n  @DeEp  \t"
    turn = {"text":command, "text_format":"composer", "language":"en", "expected_deep":True,
            "client_message_id":str(draft_id), "draft_revision":1, "draft_file_keys":[]}
    original_draft = {"client_message_id":str(draft_id), "text":command,
                      "files":[], "resources":[], "effort":2, "topic_id":None, "reply_to_message_id":None}

    async with (
        _hold_provider(port, responses_sse) as (requests, seen, release),
        mounted_socket("--conversation-scheduler") as (_, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=7, trust_env=False) as native,
    ):
        async def token(email):
            native.cookies.clear()
            opened = await native.post("/api/auth/login-json", json={"email":email, "password":password})
            assert opened.status_code == 200, opened.text
            return {"Authorization":f"Bearer {opened.json()['access_token']}"}

        actor, other = [await token(email) for email in identities]
        native.cookies.clear()
        async with committed_database.begin() as writer:
            assert (await writer.get(DeepRoomMode, room_id)).enabled is True
        saved = await native.put(draft, headers=actor, json={
            "expected_revision":0, "mutation_key":str(uuid4()), "content":original_draft,
        })
        assert saved.status_code == 200, saved.text
        assert (await native.post(route, json=turn, headers=other)).status_code == 403
        left, retry = await asyncio.gather(*(native.post(route, json=turn, headers=actor) for _ in range(2)))
        assert left.status_code == retry.status_code == 201, (left.text, retry.text)
        assert left.json() == retry.json()
        command_id = UUID(left.json()["id"])

        stale = await native.post(route, headers=actor, json={
            "text":"@deep", "text_format":"composer", "expected_deep":True, "client_message_id":str(uuid4()),
        })
        assert stale.status_code == 409 and stale.json()["detail"]["deep_enabled"] is False
        for disabled in ("@deep", "@deep Synthetic new work"):
            refused = await native.post(route, headers=actor, json={
                "text":disabled, "expected_deep":False, "client_message_id":str(uuid4()),
            })
            assert refused.status_code == 501, refused.text
        assert requests == []
        assert (await native.get(draft, headers=actor)).json()["content"] is None

        async with committed_database.begin() as writer:
            assert (await writer.get(DeepRoomMode, room_id)).enabled is False
            receipt = await writer.scalar(select(DeepSubmission).where(
                DeepSubmission.message_id == command_id, DeepSubmission.state == "toggle",
            ))
            assert receipt is not None and receipt.session_id is None and receipt.last_sequence == 0
            saved_input = await writer.scalar(select(Message).where(Message.id == command_id))
            assert saved_input.text == command and saved_input.metadata_["chat_composer_text_format"] == "composer"
            assert saved_input.metadata_["chat_expected_deep"] is True and saved_input.status == "admitted"
            assert await writer.scalar(select(ConversationRound.id).where(ConversationRound.room_id == room_id)) is None
            still_waiting = await writer.get(DeepSubmission, waiting_id)
            assert (still_waiting.state, still_waiting.session_id, still_waiting.encrypted_checkpoint,
                    still_waiting.last_sequence, still_waiting.stop_requested) == (
                        "waiting_approval", session_id, checkpoint, 7, False,
                    )
            assert (await writer.get(DeepSession, session_id)).closed_at is None

        ordinary_request = {
            "text":QUESTION, "text_format":"composer", "expected_deep":False,
            "language":"en", "client_message_id":str(uuid4()),
        }
        blocked = await native.post(route, headers=actor, json=ordinary_request)
        assert blocked.status_code == 501, blocked.text
        assert requests == []
        async with committed_database.begin() as writer:
            assert await writer.scalar(select(Message.id).where(
                Message.remote_message_id == ordinary_request["client_message_id"],
            )) is None
            assert await writer.scalar(select(ConversationRound.id).where(ConversationRound.room_id == room_id)) is None
            still_waiting = await writer.get(DeepSubmission, waiting_id)
            assert still_waiting is not None and still_waiting.state == "waiting_approval"
            # Represent the original worker settling its historical work.
            # Neither leaving Deep nor the ordinary worker can do this for it.
            still_waiting.state = "cancelled"
        ordinary = await native.post(route, headers=actor, json=ordinary_request)
        assert ordinary.status_code == 201, ordinary.text
        await asyncio.wait_for(seen.wait(), 10)
        release.set()
        async with asyncio.timeout(12):
            while True:
                async with committed_database.begin() as writer:
                    delivered = await writer.scalar(select(Message.text).join(
                        ConversationRoundMessage, Message.id == ConversationRoundMessage.message_id,
                    ).join(ConversationRound).where(
                        ConversationRound.room_id == room_id, ConversationRoundMessage.role == "output",
                        ConversationRound.status == "SUCCEEDED",
                    ))
                    if delivered is not None:
                        calls = list(await writer.scalars(select(LLMCall).where(LLMCall.agent_id == agent_id)))
                        break
                await asyncio.sleep(.075)
        assert delivered == ANSWER and len(calls) == len(requests) == 1
        assert calls[0].purpose == "conversation.text" and calls[0].status == "completed"
        assert QUESTION in str(requests[0]["input"])
        assert earlier_text in str(requests[0]["input"])
        assert "@DeEp" not in str(requests[0]["input"])
        assert "Current pinned Topic:" not in str(requests[0]["input"])
        async with committed_database.begin() as writer:
            assert (await writer.get(DeepSession, session_id)).closed_at is None
            assert (await writer.get(DeepSubmission, waiting_id)).state == "cancelled"
