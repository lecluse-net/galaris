"""The application authenticates callers and checks policies before forwarding to Rust."""

import hmac
import json
from types import SimpleNamespace
from uuid import uuid4

import httpx
import pytest
from fastmcp import Client
from sqlalchemy import select

from app.agent.models import Agent, Title
from app.connection.facade import get_or_create_connection, set_connection_function_state
from app.file_share import galaris_provider, resource_service
from app.file_share.resource_contracts import ResourceContext
from app.project import facade
from app.services.mcp_loader import build_agent_mcp, build_galaris_fastmcp
from app.services.models import Service
from core import settings


@pytest.mark.asyncio
async def test_project_dispatch_and_revocation(db, monkeypatch):
    monkeypatch.setattr(settings, "APP_HOST", "https://workshop.example.test:8443")
    title = Title(label="Synthetic coordinator", gender="X")
    db.add(title)
    await db.flush()
    agent = Agent(title_id=title.id, first_name="Synthetic", last_name="Workshop", code=uuid4().hex)
    db.add(agent)
    await db.commit()
    service = await db.scalar(select(Service.id).where(Service.code == "project"))
    connection = await get_or_create_connection(service, agent.id, active=True)
    topic = str(uuid4())
    uri = f"document://{uuid4()}"
    cases = {
        "list": {"project_id": 12, "mine": True, "open": True},
        "get": {"id": 8},
        "catalog": {},
        "preview": {"id": 8, "parent_id": None},
        "create": {"project_id": 12, "title": "Synthetic workshop"},
        "configure": {"catalog": "trackers", "code": "test", "label": "Test", "position": 60},
    }
    for action, fields in {
        "edit": {"fields": {"project_id": 12, "due_date": None}},
        "transition": {"status": "DONE"},
        "move": {"parent_id": None, "preview_token": "synthetic"},
        "transfer": {"owner_user_id": 25},
        "share": {"level": "private", "grants": []},
        "comment": {"content": "<p>Synthetic</p>", "resource_uris": [uri]},
        "attach": {"resource_uri": uri},
        "time": {"spent_on": "2026-01-02", "duration_minutes": 10},
        "archive": {"archived": True},
        "link": {"target_id": 9},
        "unlink": {"target_id": 9, "relation_type": "RELATED"},
        "topic": {"topic_id": topic},
        "untopic": {"topic_id": topic},
        "work": {"work_id": str(uuid4())},
    }.items():
        cases[action] = {"id": 8, "expected_lock_version": 1, **fields}

    requests = []
    real_send = httpx.AsyncClient.send

    async def send(client, request, **kwargs):
        if request.url.host != "rust-backend":
            return await real_send(client, request, **kwargs)
        assert request.url.path == "/internal/project"
        assert request.headers["host"] == "workshop.example.test:8443"
        mac = hmac.new(
            settings.ENCRYPTION_MASTER_KEY.encode(),
            b"project-relay-v1\0" + request.content,
            "sha256",
        )
        assert hmac.compare_digest(mac.hexdigest(), request.headers["X-Project-Signature"])
        envelope = json.loads(request.content)
        assert envelope["agent_id"] == agent.id
        requests.append(envelope)
        return httpx.Response(200, request=request, json={"id": 8, "title": "Synthetic workshop"})

    monkeypatch.setattr(httpx.AsyncClient, "send", send)
    for action in cases:
        await set_connection_function_state(connection.id, f"project_{action}", "enabled")
    await db.commit()
    async def fresh():
        return True

    for surface in (None, "project"):
        turn = SimpleNamespace(editor_tool_surface=surface, project_task_id=8, assert_fresh_before_effect=fresh)
        chat = await build_agent_mcp(agent.id, conversation_only=True,
            allowed_tool_names={"project_get", "project_edit", "project_configure", "project_archive"},
            resources={"conversation_turn": turn, "authorization_context": "principal:synthetic-project"})
        async with Client(chat) as panel:
            names = {tool.name for tool in await panel.list_tools()}
            assert names == ({"project_get", "project_edit"} if surface else {"project_get"})
            if surface:
                count = len(requests)
                wrong = await panel.call_tool("project_edit", {**cases["edit"], "id": 9}, raise_on_error=False)
                assert wrong.is_error and len(requests) == count
                await panel.call_tool("project_edit", cases["edit"])
                assert requests[-1]["payload"]["id"] == 8

    server = build_galaris_fastmcp(agent.id, runtime="internal", enabled_service_codes={"project"})
    async with Client(server) as client:
        tools = {item.name: item for item in await client.list_tools()}
        assert {name for name in tools if name.startswith("project_")} == {
            f"project_{action}" for action in cases
        }
        for action, fields in cases.items():
            name = f"project_{action}"
            assert {"agent_id", "ctx", "approved_connection"}.isdisjoint(tools[name].input_schema["properties"])
            response = await client.call_tool(name, fields)
            assert response.structured_content["id"] == 8
            forwarded = requests[-1]
            assert forwarded["action"] == action
            if action in {"list", "create", "edit"}:
                assert forwarded["payload"]["project_id"] == 12
            if action == "move":
                assert forwarded["payload"]["preview_token"] == "synthetic"
            if action == "edit":
                assert forwarded["payload"]["due_date"] is None
            if "expected_lock_version" in fields or action == "create":
                assert forwarded["payload"]["event_id"]
        monkeypatch.setattr(galaris_provider, "_project_reader", facade.read_project_resource)
        ctx = ResourceContext(agent_id=agent.id, runtime="internal")
        ref = "galaris://project_task/8"
        assert (await resource_service.resource_info(ctx, ref)).metadata[
            "label"
        ] == "Synthetic workshop"
        count = len(requests)
        await set_connection_function_state(connection.id, "project_get", "disabled")
        await db.commit()
        assert (await client.call_tool("project_get", {"id": 8}, raise_on_error=False)).is_error
        with pytest.raises((FileNotFoundError, PermissionError)):
            await resource_service.resource_info(ctx, ref)
        assert len(requests) == count
