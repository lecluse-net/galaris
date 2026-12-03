"""A real Topic refusal unblocks its own Chat without starting another round."""

import asyncio
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import func, select, text

from app.chat.tests.test_standalone_choice_socket import auth, expect_messages, watcher
from app.conversation.models import ConversationRound, ConversationRoundMessage
from app.conversation.tests.test_standalone_round_openrouter import (
    KEY, MODEL, completed, configure_openrouter,
)
from app.document.models import Document
from app.dream.mechanisms.topic_classification import apply_topic_classification, topic_classification_payload
from app.dream.models import DreamReceipt
from app.dream.service import create_running_receipt
from app.messenger import create_internal_room
from app.messenger.models import Interaction, Message
from app.messenger.session import build_conversation_session
from app.topic import Topic, TopicClassification
from core.database import get_db_session, middleware as database_middleware
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.user_service import encrypt_password
from tests.authorization_fixtures import grant_privileges
from tests.conftest import responses_sse  # noqa: F401


PASSWORD = "Synthetic Topic refusal workshop 82"
FIRST = "Can we talk about synthetic silver orchids?"
NEXT = "Please repeat the color of the synthetic orchids."
ANSWER = "The synthetic orchids are silver."


async def login(client, email):
    client.cookies.clear()
    opened = await client.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
    assert opened.status_code == 200, opened.text
    return {"Authorization": f"Bearer {opened.json()['access_token']}"}


async def finish_round(source):
    async with asyncio.timeout(12):
        while True:
            async with get_db_session() as db:
                row = await db.scalar(select(ConversationRound).join(ConversationRoundMessage).where(
                    ConversationRoundMessage.message_id == source, ConversationRoundMessage.role == "input",
                ))
                assert row is not None
                assert row.status != "ERROR_RESOLVED", row.last_error
                if row.status == "SUCCEEDED":
                    return row.id
            await asyncio.sleep(.075)


async def proposal_from_python(source_id):
    async with get_db_session() as db:
        source = await db.get(Message, source_id)
        assert source is not None and source.topic_id is None
        prepared = topic_classification_payload(
            TopicClassification(action="create", title="Silver orchids", description="Synthetic orchid dossier.",
                                keywords=["orchids"], confidence=1.0, reason=""),
            [], language="en", creation_mode="propose",
        )
        prepared["classification_trigger"] = "message_admission"
        claim = create_running_receipt(
            mechanism_key="topic.classify_message", subject_kind="message",
            subject_id=str(source_id), prepared_payload=prepared,
        )
        await db.commit()
        assert await apply_topic_classification(claim=claim, payload=prepared, subject=source) == 1
        receipt = await db.get(DreamReceipt, claim.receipt_id)
        assert receipt is not None
        receipt.status, receipt.result_count, receipt.cost = "success", 1, .0002
        receipt.lease_token = receipt.lease_owner = receipt.lease_expires_at = None
        choice = (await db.scalars(select(Interaction).where(
            Interaction.metadata_["idempotency_key"].as_string() == f"topic-approval:{receipt.id}",
        ))).one()
        assert choice.status == "PENDING" and [option["id"] for option in choice.options] == ["create", "reject"]
        prompt = await db.get(Message, UUID(choice.prompt_message_id))
        assert prompt is not None and prompt.reply_to == source.remote_message_id
        await db.commit()
        return choice, receipt.id, prepared


