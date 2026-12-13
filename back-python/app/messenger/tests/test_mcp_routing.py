from __future__ import annotations

from contextlib import asynccontextmanager
from datetime import datetime, timezone
from typing import AsyncIterator
from unittest.mock import AsyncMock
from uuid import uuid4
from types import SimpleNamespace
import asyncio

import pytest

from app.messenger import mcp
from app.messenger.interface import HistoryPage, NotSupported
from app.messenger.models import (
    Capability,
    File,
    Message,
    Room,
    MessengerUser,
)
from app.services.mcp_loader import McpToolContext


@pytest.mark.asyncio
@pytest.mark.parametrize("wait_for_reply", [None, True])
@pytest.mark.parametrize("scenario", [
    "accepted", "canonical_uuid", "denied", "paused", "round_limit", "terminal", "outside_work", "self",
    "scope_none", "scope_all", "scope_invalid", "receiver_none", "receiver_inactive",
    "sender_inactive", "sender_missing", "receiver_missing", "sender_deleted", "receiver_deleted",
    "sender_team_revoked", "receiver_team_revoked", "sender_team_added", "receiver_team_added",
    "receiver_invalid", "sender_scope_revoked", "receiver_scope_revoked",
    "sender_scope_restored", "receiver_scope_restored",
    *[
        pytest.param((left, right, shared, reverse),
                     id=f"{left}-{right}-{'same-team' if shared else 'other-team'}-{'B-to-A' if reverse else 'A-to-B'}")
        for left in ("none", "team", "all")
        for right in ("none", "team", "all")
        for shared in (False, True)
        for reverse in (False, True)
    ],
])
async def test_internal_peer_message_creates_an_awaited_request_without_a_human_room(
    db, monkeypatch, scenario, wait_for_reply,
):
    from app.agent.models import Agent, AgentTeam, Title
    from app.connection import Connection, ConnectionParam
    from app.work import Work, WorkStatus, runner
    from app.services import ServiceModel
    from app.messenger.facade import require_internal_peer_contact
    from app.services.contracts import ToolExecutionContext, tool_execution
    from core.params import runtime_settings
    from core.team import TeamModel
    from sqlalchemy import delete, select

    matrix = isinstance(scenario, tuple)
    left, right, shared, reverse = scenario if matrix else (None, None, True, False)
    title = Title(label="Synthetic colleague", gender="X")
    team = TeamModel(name=f"Synthetic dialogue {uuid4().hex}")
    db.add_all([title, team])
    await db.flush()
    sender = Agent(code=f"sender-{uuid4().hex}", first_name="Sender", last_name="Test",
                   title_id=title.id, agent_driver="internal")
    peer = Agent(code=f"peer-{uuid4().hex}", first_name="Peer", last_name="Test",
                 title_id=title.id, agent_driver="internal")
    tool = await db.scalar(select(ServiceModel).where(ServiceModel.code == "chat"))
    assert tool is not None
    db.add_all([sender, peer])
    await db.flush()
    if scenario != "sender_team_added":
        db.add(AgentTeam(agent_id=sender.id, team_id=team.id))
    if shared and scenario not in {"denied", "scope_all", "receiver_team_added"}:
        db.add(AgentTeam(agent_id=peer.id, team_id=team.id))
    await db.flush()
    if reverse:
        sender, peer = peer, sender
        left, right = right, left
    if matrix:
        sender_allowed = left == "all" or (left == "team" and shared)
        scenario = "matrix_allowed" if sender_allowed and right != "none" else "matrix_denied"
    identity = MessengerUser(service_id=tool.id, external_id=f"agent:{peer.id}",
                             display_name="Peer Test", agent_id=peer.id, is_ai=True)
    db.add(identity)
    connection = Connection(agent_id=sender.id, service_id=tool.id, active=True)
    peer_connection = Connection(agent_id=peer.id, service_id=tool.id, active=scenario != "receiver_inactive")
    parent = Work(agent_id=sender.id, label="Synthetic update", objective="<p>Ask the peer.</p>",
                  status=WorkStatus.EXEC, data={"language": "en"})
    db.add_all([connection, peer_connection, parent])
    await db.flush()
    if matrix:
        db.add_all([ConnectionParam(connection_id=connection.id, param_name="services.management_scope", param_value=left),
                    ConnectionParam(connection_id=peer_connection.id, param_name="services.management_scope", param_value=right)])
    scopes = {"scope_none": "none", "scope_all": "all", "scope_invalid": "personal"}
    if scenario in scopes:
        db.add(ConnectionParam(connection_id=connection.id, param_name="services.management_scope", param_value=scopes[scenario]))
    if scenario == "receiver_none":
        db.add(ConnectionParam(connection_id=peer_connection.id, param_name="services.management_scope",
                               param_value="none"))
    if scenario == "receiver_invalid":
        db.add(ConnectionParam(connection_id=peer_connection.id, param_name="services.management_scope", param_value="personal"))
    if scenario == "paused":
        parent.paused = True
        parent.data = {"language": "en", "pause_reasons": ["user"]}
    elif scenario == "round_limit":
        parent.data = {"language": "en", "collab_rounds": runtime_settings.WORK_ASK_AGENT_MAX_ROUNDS}
    elif scenario == "terminal":
        parent.status = WorkStatus.SUCCESS
    await db.flush()
    if scenario.endswith("_scope_revoked") or scenario.endswith("_scope_restored"):
        changing_connection = connection if scenario.startswith("sender") else peer_connection
        setting = ConnectionParam(connection_id=changing_connection.id, param_name="services.management_scope",
                                  param_value="none" if scenario.endswith("_scope_restored") else "team")
        db.add(setting)
        await db.flush()
        if scenario.endswith("_scope_restored"):
            with pytest.raises(PermissionError):
                await require_internal_peer_contact(sender.id, peer.id, connection_id=connection.id)
            setting.param_value = "team"
        else:
            await require_internal_peer_contact(sender.id, peer.id, connection_id=connection.id)
            setting.param_value = "none"
    elif scenario.endswith("_team_revoked") or scenario.endswith("_team_added"):
        changing = sender if scenario.startswith("sender") else peer
        if scenario.endswith("_team_revoked"):
            await require_internal_peer_contact(sender.id, peer.id, connection_id=connection.id)
            await db.execute(delete(AgentTeam).where(AgentTeam.agent_id == changing.id, AgentTeam.team_id == team.id))
        else:
            with pytest.raises(PermissionError):
                await require_internal_peer_contact(sender.id, peer.id, connection_id=connection.id)
            db.add(AgentTeam(agent_id=changing.id, team_id=team.id))
    elif scenario in {"sender_inactive", "sender_missing", "receiver_missing"}:
        await require_internal_peer_contact(sender.id, peer.id, connection_id=connection.id)
        if scenario == "sender_inactive":
            connection.active = False
        else:
            await db.delete(connection if scenario == "sender_missing" else peer_connection)
    elif scenario in {"sender_deleted", "receiver_deleted"}:
        await require_internal_peer_contact(sender.id, peer.id, connection_id=connection.id)
        (sender if scenario == "sender_deleted" else peer).soft_delete()
    await db.flush()
    scheduled = []
    monkeypatch.setattr(runner, "go_next", lambda work_id, **kwargs: scheduled.append(work_id))

    ctx = McpToolContext(agent_id=sender.id, runtime="internal",
                         work_id=None if scenario == "outside_work" else parent.id)
    recipient = str(identity.id) if scenario == "canonical_uuid" else f"agent:{peer.id}"
    if scenario == "self":
        recipient = f"agent:{sender.id}"
    errors = {"denied": "not authorized", "paused": "paused", "round_limit": "limit",
              "terminal": "terminal", "outside_work": "work_run", "self": "another agent",
              "scope_none": "not authorized", "scope_invalid": "not authorized",
              "receiver_none": "not authorized", "receiver_inactive": "not authorized",
              "sender_inactive": "no active", "sender_missing": "no active", "receiver_missing": "not authorized",
              "sender_deleted": "unavailable", "receiver_deleted": "does not exist",
              "sender_team_revoked": "not authorized", "receiver_team_revoked": "not authorized",
              "receiver_invalid": "not authorized", "sender_scope_revoked": "not authorized",
              "receiver_scope_revoked": "not authorized",
              "matrix_denied": "not authorized"}
    if scenario in errors:
        execution = ToolExecutionContext(uuid4(), "messenger_send_message_to_user")
        error_type = mcp.PeerWorkRequired if scenario == "outside_work" else RuntimeError
        with tool_execution(execution), pytest.raises(error_type, match=errors[scenario]):
            await mcp.mcp_send_message_to_user(ctx, recipient, "**Synthetic** update", "internal",
                **({"wait_for_reply": wait_for_reply} if wait_for_reply is not None else {}))
        assert execution.wait_for_children is False
        assert scheduled == []
        assert await db.scalar(select(Work.id).where(Work.parent_id == parent.id)) is None
        return

    execution = ToolExecutionContext(uuid4(), "messenger_send_message_to_user")
    with tool_execution(execution):
        result = await mcp.mcp_send_message_to_user(ctx, recipient, "**Synthetic** update", "internal",
            **({"wait_for_reply": wait_for_reply} if wait_for_reply is not None else {}))
    assert execution.wait_for_children is (wait_for_reply is True)
    await db.flush()
    assert len(scheduled) == 1
    child = await db.get(Work, scheduled[0])
    assert child is not None
    assert child.agent_id == peer.id
    assert child.requester_agent_id == sender.id
    assert child.parent_id == child.source_work_id == parent.id
    assert child.data["delegated"] is True
    assert child.auto_approve is False
    assert "<strong>Synthetic</strong>" in child.objective
    assert f"galaris://work/{child.id}" in result
    assert "waiting" in result.lower()


