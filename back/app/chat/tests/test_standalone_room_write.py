"""One ordinary Composer submission, one model request, one durable answer."""

import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
from uuid import uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import delete, select, text

from app.chat.tests.test_native_facade import _scope
from app.conversation.models import ConversationRound, ConversationRoundMessage
from app.conversation.tests.standalone_site import configure_empty_normal_chat
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room
from app.messenger.models import Message, RoomUser
from app.topic import Topic
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.params.models import Param
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401


MODEL = "gpt-4o-synthetic-composer"
QUESTION = "The synthetic ledger records blue petals."
ANSWER = "The blue petals have been noted."
MESSAGE, PERSONAL, ACTIVITY = "chat.message", "chat.personal_message", "chat.activity"


async def _watch(stack, endpoint, credential, events):
    client = Client()
    for event in events:
        client.socket.on(event, lambda payload, event=event: client.events.put_nowait((event, payload)))
    auth = {"token": credential["Authorization"].removeprefix("Bearer "), "events": events}
    return await stack.enter_async_context(client.connect(endpoint, auth, ["websocket"]))


async def _chat_signals(client, room, round_id, message, *, message_event=MESSAGE, activity=True, personal=True):
    expected = {(message_event, (("is_new", True), ("message_id", message),
                                ("personal_room", personal), ("room_id", str(room))))}
    if activity:
        expected.add((ACTIVITY, (("room_id", str(room)), ("round_id", str(round_id)))))
    actual = set()
    for _ in expected:
        signal, payload = await asyncio.wait_for(client.events.get(), timeout=5)
        assert set(payload) == {"data"}
        actual.add((signal, tuple(sorted(payload["data"].items()))))
    assert actual == expected


@asynccontextmanager
async def _hold_provider(port, make_sse):
    seen, release = asyncio.Event(), asyncio.Event()
    requests = []

    async def responses(request):
        requests.append(await request.json())
        seen.set()
        await release.wait()
        return web.Response(content_type="text/event-stream", text=make_sse({
            "id": "resp-synthetic-composer", "object": "response", "status": "completed", "model": MODEL,
            "output": [{"id": "synthetic-composer-message", "type": "message", "role": "assistant",
                        "status": "completed", "content": [{"type": "output_text", "text": ANSWER}]}],
            "usage": {"input_tokens": 9, "output_tokens": 6, "total_tokens": 15},
        }))

    app = web.Application()
    app.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(app, shutdown_timeout=.5)
    await runner.setup()
    await web.TCPSite(runner, "127.0.0.1", port).start()
    try:
        yield requests, seen, release
    finally:
        release.set()
        await runner.cleanup()


