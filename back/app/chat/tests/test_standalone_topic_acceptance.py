"""The original Topic proposal is the only authority for creating its dossier."""

import asyncio
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import func, select, text

from app.chat.tests.test_standalone_topic_choice import FIRST, finish_round, login, proposal_from_python
from app.conversation.models import ConversationRound, ConversationRoundMessage, ConversationTaskLink
from app.conversation.tests.test_standalone_round_openrouter import KEY, MODEL, completed, configure_openrouter
from app.document.models import Document
from app.memory.models import MemoryItem, MemoryRevision, MemorySource
from app.memory.service import get_item
from app.messenger import create_internal_room
from app.messenger.models import Interaction, Message, Room
from app.task.models import Task, TaskStatus
from app.topic import Topic
from app.topic.schemas import TopicCreate
from app.topic.service import create as create_topic
from core.database import get_db_session, middleware as database_middleware
from core.socket.tests.test_socket_standalone import mounted_socket
from core.user.user_service import encrypt_password
from tests.authorization_fixtures import grant_privileges
from tests.conftest import responses_sse  # noqa: F401

from .test_standalone_topic_choice import PASSWORD


@pytest.mark.asyncio
@pytest.mark.parametrize("lane", ["python", "native", "dedup"])
async def test_chat_accepts_only_the_sealed_topic_and_projects_it_once(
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
        await db.execute(text("UPDATE public.params SET value='forbid' WHERE name='DREAM_TOPIC_CREATION_MODE'"))
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic accepted orchids")
        foreign_room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic other dossier")
        assert room is not None and foreign_room is not None
        requester, room_id, other_room_id, agent_id = owner.id, room.id, foreign_room.id, agent.id
        emails = owner.email, outsider.email
        documents_before = await db.scalar(select(func.count()).select_from(Document))
        await db.commit()

    requests = []

    async def upstream(request):
        body = await request.json()
        assert request.path == "/api/v1/responses" and request.headers["Authorization"] == f"Bearer {KEY}"
        assert body["model"] == MODEL and "tools" not in body
        requests.append(body)
        return web.Response(text=responses_sse(completed("orchids-accepted", "This is the synthetic orchid reply.")),
                            content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        async with (
            mounted_socket("--conversation-scheduler") as (_, address),
            httpx.AsyncClient(base_url=address, timeout=7, trust_env=False) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                              base_url="http://localhost") as legacy,
        ):
            actor, outsider = [await login(native, email) for email in emails]
            started = await native.post(f"/api/chat/rooms/{room_id}/messages", headers=actor, json={
                "client_message_id": str(uuid4()), "text": FIRST, "language": "en",
            })
            assert started.status_code == 201, started.text
            source_id = UUID(started.json()["id"])
            round_id = await finish_round(source_id)
            choice, _, prepared = await proposal_from_python(source_id)
            proposed = UUID(prepared["decision"]["topic_id"])
            answer = f"/api/chat/rooms/{room_id}/interactions/{choice.id}/answer"
            remote = f"interaction:{choice.id}:answer"
            async with get_db_session() as db:
                # This legitimate dossier arrives only after publication.
                # Its Unicode punctuation and accent still denote the same title.
                prior = await create_topic(TopicCreate(
                    title="Silvér—Orchids", description="Retain this pre-existing description.", keywords=["retained"],
                )) if lane == "dedup" else None
                protected = await create_topic(TopicCreate(title="Independent synthetic topic"))
                expected = prior.id if prior else proposed
                kept = Task(label="Keep existing classification", agent_id=agent_id, status=TaskStatus.SUCCESS,
                            topic_id=protected.id, requester_user_id=requester)
                derived = Task(label="Derive through round", agent_id=agent_id, status=TaskStatus.SUCCESS,
                               requester_user_id=requester)
                direct = Task(label="Derive through input", agent_id=agent_id, status=TaskStatus.SUCCESS,
                              messenger_message_id=source_id, requester_user_id=requester)
                unrelated = Task(label="Unrelated task", agent_id=agent_id, status=TaskStatus.SUCCESS,
                                 requester_user_id=requester)
                db.add_all([kept, derived, direct, unrelated])
                unrelated_round = ConversationRound(room_id=other_room_id, requester_user_id=requester,
                                                    status="SUCCEEDED", language="en")
                combined = ConversationRound(room_id=room_id, requester_user_id=requester,
                                             status="SUCCEEDED", language="en")
                source = await db.get(Message, source_id)
                assert source is not None
                newer = Message(connection_id=source.connection_id, service_id=source.service_id,
                                platform="internal", direction="inbound", remote_message_id=str(uuid4()),
                                messenger_room_id=room_id, sender_messenger_user_id=source.sender_messenger_user_id,
                                messenger_user_id=source.messenger_user_id, requester_user_id=requester,
                                room_id=source.room_id, user_id=source.user_id,
                                status="admitted", text="A later independent synthetic subject.")
                db.add_all([unrelated_round, combined, newer])
                await db.flush()
                db.add(ConversationTaskLink(round_id=round_id, task_id=derived.id, action_key="synthetic-linked-task"))
                db.add(ConversationTaskLink(round_id=round_id, task_id=kept.id, action_key="synthetic-previously-classified-task"))
                db.add(ConversationTaskLink(round_id=unrelated_round.id, task_id=unrelated.id, action_key="synthetic-other-task"))
                db.add_all([
                    ConversationRoundMessage(round_id=combined.id, message_id=source_id, role="input", sequence=1),
                    ConversationRoundMessage(round_id=combined.id, message_id=newer.id, role="input", sequence=2),
                ])
                output = await db.scalar(select(ConversationRoundMessage.message_id).where(
                    ConversationRoundMessage.round_id == round_id, ConversationRoundMessage.role == "output",
                ))
                assert output is not None
                ids = kept.id, derived.id, direct.id, unrelated.id, unrelated_round.id, combined.id, newer.id
                topics_before = await db.scalar(select(func.count()).select_from(Topic))
                await db.commit()

            if lane != "python":
                assert (await native.post(answer, headers=outsider, json={"option_id": "create"})).status_code == 403
                assert (await native.post(answer, headers=actor,
                                         json={"option_id": f"reuse:{protected.id}"})).status_code == 409
            if lane == "native":
                # A deferred failure after the complete domain write must
                # roll it back with the human receipt, then allow an exact retry.
                async with committed_database.begin() as writer:
                    await writer.execute(text("""
                        CREATE FUNCTION synthetic_block_topic_acceptance() RETURNS trigger LANGUAGE plpgsql AS $$
                        BEGIN RAISE EXCEPTION 'synthetic rollback of accepted Topic'; END $$;
                    """))
                    await writer.execute(text("""
                        CREATE CONSTRAINT TRIGGER synthetic_block_topic_acceptance
                        AFTER UPDATE ON public.messenger_interactions DEFERRABLE INITIALLY DEFERRED
                        FOR EACH ROW WHEN (NEW.kind='topic_creation_approval' AND NEW.status='RESOLVED')
                        EXECUTE FUNCTION synthetic_block_topic_acceptance();
                    """))
                failed = await native.post(answer, headers=actor, json={"option_id": "create"})
                assert failed.status_code == 500, failed.text
                async with committed_database.begin() as writer:
                    assert await writer.get(Topic, proposed) is None
                    assert (await writer.get(Interaction, choice.id)).status == "PENDING"
                    assert (await writer.get(Message, source_id)).topic_id is None
                    assert await writer.scalar(select(Message.id).where(Message.remote_message_id == remote)) is None
                    assert await writer.scalar(select(MemoryItem.id).where(MemoryItem.topic_id == proposed)) is None
                    await writer.execute(text("DROP TRIGGER synthetic_block_topic_acceptance ON public.messenger_interactions"))

            if lane == "python":
                first = await legacy.post(answer, headers=actor, json={"option_id": "create"})
                second = await legacy.post(answer, headers=actor, json={"option_id": "create"})
            else:
                first, second = await asyncio.gather(*[
                    native.post(answer, headers=actor, json={"option_id": "create"}) for _ in range(2)
                ])
            assert first.status_code == second.status_code == 200, (first.text, second.text)
            assert first.json() == second.json() and first.json()["selected_option_id"] == "create"
            assert first.json()["status"] == "RESOLVED" and first.json()["can_answer"] is False
            assert "topic_payload" not in first.text
            forbidden = await (legacy if lane == "python" else native).post(answer, headers=actor, json={"option_id": "reject"})
            assert forbidden.status_code == 409
            assert len(requests) == 1

        async with get_db_session() as db:
            row = await db.get(Topic, expected)
            assert row is not None and row.memory_item_id is not None
            assert row.title == ("Silvér—Orchids" if lane == "dedup" else "Silver orchids")
            assert row.description == ("Retain this pre-existing description." if lane == "dedup" else "Synthetic orchid dossier.")
            if lane == "dedup":
                assert await db.get(Topic, proposed) is None and prior is not None and row.memory_item_id == prior.memory_item_id
                assert row.revision == prior.revision
            else:
                assert row.metadata_ == {"created_by": "dream", "classification_confidence": 1.0, "language": "en"}
                assert row.revision == 2 and row.created_by == requester
            assert await db.scalar(select(func.count()).select_from(Topic)) == topics_before + (lane != "dedup")
            assert await db.scalar(select(func.count()).select_from(Document)) == documents_before
            item, raw, access, _, media_type = await get_item(row.memory_item_id, agent_id=agent_id, memory_content=True)
            assert access.can_read is True and access.can_write is False
            assert item.owner_agent_id is item.owner_user_id is None and item.visibility == "public"
            if lane != "dedup":
                assert item.created_by == requester
            assert item.read_only and item.source_managed and item.managed_source_kind == "topic"
            assert item.managed_source_ref == f"topic:{expected}" and item.topic_id == expected
            assert item.filename == f"topic-{expected}.md" and media_type == "text/html"
            assert row.description in raw.decode() and "<h1>" in raw.decode()
            assert await db.scalar(select(func.count()).select_from(MemoryRevision).where(MemoryRevision.item_id == item.id)) == 1
            provenance = (await db.scalars(select(MemorySource).where(MemorySource.item_id == item.id))).one()
            assert provenance.source_ref == item.managed_source_ref and provenance.content_hash == item.content_hash
            assert provenance.metadata_["managed_projection"] is True
            assert (await db.get(Message, source_id)).topic_id == (await db.get(Message, output)).topic_id == expected
            assert (await db.get(ConversationRound, round_id)).topic_id == expected
            assert (await db.get(Room, room_id)).topic_id is None
            assert (await db.get(Task, ids[0])).topic_id == protected.id
            assert (await db.get(Task, ids[1])).topic_id == (await db.get(Task, ids[2])).topic_id == expected
            assert (await db.get(Task, ids[3])).topic_id is None and (await db.get(ConversationRound, ids[4])).topic_id is None
            assert (await db.get(ConversationRound, ids[5])).topic_id is None and (await db.get(Message, ids[6])).topic_id is None
            receipt = (await db.scalars(select(Message).where(Message.remote_message_id == remote))).one()
            assert receipt.requester_user_id == requester and receipt.metadata_["selected_option_id"] == "create"
            assert await db.scalar(select(ConversationRoundMessage.round_id).where(
                ConversationRoundMessage.message_id == receipt.id,
            )) is None
    finally:
        await runner.cleanup()