@pytest.mark.asyncio
async def test_concurrent_messaging_calls_keep_separate_authorized_channels(monkeypatch):
    from app.messenger import service

    async def select(_agent_id, kind):
        await asyncio.sleep(0)
        return SimpleNamespace(kind=kind, connection_id=19 if kind == "internal" else 23, close=AsyncMock())
    monkeypatch.setattr(service, "messenger_for_agent_kind", select)
    context = McpToolContext(agent_id=7, runtime="internal", resources={"checkpoint": object()})
    chat, talk = await asyncio.gather(
        mcp.bind_messenger_tool_context(context, {"channel": "internal"}),
        mcp.bind_messenger_tool_context(context, {"channel": "nextcloud_talk"}),
    )
    assert chat.resource("connection_id") == 19
    assert talk.resource("connection_id") == 23
    assert "connection_id" not in context.resources


@pytest.mark.asyncio
async def test_messaging_binding_respects_explicit_channel_and_rejects_unavailable_channel(monkeypatch):
    from app.messenger import service

    close = AsyncMock()
    resolver = AsyncMock(return_value=SimpleNamespace(kind="telegram", connection_id=23, close=close))
    monkeypatch.setattr(service, "messenger_for_agent_kind", resolver)
    fallback = AsyncMock()
    monkeypatch.setattr(mcp, "_resolve_agent_messenger", fallback)
    context = McpToolContext(agent_id=7, runtime="internal", work_id=uuid4())
    bound = await mcp.bind_messenger_tool_context(context, {"channel": "telegram"})
    assert bound.resource("connection_id") == 23
    close.assert_awaited_once()
    resolver.side_effect = ValueError("Synthetic channel unavailable")
    with pytest.raises(ValueError, match="unavailable"):
        await mcp.bind_messenger_tool_context(context, {"channel": "telegram"})
    fallback.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("wait_for_reply", [False, True])
