"""Differential coverage of the agent's read-only Service permissions screen."""

from pathlib import Path
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select

from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.models import ConnectionFunctionState, ConnectionParam, ServiceFunctionState
from app.harnesses.models import HarnessExecutionConfiguration
from app.services import ServiceModel
from app.services.mandatory_services import sync_integrated_service_connections
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware, get_db_session
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


def test_native_permission_metadata_matches_registered_software():
    from app.services.permission_catalog import render_native_permission_catalog

    package = Path(__file__).parents[1] / "native_permission_catalog.json"
    assert package.read_text(encoding="utf-8") == render_native_permission_catalog()


@pytest.mark.asyncio
async def test_native_service_permissions_match_fastapi_for_real_actor_and_saved_rules(
    committed_database, monkeypatch, unused_tcp_port,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    suffix = uuid4().hex[:8]
    password = "Synthetic permission browser test 19"
    private = "synthetic-password-never-permission-output"
    async with committed_database.begin() as writer:
        codes = ("PERMISSION_ACCESS", "AGENT_MANAGE_ALL")
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        viewer = Role(code=f"synthetic-viewer-{suffix}", privileges=[privileges["PERMISSION_ACCESS"]])
        no_permission = Role(code=f"synthetic-unauthorized-{suffix}", privileges=[])
        all_agents = Role(code=f"synthetic-global-{suffix}", privileges=list(privileges.values()))
        users = [User(email=f"permissions-{kind}-{suffix}@example.com", hashed_password=encrypt_password(password),
                      is_active=True, language="en") for kind in ("owner", "other", "inactive-role")]
        title = Title(label=f"Synthetic permission inventory {suffix}", gender="X")
        writer.add_all([viewer, no_permission, all_agents, title, *users])
        await writer.flush()
        manager, other, wrong_role = users
        emails = [user.email for user in users]
        writer.add_all([
            Assignment(user_id=manager.id, role_id=viewer.id, is_default=True),
            Assignment(user_id=other.id, role_id=viewer.id, is_default=True),
            Assignment(user_id=other.id, role_id=all_agents.id, is_default=False),
            Assignment(user_id=wrong_role.id, role_id=no_permission.id, is_default=True),
            Assignment(user_id=wrong_role.id, role_id=all_agents.id, is_default=False),
        ])
        agent = Agent(user_id=manager.id, title_id=title.id, code=f"permissions-{suffix}",
                      first_name="Synthetic", last_name="Permission Owner", agent_driver="internal")
        writer.add(agent)
        await writer.flush()
        agent_id, global_role = agent.id, all_agents.id
    async with get_db_session() as writer:
        await sync_integrated_service_connections(agent_id)
        fixture = ServiceModel(code=f"synthetic-offline-{suffix}", label="Synthetic unavailable MCP",
            mcp_config={"type":"http","url":f"http://127.0.0.1:{unused_tcp_port}/mcp"},
            connection_schema={"params":{
                "network_filter":{"type":"password"},
                "allow_local_network":{"type":"string"},
                "network_filter_mode":{"type":"string","default":"allow"},
                "permission_methods":{"type":"string"},
            }}, global_params={"allow_local_network":{"value":"false","forced":True},
                               "permission_methods":{"value":"GET","forced":False}})
        writer.add(fixture)
        await writer.flush()
        account = Connection(agent_id=agent_id, service_id=fixture.id, active=False)
        writer.add(account)
        await writer.flush()
        connection_id = account.id
        writer.add_all([
            ConnectionParam(connection_id=connection_id, param_name="network_filter", param_value=private),
            ConnectionParam(connection_id=connection_id, param_name="allow_local_network", param_value="true"),
            ConnectionParam(connection_id=connection_id, param_name="permission_methods", param_value="HEAD"),
            ServiceFunctionState(service_id=fixture.id, function_name="lookup", capability_kind="tool", state="ask", enabled=True),
            ConnectionFunctionState(connection_id=connection_id, function_name="lookup", capability_kind="tool", enabled=False),
            ServiceFunctionState(service_id=fixture.id, function_name="summary", capability_kind="prompt", state="ask", enabled=True),
            ServiceFunctionState(service_id=fixture.id, function_name="synthetic-hidden", capability_kind="resource", enabled=True),
        ])
        chat = (await writer.scalars(select(Connection).join(ServiceModel).where(
            Connection.agent_id == agent_id, ServiceModel.code == "chat"))).one()
        writer.add(ConnectionParam(connection_id=chat.id, param_name="voice.auto_answer", param_value="true"))
        config = await writer.scalar(select(HarnessExecutionConfiguration).where(
            HarnessExecutionConfiguration.provider_code == "internal"))
        if config is None:
            config = HarnessExecutionConfiguration(provider_code="internal", revision=1)
            writer.add(config)
        config.policy = {"disabled_capabilities": ["voice_calling"]}
        await writer.commit()

    path = f"/api/services/agents/{agent_id}/permissions"
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def token(email):
            native.cookies.clear()
            login = await native.post("/api/auth/login-json", json={"email":email,"password":password})
            assert login.status_code == 200, login.text
            native.cookies.clear()
            return {"Authorization":f"Bearer {login.json()['access_token']}"}

        owners, outsiders, blocked = [await token(email) for email in emails]

        async def same(headers, status, params=None, target=path):
            rust = await native.get(target, headers=headers, params=params)
            python = await legacy.get(target, headers=headers, params=params)
            assert rust.status_code == python.status_code == status, (rust.text, python.text)
            assert private not in rust.text and "set-cookie" not in rust.headers
            assert rust.json() == python.json()
            return rust.json()

        complete = await same(owners, 200)
        assert any(row["service_code"] == "chat" and row["voice_auto_answer"] is True for row in complete["connections"])
        assert any(row["name"] == "voice_call_start" and row["runtime_supported"] is False
                   and row["effective_state"] == "disabled" for row in complete["capabilities"])
        scoped = await same(owners, 200, {"connection_id":connection_id})
        [selected] = scoped["connections"]
        assert selected["parameters"] == {"allow_local_network":"false", "network_filter_mode":"allow", "permission_methods":"HEAD"}
        assert selected["parameter_sources"] == {"allow_local_network":"tool", "network_filter_mode":"software", "permission_methods":"connection"}
        assert scoped["unavailable_catalogs"] == ["Synthetic unavailable MCP"]
        assert [(row["name"], row["policy_state"], row["effective_state"], row["policy_source"]) for row in scoped["capabilities"]] == [
            ("summary", "ask", "disabled", "tool"), ("lookup", "disabled", "disabled", "connection"),
        ]
        assert await same(owners, 200, {"connection_id":connection_id + 1_000_000}) == {
            "connections":[], "capabilities":[], "unavailable_catalogs":[],
        }
        await same(outsiders, 404)
        await same(blocked, 403)
        swapped = await native.post("/api/authorize/switch-role", headers=outsiders, json={"role_id":global_role})
        assert swapped.status_code == 200, swapped.text
        scoped_global = {"Authorization": f"Bearer {swapped.json()['access_token']}"}
        assert await same(scoped_global, 200) == complete
        await same(scoped_global, 404, target=f"/api/services/agents/{agent_id + 1_000_000}/permissions")
        invalid = "Unparseable-Synthetic-Selector-Sentinel"
        path_error = await same(owners, 422, target=f"/api/services/agents/{invalid}/permissions")
        query_error = await same(owners, 422, {"connection_id":invalid})
        for error, expected in ((path_error, ["path", "agent_id"]), (query_error, ["query", "connection_id"])):
            [issue] = error["detail"]
            assert issue["loc"] == expected and "input" not in issue and invalid not in issue["msg"]
        assert (await native.post(path, headers=owners)).status_code == 405
