"""A mounted native MCP server never outlives an operator's current authorization."""

import asyncio
import json
from types import SimpleNamespace
from uuid import uuid4

import httpx
import pytest
from fastmcp import Client
from sqlalchemy import select

from app.agent.models import Agent, Title
from app.browser import mcp as browser_mcp
from app.browser.service import BrowserExecutor
from app.connection.models import Connection, ConnectionFunctionState
from app.services import mandatory_services, mcp_loader
from app.services.models import Service
from app.services.contracts import EXECUTION_META_KEY
from core.database import get_db_session
from core.user.models import User


@pytest.mark.asyncio
@pytest.mark.parametrize("revocation", ["connection", "function"])
async def test_mounted_tool_rechecks_rights_and_keeps_other_agents_operational(committed_database, monkeypatch, revocation):
    requests = []

    def respond(request):
        requests.append(request)
        return httpx.Response(200, json={"session_id": "session", "url": "https://example.org/",
            "title": "Public page", "revision": 1, "content": "Readable", "start": 0,
            "end": 8, "total": 8, "truncated": False, "next_offset": None})

    monkeypatch.setattr(browser_mcp, "browser_executor", BrowserExecutor(
        base_url="http://executor.test", token="synthetic-token", transport=httpx.MockTransport(respond)))
    async with get_db_session() as db:
        title = Title(label="Live authorization", gender="X")
        users = [User(email=f"permissions-{uuid4().hex}@example.test", hashed_password="unused") for _ in range(2)]
        db.add_all([title, *users])
        await db.flush()
        agents = [Agent(user_id=user.id, title_id=title.id, code=f"permissions-{uuid4().hex}", first_name=name,
                        last_name="Synthetic", agent_driver="internal") for user, name in zip(users, ("One", "Two"))]
        db.add_all(agents)
        await db.flush()
        identifiers = [agent.id for agent in agents]
        for identifier in identifiers:
            await mandatory_services.sync_integrated_service_connections(identifier)
        # This scenario exercises revocation of an explicit prior grant.
        browser_connections = list(await db.scalars(select(Connection.id).join(Service).where(
            Connection.agent_id.in_(identifiers), Service.code == "browser")))
        db.add_all(ConnectionFunctionState(connection_id=key, function_name="browser_open", state="enabled")
                   for key in browser_connections)
        directory_connection = await db.scalar(select(Connection.id).join(Service).where(
            Connection.agent_id == identifiers[0], Service.code == "agent"))
        db.add(ConnectionFunctionState(connection_id=directory_connection, function_name="team_list", state="disabled"))
    async with get_db_session():
        servers = [await mcp_loader.build_agent_galaris_fastmcp(identifier, runtime="internal") for identifier in identifiers]
    async with get_db_session() as caller:
        async with Client(servers[0]) as client:
            assert "team_list" not in {tool.name for tool in await client.list_tools()}
            async with get_db_session() as writer:
                override = await writer.scalar(select(ConnectionFunctionState).where(
                    ConnectionFunctionState.connection_id == directory_connection,
                    ConnectionFunctionState.function_name == "team_list"))
                await writer.delete(override)
            first, second, direct = await asyncio.gather(
                client.list_tools(), client.list_tools(), client.call_tool("team_list", {}),
            )
            for listing in (first, second):
                assert [item.name for item in listing].count("team_list") == 1
            assert not direct.is_error
            assert not caller.in_transaction(), "Tool discovery must release its database connection before generation"
    async with Client(servers[0]) as client, Client(servers[1]) as other:
        arguments = {"url": "https://example.org/", "output": "content", "unused": "private"}
        assert not (await client.call_tool("browser_open", arguments)).is_error
        async with get_db_session() as db:
            connection = await db.scalar(select(Connection).join(Service).where(
                Connection.agent_id == identifiers[0], Service.code == "browser"))
            connection_id = connection.id
            if revocation == "connection":
                connection.active = False
            else:
                state = await db.scalar(select(ConnectionFunctionState).where(
                    ConnectionFunctionState.connection_id == connection_id,
                    ConnectionFunctionState.function_name == "browser_open"))
                state.state = "disabled"
        denied = await client.call_tool("browser_open", arguments, raise_on_error=False)
        assert denied.is_error
        assert denied.meta[EXECUTION_META_KEY]["outcome"] == "rejected"
        assert len(requests) == 1, "Revocation must be checked before contacting the executor"
        assert not (await other.call_tool("browser_open", arguments)).is_error
        async with get_db_session() as db:
            if revocation == "connection":
                (await db.get(Connection, connection_id)).active = True
            else:
                state = await db.scalar(select(ConnectionFunctionState).where(
                    ConnectionFunctionState.connection_id == connection_id,
                    ConnectionFunctionState.function_name == "browser_open"))
                state.state = "enabled"
        assert not (await client.call_tool("browser_open", arguments)).is_error
        assert len(requests) == 3


