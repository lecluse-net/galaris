"""A real Chat socket sees the committed Process prompt and answer."""

import asyncio

import httpx
import pytest
from sqlalchemy import select, text

from app.chat.tests.test_standalone_choices import _graph_fixture, _login
from app.messenger import create_internal_room
from app.messenger.models import Interaction, Message
from app.process.native_definitions import create
from core.database import get_db_session
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from tests.native_storage import native_storage_mounts as native_storage_mounts


PERSONAL = "chat.personal_message"
MESSAGE = "chat.message"
ACTIVITY = "chat.activity"


def watcher():
    client = Client()
    for event in (PERSONAL, MESSAGE, ACTIVITY):
        client.socket.on(event, lambda payload, event=event: client.events.put_nowait((event, payload)))
    return client


def auth(headers):
    return {"token": headers["Authorization"].removeprefix("Bearer "),
            "events": [PERSONAL, MESSAGE, ACTIVITY]}


async def expect_messages(client, room, expected):
    for message, new in expected:
        for event in (PERSONAL, MESSAGE):
            try:
                received = await asyncio.wait_for(client.events.get(), timeout=4)
            except TimeoutError:
                raise AssertionError(f"Committed Chat Choice produced no {event} event") from None
            assert received == (event, {"data": {"room_id": str(room), "message_id": message,
                                                 "is_new": new, "personal_room": True}})


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_standalone_choice_notifies_an_open_chat_without_a_round_or_unrelated_recipient():
    async with get_db_session() as db:
        agent, assignee, unrelated, graph, _, _ = await _graph_fixture(db)
        room = await create_internal_room(actor_user_id=assignee.id, agent_id=agent.id)
        assert room is not None
        definition = await create(actor_agent_id=agent.id, title="Synthetic visible prompt", graph=graph)
        emails, room_id, agent_id, code = (assignee.email, unrelated.email), room.id, agent.id, definition.code

    async with mounted_socket() as (_, endpoint), httpx.AsyncClient(base_url=endpoint, timeout=7, trust_env=False) as http:
        await expect_listener(endpoint, "socket_chat_listener")
        readiness = (await http.get("/api/health/ready")).json()["checks"]
        if "socket_chat_choice_listener" in readiness:
            await expect_listener(endpoint, "socket_chat_choice_listener")
        # The old image must reach a real, already-connected Chat before
        # exercising the missing Choice path.
        actor, foreign = [await _login(http, email) for email in emails]
        mine, stranger = watcher(), watcher()
        async with (
            mine.connect(endpoint, auth(actor), ["websocket"]),
            stranger.connect(endpoint, auth(foreign), ["websocket"]),
        ):
            wire = f"ChatRoom:{room_id}"
            assert await mine.call("room.join", room=wire) is True
            assert await stranger.call("room.join", room=wire) is False
            started = await http.post(f"/api/processes/internal/definitions/{code}/runs", headers=actor, json={
                "agent_id": agent_id, "input": {}, "idempotency_key": "synthetic-process-chat-open-socket",
            })
            assert started.status_code == 202, started.text
            run = started.json()["run_id"]
            async with asyncio.timeout(12):
                while True:
                    async with get_db_session() as db:
                        choice = await db.scalar(select(Interaction).where(Interaction.metadata_["run_id"].as_string() == run))
                    if choice is not None:
                        break
                    await asyncio.sleep(.075)
            assert choice.prompt_message_id and choice.room_id == str(room_id)
            await expect_messages(mine, room_id, [(choice.prompt_message_id, True)])
            await stranger.expect_no_event()
            timeline = await http.get(f"/api/chat/rooms/{room_id}/messages", headers=actor)
            assert [item["id"] for item in timeline.json()["items"]] == [choice.prompt_message_id]

            answer_url = f"/api/chat/rooms/{room_id}/interactions/{choice.id}/answer"
            async with get_db_session() as db:
                await db.execute(text("""
                    CREATE FUNCTION synthetic_choice_socket_rollback() RETURNS trigger LANGUAGE plpgsql AS $$
                    BEGIN RAISE EXCEPTION 'synthetic Socket Choice rollback'; END $$;
                """))
                await db.execute(text("""
                    CREATE CONSTRAINT TRIGGER synthetic_choice_socket_rollback AFTER INSERT ON public.messenger_messages
                    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.direction='inbound')
                    EXECUTE FUNCTION synthetic_choice_socket_rollback();
                """))
            failed = await http.post(answer_url, headers=actor, json={"option_id": "true"})
            assert failed.status_code == 500, failed.text
            await asyncio.gather(mine.expect_no_event(), stranger.expect_no_event())
            async with get_db_session() as db:
                await db.execute(text("DROP TRIGGER synthetic_choice_socket_rollback ON public.messenger_messages"))
            async with asyncio.TaskGroup() as pending:
                submitted = pending.create_task(http.post(
                    answer_url, headers=actor, json={"option_id": "true"},
                ))
                await expect_messages(mine, room_id, [(choice.prompt_message_id, False)])
                # The first invalidation is enough: even before awaiting the
                # answer HTTP response, one history read sees both projections.
                refresh = await http.get(f"/api/chat/rooms/{room_id}/messages", headers=actor)
                assert refresh.status_code == 200, refresh.text
                prompt, answer = refresh.json()["items"]
                assert prompt["id"] == choice.prompt_message_id
                assert prompt["interaction"]["status"] == "RESOLVED"
                assert prompt["interaction"]["selected_option_id"] == "true"
                assert answer["interaction_answer"] == {"title": choice.title, "reference": choice.reference, "answer": "Yes"}
                await expect_messages(mine, room_id, [(answer["id"], True)])
            response = submitted.result()
            assert response.status_code == 200 and response.json()["status"] == "RESOLVED"
            async with get_db_session() as db:
                recorded = await db.scalar(select(Message.id).where(Message.remote_message_id == f"interaction:{choice.id}:answer"))
            assert str(recorded) == answer["id"]
            await asyncio.gather(mine.expect_no_event(), stranger.expect_no_event())
