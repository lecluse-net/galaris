"""Exercise the unmodified legacy Chat tool owner without a model or bridge."""

import json

import pytest
from fastmcp import Client
from sqlalchemy import select

from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection import facade as connections
from app.messenger import create_internal_room, journal
from app.messenger.interface import (
    ObservedMessengerFile,
    ObservedMessengerMessage,
    ObservedMessengerRoom,
    ObservedMessengerUser,
)
from app.services import ServiceModel, build_agent_galaris_fastmcp
from core.database import get_db_session
from core.params import runtime_settings
from core.user.models import User


@pytest.mark.asyncio
async def test_real_chat_read_tool_contract(committed_database, monkeypatch):
    monkeypatch.setattr(runtime_settings, "MESSENGER_ENABLED_CHANNELS", '["internal"]')
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    allowed = {"messenger_list_rooms", "messenger_room_history", "messenger_search_users"}
    async with get_db_session() as db:
        chat = await db.scalar(select(ServiceModel).where(ServiceModel.code == "chat"))
        assert chat is not None
        service_id = chat.id
        title = Title(label="Synthetic Messenger tools", gender="X")
        owner = User(email="messenger-owner@example.test", display_name="Synthetic Room Owner", hashed_password="fixture", is_active=True)
        directory = User(email="unseen-directory@example.test", display_name="Synthetic Directory Name", hashed_password="fixture", is_active=True)
        db.add_all([title, owner, directory])
        await db.flush()
        agent = Agent(title_id=title.id, user_id=owner.id, code="messenger-oracle", first_name="Synthetic", last_name="Agent")
        neighbor = Agent(title_id=title.id, user_id=owner.id, code="messenger-oracle-other", first_name="Synthetic", last_name="Neighbor")
        db.add_all([agent, neighbor])
        await db.flush()
        agent_id, neighbor_id, owner_id, directory_id = agent.id, neighbor.id, owner.id, directory.id
        account = Connection(agent_id=agent_id, service_id=service_id, active=True)
        other_account = Connection(agent_id=neighbor_id, service_id=service_id, active=True)
        db.add_all([account, other_account])
        await db.flush()
        account_id, other_account_id = account.id, other_account.id
        for name in sorted(allowed):
            await connections.set_connection_function_state(account_id, name, "enabled")
            await connections.set_connection_function_state(other_account_id, name, "enabled")
        room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
        assert room is not None
        room_id, locator = str(room.id), room.external_id
        for index in range(3):
            message = ObservedMessengerMessage(
                id=f"synthetic-message-{index}", platform="internal", service_id=service_id,
                room=ObservedMessengerRoom(id=locator, local_id=room.id, kind="direct", connection_id=account_id),
                sender=ObservedMessengerUser(id=f"user:{owner_id}", display_name="Synthetic Room Owner", connection_id=account_id),
                recipient=ObservedMessengerUser(id=f"agent:{agent_id}", agent_id=agent_id, connection_id=account_id),
                text="" if index == 1 else f"synthetic text {index}", time=1_772_359_200 + index,
                metadata={"sensitive_canary": "not-in-tool-result"},
                attachments=[ObservedMessengerFile(id="synthetic-provider-file", name="Synthetic Attachment.txt", mime="text/plain", size=5, url="https://files.example.test/private-url-canary")] if index == 1 else [],
            )
            assert await journal.persist_inbound(message, connection_id=account_id, platform="internal")

    async def tools(caller: int, pin: int):
        async with get_db_session():
            return await build_agent_galaris_fastmcp(caller, runtime="internal", conversation_only=True,
                resources={"connection_id": pin}, allowed_tool_names=allowed)

    async with Client(await tools(agent_id, account_id)) as client:
        assert {tool.name for tool in await client.list_tools()} == allowed
        rooms = await client.call_tool("messenger_list_rooms", {})
        assert rooms.content[0].text == "Operation unavailable: internal: capability 'rooms' is unsupported"
        first = await client.call_tool("messenger_room_history", {"room_id":room_id,"limit":2})
        raw = first.content[0].text
        page = json.loads(raw)
        assert [item["external_id"] for item in page["messages"]] == ["synthetic-message-1","synthetic-message-2"]
        assert page["room_id"] == room_id and page["external_room_id"] == locator
        assert page["messages"][0]["text"] == ""
        attachment, = page["messages"][0]["attachments"]
        assert attachment["uri"] == f'chat://{locator}/{attachment["id"]}'
        assert "not-in-tool-result" not in raw and "private-url-canary" not in raw
        second = await client.call_tool("messenger_room_history", {
            "room_id":room_id,"limit":2,"cursor":page["page"]["next_cursor"],
        })
        assert [item["external_id"] for item in json.loads(second.content[0].text)["messages"]] == ["synthetic-message-0"]
        invalid = await client.call_tool("messenger_room_history", {"room_id":room_id,"limit":501})
        assert "between 1 and 500" in invalid.content[0].text
        discovery = await client.call_tool("messenger_search_users", {"query":"unseen-directory@example.test"})
        assert "Synthetic Directory Name" in discovery.content[0].text
        assert f"external_id: user:{directory_id}; service_code: chat; channel: internal; type: human" in discovery.content[0].text
        assert "unseen-directory@example.test" not in discovery.content[0].text

    async with Client(await tools(neighbor_id, other_account_id)) as client:
        history = await client.call_tool("messenger_room_history", {"room_id":room_id},raise_on_error=False)
        assert "synthetic text" not in history.content[0].text and "Synthetic Room Owner" not in history.content[0].text