async def test_delivery_reuses_the_authorized_connection_without_selecting_again(db, monkeypatch, wait_for_reply):
    from app.messenger import service
    from app.services.contracts import ToolExecutionContext, tool_execution

    messenger = SimpleNamespace(kind="telegram", connection_id=23, supports=lambda capability: True,
        send_to_user=AsyncMock())
    monkeypatch.setattr(service, "messenger_for_agent_connection", AsyncMock(return_value=messenger))
    reselection = AsyncMock()
    monkeypatch.setattr(service, "messenger_for_agent_kind", reselection)
    monkeypatch.setattr(mcp, "_resolve_work_recipient_id", AsyncMock(return_value="human-42"))
    resolved, user = await mcp._resolve_user_delivery(
        McpToolContext(agent_id=7, runtime="internal", resources={"connection_id": 23}),
        "Synthetic human", "en", channel="telegram",
    )
    assert resolved is messenger and user == "human-42"
    execution = ToolExecutionContext(uuid4(), "messenger_send_message_to_user")
    with tool_execution(execution):
        await mcp.mcp_send_message_to_user(
            McpToolContext(agent_id=7, runtime="internal", resources={"connection_id": 23}),
            "Synthetic human", "Synthetic update", channel="telegram", wait_for_reply=wait_for_reply)
    messenger.send_to_user.assert_awaited_once_with("human-42", "Synthetic update")
    assert execution.wait_for_children is False
    reselection.assert_not_awaited()