@pytest.mark.asyncio
@pytest.mark.parametrize("lane", ["python", "native", "captured"])
async def test_real_topic_refusal_resolves_one_choice_and_releases_the_next_chat_input(
    committed_database, monkeypatch, unused_tcp_port_factory, responses_sse, lane,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    port = unused_tcp_port_factory()
    async with get_db_session() as db:
        agent, owner, outsider, _, _ = await configure_openrouter(db, port)
        for person in (owner, outsider):
            person.email = person.email.replace("@example.test", "@example.com")
            person.hashed_password = encrypt_password(PASSWORD)
            await grant_privileges(db, person.id, "CHAT_ACCESS", "CHAT_SEND")
        # This test qualifies the historical and native owners of resolution.
        # Only the actual Python owner below publishes the test proposal.
        await db.execute(text("UPDATE public.params SET value='forbid' WHERE name='DREAM_TOPIC_CREATION_MODE'"))
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic orchid Chat")
        other = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic unrelated room")
        assert room is not None and other is not None
        emails, requester, room_id, other_id = (owner.email, outsider.email), owner.id, room.id, other.id
        topic_count = await db.scalar(select(func.count()).select_from(Topic))
        document_count = await db.scalar(select(func.count()).select_from(Document))
        await db.commit()

    calls = []

    async def upstream(request):
        body = await request.json()
        assert request.path == "/api/v1/responses" and request.headers["Authorization"] == f"Bearer {KEY}"
        assert body["model"] == MODEL and "tools" not in body
        calls.append(body["input"][-1]["content"])
        receipt = completed(f"synthetic-orchid-response-{len(calls)}", ANSWER, cost=.000023)
        return web.Response(text=responses_sse(receipt), content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    route = f"/api/chat/rooms/{room_id}/messages"
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        async with (
            mounted_socket("--conversation-scheduler") as (_, address),
            httpx.AsyncClient(base_url=address, timeout=7, trust_env=False) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                              base_url="http://localhost") as legacy,
        ):
            actor, outsider = [await login(native, email) for email in emails]
            started = await native.post(route, headers=actor, json={
                "client_message_id": str(uuid4()), "text": FIRST, "language": "en",
            })
            assert started.status_code == 201, started.text
            source_id = UUID(started.json()["id"])
            source_round = await finish_round(source_id)
            choice, receipt_id, payload = await proposal_from_python(source_id)
            choice_uri = f"/api/chat/rooms/{room_id}/interactions/{choice.id}"
            answer_uri = choice_uri + "/answer"
            remote = f"interaction:{choice.id}:answer"
            reject = {"option_id": "reject"}
            retry_message = {"client_message_id": str(uuid4()), "text": NEXT, "language": "en"}
            before = await legacy.get(choice_uri, headers=actor)
            assert before.status_code == 200 and before.json()["can_answer"] is True, before.text
            assert (await native.post(route, headers=actor, json=retry_message)).status_code == 501
            if lane == "python":
                # The original owner is the comparison oracle, including two
                # repeats after its own successful durable capture.
                applied = await legacy.post(answer_uri, headers=actor, json=reject)
                assert applied.status_code == 200, applied.text
                repeat = await legacy.post(answer_uri, headers=actor, json=reject)
                assert repeat.status_code == 200 and repeat.json() == applied.json()
            elif lane == "captured":
                async with committed_database.begin() as writer:
                    await writer.execute(text("""
                        CREATE FUNCTION synthetic_block_topic_resolution() RETURNS trigger LANGUAGE plpgsql AS $$
                        BEGIN RAISE EXCEPTION 'synthetic crash after historical capture'; END $$;
                    """))
                    await writer.execute(text("""
                        CREATE TRIGGER synthetic_block_topic_resolution BEFORE UPDATE ON public.messenger_interactions
                        FOR EACH ROW WHEN (NEW.kind='topic_creation_approval' AND NEW.status='RESOLVED')
                        EXECUTE FUNCTION synthetic_block_topic_resolution();
                    """))
                failed = await legacy.post(answer_uri, headers=actor, json=reject)
                assert failed.status_code == 500, failed.text
                async with committed_database.begin() as writer:
                    captured = await writer.get(Interaction, choice.id)
                    assert captured.status == "PROCESSING" and captured.resolution["option_id"] == "reject"
                    original_answer = await writer.scalar(select(Message.id).where(Message.remote_message_id == remote))
                    assert original_answer is not None
                    await writer.execute(text("DROP TRIGGER synthetic_block_topic_resolution ON public.messenger_interactions"))
                live = await native.post(answer_uri, headers=actor, json=reject)
                assert live.status_code == 200 and live.json()["status"] == "PROCESSING", live.text
                async with committed_database.begin() as writer:
                    await writer.execute(text(
                        "UPDATE public.messenger_interactions SET processing_expires_at=clock_timestamp()-interval '1 second' WHERE id=:id",
                    ), {"id": choice.id})
                applied = await native.post(answer_uri, headers=actor, json=reject)
                assert applied.status_code == 200, applied.text
            else:
                # Unknown provenance, wrong room and a foreign viewer do not
                # get past the owning transaction for either decision.
                assert (await native.post(answer_uri, headers=outsider, json=reject)).status_code == 403
                wrong = answer_uri.replace(str(room_id), str(other_id))
                assert (await native.post(wrong, headers=actor, json=reject)).status_code == 404
                async with committed_database.begin() as writer:
                    altered = await writer.get(Interaction, choice.id)
                    altered.metadata_ = {**choice.metadata_, "topic_payload": {**payload, "classification_trigger": "unbound"}}
                unproven = await native.get(choice_uri, headers=actor)
                assert unproven.status_code == 200 and unproven.json()["can_answer"] is False
                assert (await native.post(answer_uri, headers=actor, json=reject)).status_code == 501
                assert (await native.post(answer_uri, headers=actor, json={"option_id": "create"})).status_code == 501
                async with committed_database.begin() as writer:
                    restored = await writer.get(Interaction, choice.id)
                    restored.metadata_ = choice.metadata_
                visible_before = await native.get(choice_uri, headers=actor)
                await expect_listener(address, "socket_chat_choice_listener")
                mine, stranger = watcher(), watcher()
                async with (
                    mine.connect(address, auth(actor), ["websocket"]),
                    stranger.connect(address, auth(outsider), ["websocket"]),
                ):
                    assert await mine.call("room.join", room=f"ChatRoom:{room_id}") is True
                    assert await stranger.call("room.join", room=f"ChatRoom:{room_id}") is False
                    result = await asyncio.gather(*[
                        native.post(answer_uri, headers=actor, json=reject) for _ in range(2)
                    ])
                    assert [response.status_code for response in result] == [200, 200], [response.text for response in result]
                    assert visible_before.status_code == 200 and visible_before.json() == before.json(), visible_before.text
                    applied, repeat = result
                    assert applied.json() == repeat.json()
                    async with get_db_session() as db:
                        recorded = await db.scalar(select(Message.id).where(Message.remote_message_id == remote))
                    assert recorded is not None
                    await expect_messages(mine, room_id, [(choice.prompt_message_id, False), (str(recorded), True)])
                    await asyncio.gather(mine.expect_no_event(), stranger.expect_no_event())

            assert applied.json() == {**before.json(), "can_answer": False, "status": "RESOLVED",
                                      "selected_option_id": "reject"}
            resolved_native = await native.get(choice_uri, headers=actor)
            assert resolved_native.status_code == 200 and resolved_native.json() == applied.json(), resolved_native.text
            different = await (legacy if lane == "python" else native).post(answer_uri, headers=actor, json={"option_id": "create"})
            assert different.status_code == 409, different.text
            async with get_db_session() as db:
                answers = list(await db.scalars(select(Message).where(Message.remote_message_id == remote)))
                assert len(answers) == 1 and answers[0].requester_user_id == requester
                assert answers[0].metadata_["selected_option_id"] == "reject" and answers[0].topic_id is None
                assert await db.scalar(select(ConversationRoundMessage.round_id).where(
                    ConversationRoundMessage.message_id == answers[0].id,
                )) is None
                if lane == "captured":
                    assert answers[0].id == original_answer
                saved = await db.get(Interaction, choice.id)
                assert saved.status == "RESOLVED" and saved.resolved_at is not None and saved.processing_token is None
                assert (await db.get(DreamReceipt, receipt_id)).prepared_payload == payload
                assert (await db.get(Message, source_id)).topic_id is None
                assert (await db.get(ConversationRound, source_round)).topic_id is None
                assert await db.scalar(select(func.count()).select_from(Topic)) == topic_count
                assert await db.scalar(select(func.count()).select_from(Document)) == document_count
            assert calls == [FIRST]
            next_turn = await native.post(route, headers=actor, json=retry_message)
            assert next_turn.status_code == 201, next_turn.text
            next_input = UUID(next_turn.json()["id"])
            await finish_round(next_input)
            assert calls == [FIRST, NEXT]
            async with get_db_session() as db:
                source = await db.get(Message, source_id)
                assert source is not None and source.contact_memory_item_id is not None
                first_reply = await db.scalar(select(ConversationRoundMessage.message_id).where(
                    ConversationRoundMessage.round_id == source_round,
                    ConversationRoundMessage.role == "output",
                ))
                refusal = await db.scalar(select(Message.id).where(Message.remote_message_id == remote))
                assert first_reply is not None and refusal is not None and choice.agent_id is not None
                previous = await build_conversation_session(
                    agent_id=choice.agent_id, connection_id=source.connection_id, platform="internal",
                    room_id=str(room_id), current_message_id=str(next_input),
                    contact_memory_item_id=source.contact_memory_item_id,
                )
                # The actual historical Memory provider sees the refusal as
                # a human message, but not the private Topic approval prompt.
                assert [item["messenger_message_id"] for item in previous.messages] == [
                    str(source_id), str(first_reply), str(refusal),
                ]
                assert [item["role"] for item in previous.messages] == ["user", "assistant", "user"]
    finally:
        await runner.cleanup()