@pytest.mark.asyncio
async def test_editor_conversations_mount_and_execute_only_their_contextual_tools(committed_database):
    from app.process.bpmn import Workflow
    from app.process import native_definitions

    graph = {"nodes": [{"id": "start", "kind": "start"}, {"id": "end", "kind": "end"}],
             "flows": [{"id": "finish", "source": "start", "target": "end"}]}
    async with get_db_session() as db:
        user = User(email=f"editors-{uuid4()}@example.test", hashed_password="synthetic")
        title = Title(label="Editor tools", gender="X")
        db.add_all([user, title])
        await db.flush()
        agent = Agent(user_id=user.id, title_id=title.id, code=f"editor-{uuid4()}",
                      first_name="Synthetic", last_name="Editor", agent_driver="internal")
        db.add(agent)
        await db.flush()
        agent_id = agent.id
        await mandatory_services.sync_integrated_service_connections(agent_id)
        connections = dict((await db.execute(select(Service.code, Connection.id).join(
            Connection, Connection.service_id == Service.id,
        ).where(Connection.agent_id == agent_id, Service.code.in_(("process", "file_sharing"))))).all())
        db.add_all(ConnectionFunctionState(connection_id=connections[service], function_name=name, state="enabled")
                   for service, name in (("process", "process_update"), ("file_sharing", "file_create"),
                                         ("file_sharing", "file_write")))
        process = await native_definitions.create(actor_agent_id=agent_id, title="Original process",
            graph=Workflow.model_validate(graph))
        code = process.code
        assert code is not None

    fresh = True

    async def freshness() -> bool:
        return fresh

    candidates = {"file_read", "file_create", "file_write", "file_delete", "process_update",
        "process_validate", "process_admin_update", "process_activity_complete", "process_start_conversation"}
    async with get_db_session():
        servers = []
        for surface in (None, "document", "process"):
            turn = SimpleNamespace(editor_tool_surface=surface, assert_fresh_before_effect=freshness)
            servers.append(await mcp_loader.build_agent_mcp(agent_id, conversation_only=True,
                allowed_tool_names=candidates, resources={"conversation_turn": turn,
                    "authorization_context": f"principal:synthetic-editor:{surface}"}))

    async with Client(servers[0]) as ordinary, Client(servers[1]) as document, Client(servers[2]) as process_chat:
        common = {"file_read", "process_start_conversation"}
        files = {"file_create", "file_write"}
        assert {tool.name for tool in await ordinary.list_tools()} == common
        assert {tool.name for tool in await document.list_tools()} == common | files
        assert {tool.name for tool in await process_chat.list_tools()} == common | files | {"process_update", "process_validate"}

        created = await document.call_tool("file_create", {"path": "document://", "name": "Synthetic draft",
            "content": "<p>Original passage.</p>"})
        resource = json.loads(created.content[0].text)
        uri = resource["uri"]
        original = json.loads((await document.call_tool("file_read", {"uri": uri})).content[0].text)
        await document.call_tool("file_write", {"uri": uri, "expected_revision": original["revision"],
            "content": "<p>Edited from the document panel.</p>"})
        reopened = json.loads((await document.call_tool("file_read", {"uri": uri})).content[0].text)
        assert "Edited from the document panel." in reopened["content"]
        assert reopened["revision"] > original["revision"]

        edited_graph = {**graph, "nodes": [{"id": "start", "kind": "start", "title": "Review request"},
            {"id": "end", "kind": "end"}]}
        arguments = {"process_code": code, "expected_revision": 1, "title": "Edited process", "graph": edited_graph}
        fresh = False
        stale = await process_chat.call_tool("process_update", arguments, raise_on_error=False)
        assert stale.is_error
        async with get_db_session():
            assert (await native_definitions.read(code, agent_id))["title"] == "Original process"
        fresh = True
        updated = await process_chat.call_tool("process_update", arguments)
        assert not updated.is_error
        async with get_db_session():
            persisted = await native_definitions.read(code, agent_id)
            assert persisted["title"] == "Edited process"
            assert persisted["revision"] > 1
            assert persisted["graph"]["nodes"][0]["title"] == "Review request"