@pytest.mark.asyncio
async def test_explicit_channel_is_strict_and_never_uses_context_fallback(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.messenger import service

    messenger = type(
        "FakeMessenger",
        (),
        {
            "connection_id": 19,
            "supports": lambda _self, capability: capability is Capability.SEND,
        },
    )()
    exact_resolver = AsyncMock(return_value=messenger)
    fallback = AsyncMock()
    recipient_resolver = AsyncMock(return_value="@nicolas:example.test")
    monkeypatch.setattr(service, "messenger_for_agent_kind", exact_resolver)
    monkeypatch.setattr(mcp, "_resolve_context_messenger", fallback)
    monkeypatch.setattr(mcp, "_resolve_work_recipient_id", recipient_resolver)

    resolved, user_id = await mcp._resolve_user_delivery(  # pyright: ignore[reportPrivateUsage]
        McpToolContext(agent_id=7, runtime="internal"),
        "Nicolas",
        "en",
        channel="telegram",
    )

    assert resolved is messenger
    assert user_id == "@nicolas:example.test"
    exact_resolver.assert_awaited_once_with(7, "telegram")
    fallback.assert_not_awaited()


@pytest.mark.asyncio
async def test_work_pinned_connection_must_keep_declared_platform(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work_id = uuid4()
    monkeypatch.setattr(
        mcp,
        "_work_data",
        AsyncMock(
            return_value={
                "messenger_connection_id": 19,
                "message_platform": "matrix",
            }
        ),
    )
    from app.messenger import service

    exact_resolver = AsyncMock(
        return_value=type("FakeMessenger", (), {"kind": "telegram"})()
    )
    monkeypatch.setattr(service, "messenger_for_agent_connection", exact_resolver)

    with pytest.raises(NotSupported, match="no longer uses matrix"):
        await mcp._resolve_agent_messenger(  # pyright: ignore[reportPrivateUsage]
            7,
            "en",
            work_id,
        )

    exact_resolver.assert_awaited_once_with(7, 19)


@pytest.mark.asyncio
async def test_addressed_work_without_connection_does_not_fall_back_cross_channel(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work_id = uuid4()
    monkeypatch.setattr(
        mcp,
        "_work_data",
        AsyncMock(return_value={"message_platform": "matrix"}),
    )
    from app.messenger import service

    fallback = AsyncMock()
    monkeypatch.setattr(service, "messenger_for_agent", fallback)

    with pytest.raises(NotSupported, match="cross-channel fallback is disabled"):
        await mcp._resolve_agent_messenger(  # pyright: ignore[reportPrivateUsage]
            7,
            "en",
            work_id,
        )

    fallback.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("agent_id,is_ai,expected_type", [(None, False, "human"), (42, True, "agent"), (None, True, "bot")])
async def test_search_users_exposes_exact_ids_without_contact_state(
    monkeypatch: pytest.MonkeyPatch,
    agent_id: int | None,
    is_ai: bool,
    expected_type: str,
) -> None:
    from app.messenger import service
    from core.database import database

    local_user_id = uuid4()
    monkeypatch.setattr(
        service,
        "search_agent_users",
        AsyncMock(
            return_value=[
                (
                    19,
                    3,
                    "matrix",
                    MessengerUser(
                        id=local_user_id,
                        service_id=3,
                        external_id="@nicolas:example.test",
                        display_name="Nicolas",
                        agent_id=agent_id,
                        is_ai=is_ai,
                    ),
                )
            ]
        ),
    )
    monkeypatch.setattr(mcp, "_context_language", AsyncMock(return_value="en"))

    @asynccontextmanager
    async def session() -> AsyncIterator[None]:
        yield None

    monkeypatch.setattr(database, "get_db_session", session)

    monkeypatch.setattr("app.services.facade.get_services_by_ids",
        AsyncMock(return_value={3: SimpleNamespace(code="matrix-primary")}))
    result = await mcp.mcp_search_users(
        McpToolContext(agent_id=7, runtime="internal")
    )

    assert f"id: {local_user_id}" in result
    assert "external_id: @nicolas:example.test" in result
    assert "service_code: matrix-primary" in result
    assert "connection_id:" not in result
    assert "channel: matrix" in result
    assert f"type: {expected_type}" in result
    assert ("agent_id: 42" in result) == (agent_id is not None)
    assert "contact_id" not in result


@pytest.mark.asyncio
async def test_room_history_returns_structured_page_and_forwards_cursor(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from core.database import database

    sender_id = uuid4()
    room_id = uuid4()
    file_id = uuid4()
    sender = MessengerUser(
        id=sender_id,
        service_id=3,
        external_id="@alice:test",
        display_name="Alice",
    )
    room = Room(
        id=room_id,
        connection_id=19,
        external_id="!room:test",
        label="!room:test",
        kind="group",
        conversation_type="text",
    )
    attachment = File(
        id=file_id,
        connection_id=19,
        external_identifier="file-1",
        name="report.pdf",
        mime_type="application/pdf",
        size_bytes=12,
        kind="document",
        remote_url="https://private.test/report.pdf",
    )
    message = Message(
        id=(message_id := uuid4()),
        connection_id=19,
        service_id=3,
        platform="matrix",
        remote_message_id="message-7",
        direction="inbound",
        text="hello",
        reply_to="message-6",
        created_at=datetime.fromtimestamp(123, tz=timezone.utc),
    )
    message.sender = sender
    message.room = room
    message.files = [attachment]
    message.service_code = "matrix-primary"
    history_page = AsyncMock(
        return_value=HistoryPage(
            messages=[message],
            has_more=True,
            next_cursor="next-page",
        )
    )
    messenger = type("FakeMessenger", (), {"history_page": history_page})()
    resolver = AsyncMock(return_value=messenger)
    monkeypatch.setattr(mcp, "_resolve_context_messenger", resolver)
    monkeypatch.setattr(mcp, "_context_language", AsyncMock(return_value="en"))

    @asynccontextmanager
    async def session() -> AsyncIterator[None]:
        yield None

    monkeypatch.setattr(database, "get_db_session", session)

    result = await mcp.mcp_room_history(
        McpToolContext(agent_id=7, runtime="internal"),
        "!room:test",
        limit=50,
        cursor="previous-page",
    )

    assert isinstance(result, dict)
    assert result["room_id"] == str(room_id)
    assert result["external_room_id"] == "!room:test"
    assert result["messages"][0]["id"] == str(message_id)
    assert result["messages"][0]["external_id"] == "message-7"
    assert result["messages"][0]["sender"] == {
        "id": str(sender_id),
        "external_id": "@alice:test",
        "display_name": "Alice",
    }
    assert result["messages"][0]["attachments"] == [
        {
            "id": str(file_id),
            "uri": f"matrix-primary://!room:test/{file_id}",
            "external_identifier": "file-1",
            "name": "report.pdf",
            "mime": "application/pdf",
            "size": 12,
            "kind": "document",
        }
    ]
    assert result["page"] == {
        "limit": 50,
        "count": 1,
        "has_more": True,
        "next_cursor": "next-page",
    }
    history_page.assert_awaited_once_with(
        "!room:test",
        50,
        "previous-page",
    )


@pytest.mark.asyncio
async def test_list_rooms_returns_exact_connection_rooms(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from core.database import database

    room_id = uuid4()
    rooms = [
        Room(
            id=room_id,
            connection_id=19,
            external_id="talk-token",
            label="Projet Galaris",
            kind="group",
            conversation_type="text",
        )
    ]
    list_rooms = AsyncMock(return_value=rooms)
    messenger = type(
        "FakeMessenger",
        (),
        {"kind": "nextcloud_talk", "rooms": list_rooms},
    )()
    resolver = AsyncMock(return_value=messenger)
    monkeypatch.setattr(mcp, "_resolve_context_messenger", resolver)
    monkeypatch.setattr(mcp, "_context_language", AsyncMock(return_value="en"))

    @asynccontextmanager
    async def session() -> AsyncIterator[None]:
        yield None

    monkeypatch.setattr(database, "get_db_session", session)
    context = McpToolContext(agent_id=7, runtime="internal", work_id=uuid4())

    result = await mcp.mcp_list_rooms(context)

    assert result == {
        "channel": "nextcloud_talk",
        "count": 1,
        "rooms": [
            {
                "id": str(room_id),
                "external_id": "talk-token",
                "label": "Projet Galaris",
                "kind": "group",
                "conversation_type": "text",
            }
        ],
    }
    resolver.assert_awaited_once_with(context, "en")
    list_rooms.assert_awaited_once_with()


@pytest.mark.asyncio
async def test_room_send_failure_is_a_tool_error_not_a_success_message(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from core.database import database

    send = AsyncMock(side_effect=RuntimeError("provider unavailable"))
    messenger = type(
        "FakeMessenger",
        (),
        {"connection_id": 19, "send_to_room": send},
    )()
    monkeypatch.setattr(
        mcp,
        "_resolve_context_messenger",
        AsyncMock(return_value=messenger),
    )
    monkeypatch.setattr(mcp, "_context_language", AsyncMock(return_value="en"))

    @asynccontextmanager
    async def session() -> AsyncIterator[None]:
        yield None

    monkeypatch.setattr(database, "get_db_session", session)

    with pytest.raises(RuntimeError, match="provider unavailable"):
        await mcp.mcp_room_send_message(
            McpToolContext(agent_id=7, runtime="internal", work_id=uuid4()),
            "room-1",
            "hello",
        )


@pytest.mark.asyncio
async def test_work_room_send_message_allows_two_identical_explicit_calls(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from core.database import database

    send = AsyncMock()
    messenger = type(
        "FakeMessenger",
        (),
        {"connection_id": 19, "send_to_room": send},
    )()
    monkeypatch.setattr(
        mcp,
        "_resolve_context_messenger",
        AsyncMock(return_value=messenger),
    )
    monkeypatch.setattr(mcp, "_context_language", AsyncMock(return_value="en"))

    @asynccontextmanager
    async def session() -> AsyncIterator[None]:
        yield None

    monkeypatch.setattr(database, "get_db_session", session)
    context = McpToolContext(agent_id=7, runtime="internal", work_id=uuid4())

    await mcp.mcp_room_send_message(context, "room-1", "same message")
    await mcp.mcp_room_send_message(context, "room-1", "same message")

    assert send.await_count == 2
    send.assert_awaited_with("room-1", "same message")