@pytest.mark.asyncio
async def test_standalone_chat_post_commits_message_and_round_once(
    committed_database, unused_tcp_port_factory, responses_sse,
):
    password = "Synthetic Chat journal workshop 56"
    provider_port = unused_tcp_port_factory()
    async with get_db_session() as writer:
        agent, owner, stranger = await _scope(writer)
        permissions = list(await writer.scalars(select(Privilege).where(
            Privilege.code.in_(("CHAT_ACCESS", "CHAT_SEND", "TOPIC_ACCESS")),
        )))
        assert len(permissions) == 3
        role = Role(code=f"fixture-standalone-chat-post-{uuid4().hex[:8]}", privileges=permissions)
        review_role = Role(code=f"fixture-standalone-chat-review-{uuid4().hex[:8]}", privileges=permissions)
        writer.add_all([role, review_role])
        owner.hashed_password = stranger.hashed_password = encrypt_password(password)
        owner.email = owner.email.replace("@example.test", "@example.com")
        stranger.email = stranger.email.replace("@example.test", "@example.com")
        await writer.flush()
        writer.add_all([
            Assignment(user_id=owner.id, role_id=role.id, is_default=True),
            Assignment(user_id=stranger.id, role_id=review_role.id, is_default=True),
        ])
        await configure_empty_normal_chat(writer, agent.id)
        await writer.execute(text("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
        topic = Topic(title=f"Synthetic Composer topic {uuid4().hex[:8]}")
        writer.add(topic)
        await writer.flush()
        provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic Composer provider", catalog_code="openai-api")
            writer.add(provider)
        provider.base_url = f"http://127.0.0.1:{provider_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-secret")
        provider.is_active = True
        model = LLM(provider=provider, llm_name=MODEL, code="standalone-composer",
                    label="Synthetic Composer", cost_per_input_token=1, cost_per_output_token=2)
        writer.add(model)
        await writer.flush()
        profile = LlmProfile(label="Synthetic Composer", text_low_llm_id=model.id, decision_llm_id=None)
        writer.add(profile)
        await writer.flush()
        agent.profile_id = profile.id
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id,
                                          label="Synthetic ledger room", topic_id=topic.id)
        other = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id,
                                           label="Synthetic other room", topic_id=topic.id)
        assert room is not None and other is not None
        identities = owner.email, stranger.email
        requester, review_role_id = owner.id, review_role.id
        room_id, other_id, connection_id = room.id, other.id, room.connection_id
        await writer.commit()

    client_id = str(uuid4())
    submit_path = f"/api/chat/rooms/{room_id}/messages"
    draft_path = f"/api/chat/rooms/{room_id}/draft"
    plain = {"client_message_id": client_id, "text": f" {QUESTION}  ", "topic_id": None,
             "text_format": "composer_with_topic", "expected_deep": False, "language": "en",
             "draft_revision": 1, "draft_file_keys": []}

    async def links():
        async with committed_database.begin() as writer:
            return (await writer.execute(
                select(Message, ConversationRound, ConversationRoundMessage)
                .join(ConversationRoundMessage, ConversationRoundMessage.message_id == Message.id)
                .join(ConversationRound, ConversationRound.id == ConversationRoundMessage.round_id)
                .where(Message.messenger_room_id == room_id)
                .order_by(ConversationRoundMessage.role, ConversationRoundMessage.sequence),
            )).all()

    async with (
        _hold_provider(provider_port, responses_sse) as (requests, seen, release),
        mounted_socket("--conversation-scheduler") as (_, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False) as native,
        AsyncExitStack() as sockets,
    ):
        async def token(email):
            native.cookies.clear()
            opened = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert opened.status_code == 200, opened.text
            return {"Authorization": f"Bearer {opened.json()['access_token']}"}

        actor, other_actor = [await token(email) for email in identities]
        badge_actor = await token(identities[0])
        native.cookies.clear()
        catalogue = await native.get(f"/api/chat/rooms/{room_id}/commands", headers=actor)
        assert catalogue.status_code == 200 and catalogue.json() == {
            "commands": ["task", "exec", "plan", "standard", "high", "effort", "approve", "deep"],
        }
        content = {"client_message_id": client_id, "text": plain["text"], "files": [], "resources": [],
                   "effort": 2, "topic_id": None, "reply_to_message_id": None}
        saved = await native.put(draft_path, headers=actor, json={
            "expected_revision": 0, "mutation_key": str(uuid4()), "content": content,
        })
        assert saved.status_code == 200 and saved.json() == {"revision": 1, "content": content}
        assert (await native.post(submit_path, headers=other_actor, json=plain)).status_code == 403
        joined = await _watch(sockets, endpoint, actor, [MESSAGE, ACTIVITY])
        badge = await _watch(sockets, endpoint, badge_actor, [PERSONAL, ACTIVITY])
        reviewer = await _watch(sockets, endpoint, other_actor, [MESSAGE, ACTIVITY, PERSONAL])
        wire_room = f"ChatRoom:{room_id}"
        assert await joined.call("room.join", room=wire_room) is True
        assert await reviewer.call("room.join", room=wire_room) is False
        await expect_listener(endpoint, "socket_chat_listener")
        # A connected reviewer gains and later loses the relevant privilege
        # without obtaining a new token or leaving the Socket.IO room.
        async with committed_database.begin() as writer:
            await writer.execute(text("""
                INSERT INTO public.role_privileges (role_id, privilege_id)
                SELECT :role, id FROM public.privileges
                WHERE code IN ('CHAT_IMPERSONATE','AGENT_MANAGE_ALL')
            """), {"role": review_role_id})
        assert await reviewer.call("room.join", room=wire_room) is True
        assert (await native.post(submit_path, headers=actor, json={
            **plain, "resource_uris": [f"document://{uuid4()}"],
        })).status_code == 501
        mode = await native.post(submit_path, headers=actor, json={**plain, "expected_deep": True})
        assert mode.status_code == 409 and mode.json()["detail"]["deep_enabled"] is False
        async with committed_database.begin() as writer:
            await writer.merge(Param(name="MEMORY_CONTEXT_ENABLED", value="true"))
        unsupported = await native.post(submit_path, headers=actor, json=plain)
        assert unsupported.status_code == 501, unsupported.text
        assert requests == [] and await links() == []
        assert (await native.get(draft_path, headers=actor)).json() == saved.json()
        async with committed_database.begin() as writer:
            assert await writer.scalar(select(Message.id).where(Message.messenger_room_id == room_id)) is None
            assert await writer.scalar(select(ConversationRound.id).where(ConversationRound.room_id == room_id)) is None
            await writer.merge(Param(name="MEMORY_CONTEXT_ENABLED", value="false"))
            gated = await writer.execute(text("""
                UPDATE public.connection_function_state SET state='ask'
                WHERE connection_id=:connection AND function_name='messenger_list_rooms'
            """), {"connection": connection_id})
            assert gated.rowcount == 1
        ask = await native.post(submit_path, headers=actor, json=plain)
        assert ask.status_code == 501, ask.text
        assert requests == [] and await links() == []
        assert (await native.get(draft_path, headers=actor)).json() == saved.json()
        async with committed_database.begin() as writer:
            assert await writer.scalar(select(Message.id).where(Message.messenger_room_id == room_id)) is None
            assert await writer.scalar(select(ConversationRound.id).where(ConversationRound.room_id == room_id)) is None
            await writer.execute(text("""
                UPDATE public.connection_function_state SET state='disabled'
                WHERE connection_id=:connection AND function_name='messenger_list_rooms'
            """), {"connection": connection_id})

        # Fail at commit, after all tentative writes and the PG notification.
        # Nothing from that transaction should escape to any live socket.
        async with committed_database.begin() as writer:
            await writer.execute(text("""
                CREATE FUNCTION public.fixture_chat_abort_input_link() RETURNS trigger
                LANGUAGE plpgsql AS $$ BEGIN
                    RAISE EXCEPTION 'synthetic input-link failure';
                END; $$;
            """))
            await writer.execute(text("""
                CREATE CONSTRAINT TRIGGER fixture_chat_abort_input_link AFTER INSERT ON public.conversation_round_messages
                DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.fixture_chat_abort_input_link();
            """))
        try:
            failed = await native.post(submit_path, headers=actor, json=plain)
            assert failed.status_code == 500, failed.text
            assert requests == []
            assert (await native.get(draft_path, headers=actor)).json() == saved.json()
            async with committed_database.begin() as writer:
                assert await writer.scalar(select(Message.id).where(Message.messenger_room_id == room_id)) is None
                assert await writer.scalar(select(ConversationRound.id).where(ConversationRound.room_id == room_id)) is None
            await asyncio.gather(joined.expect_no_event(), badge.expect_no_event(), reviewer.expect_no_event())
        finally:
            async with committed_database.begin() as writer:
                await writer.execute(text("DROP TRIGGER fixture_chat_abort_input_link ON public.conversation_round_messages"))
                await writer.execute(text("DROP FUNCTION public.fixture_chat_abort_input_link()"))

        results = await asyncio.gather(*(native.post(submit_path, headers=actor, json=plain) for _ in range(2)))
        assert [response.status_code for response in results] == [201, 201], [response.text for response in results]
        receipt = results[0].json()
        assert results[1].json() == receipt
        assert receipt["external_id"] == client_id and receipt["room_id"] == str(room_id)
        assert receipt["is_mine"] and receipt["status"] == "admitted" and receipt["text"] == QUESTION
        assert receipt["sender"]["galaris_user_id"] == requester
        assert (await native.get(draft_path, headers=actor)).json() == {"revision": 2, "content": None}
        [(message, round_, link)] = await links()
        assert round_.requester_user_id == requester and message.requester_user_id == requester
        assert message.contact_memory_item_id is not None
        assert round_.contact_memory_item_id == message.contact_memory_item_id
        assert round_.status in {"FROZEN", "CLAIMED", "RUNNING"} and not round_.response_only
        assert link.role == "input" and link.sequence == 1
        round_id = round_.id
        await _chat_signals(joined, room_id, round_id, receipt["id"])
        await _chat_signals(badge, room_id, round_id, receipt["id"], message_event=PERSONAL, activity=False)
        await _chat_signals(reviewer, room_id, round_id, receipt["id"], personal=False)
        await asyncio.gather(joined.expect_no_event(), badge.expect_no_event(), reviewer.expect_no_event())

        contradictory = await native.post(submit_path, headers=actor, json={**plain, "text": "Different payload"})
        foreign = await native.post(f"/api/chat/rooms/{other_id}/messages", headers=actor, json=plain)
        assert contradictory.status_code == foreign.status_code == 409
        new_draft = {**content, "client_message_id": str(uuid4()), "text": "Keep this newer unsent input"}
        new = await native.put(draft_path, headers=actor, json={
            "expected_revision": 2, "mutation_key": str(uuid4()), "content": new_draft,
        })
        assert new.status_code == 200 and new.json()["revision"] == 3
        identical = await native.post(submit_path, headers=actor, json=plain)
        assert identical.status_code == 201 and identical.json() == receipt
        assert (await native.get(draft_path, headers=actor)).json() == new.json()

        await asyncio.wait_for(seen.wait(), timeout=12)
        assert len(requests) == 1 and requests[0]["model"] == MODEL and not requests[0].get("tools")
        assert requests[0]["input"][-1] == {"role": "user", "content": QUESTION}
        before = await native.get(submit_path, headers=actor)
        assert [item["id"] for item in before.json()["items"]] == [receipt["id"]]
        await asyncio.gather(joined.expect_no_event(), badge.expect_no_event(), reviewer.expect_no_event())
        async with committed_database.begin() as writer:
            await writer.execute(text("""
                DELETE FROM public.role_privileges WHERE role_id=:role AND privilege_id=(
                    SELECT id FROM public.privileges WHERE code='CHAT_IMPERSONATE')
            """), {"role": review_role_id})
        assert await reviewer.call("room.join", room=wire_room) is False
        release.set()
        # Socket.IO is the completion barrier, not a polling or emission mock.
        terminal, payload = await asyncio.wait_for(badge.events.get(), timeout=12)
        assert terminal == PERSONAL and payload["data"]["is_new"] is True
        assert payload["data"]["room_id"] == str(room_id) and payload["data"]["personal_room"] is True
        answer_id = payload["data"]["message_id"]
        await _chat_signals(joined, room_id, round_id, answer_id)
        await asyncio.gather(joined.expect_no_event(), badge.expect_no_event(), reviewer.expect_no_event())
        listing = await native.get(submit_path, headers=actor)
        assert listing.status_code == 200, listing.text
        inquiry, answer = listing.json()["items"]
        assert answer["id"] == answer_id
        assert inquiry["id"] == receipt["id"] and answer["text"] == ANSWER and answer["reply_to"] == client_id
        assert answer["direction"] == "outbound" and not answer["is_mine"]
        activity = await native.get(f"/api/chat/rooms/{room_id}/activity", headers=actor)
        assert activity.status_code == 200
        [projected] = activity.json()["items"]
        assert projected["id"] == str(round_id) and projected["response_message_id"] == answer["id"]
        assert projected["status"] == "SUCCEEDED" and not projected["response_only"]
        async with committed_database.begin() as writer:
            [call] = (await writer.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
            assert (call.status, call.upstream_request_id) == ("completed", "resp-synthetic-composer")
        assert len(requests) == 1

        async with committed_database.begin() as writer:
            await writer.execute(delete(RoomUser).where(RoomUser.room_id == room_id, RoomUser.role == "owner"))
        assert (await native.post(submit_path, headers=actor, json=plain)).status_code == 403
        assert [(row.direction, link.role) for row, _, link in await links()] == [
            ("inbound", "input"), ("outbound", "output"),
        ]
