"""The Connections picker reads catalog labels without exposing Service credentials."""

from datetime import datetime, timezone
from typing import Any

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, AgentTeam, Title
from app.connection.models import Connection
from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team.models import Team, TeamUser
from core.user.models import User
from core.user.user_service import encrypt_password


_PATH = "/api/connections/service-options"
_RELAY = "http://127.0.0.1:8000/api/services/desktop-mcp/767939fa-28e1-4d18-964b-da453eec893d/mcp"
_PASSWORD = "Synthetic login for the Service catalogue picker"
_TOKEN = "synthetic-picker-mcp-token"
_HEADER = "synthetic-picker-mcp-header"
_DEFAULT = "synthetic-picker-legacy-default"
_GLOBAL_SECRET = "synthetic-picker-global-password"
_STALE = "synthetic-picker-undeclared-global"
_ISSUER = "https://identity.example.test/synthetic-calendar"


@pytest.mark.asyncio
async def test_connection_service_options_match_fastapi_under_the_current_role(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        codes = ("AGENT_ACCESS", "CONNECTION_ACCESS", "CONNECTION_EDIT", "SERVICE_ACCESS", "SERVICE_EDIT")
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        reader, editor, service_only = [Role(code=f"synthetic-picker-{name}", privileges=[privileges[c] for c in grants])
            for name, grants in (("reader", ("AGENT_ACCESS", "CONNECTION_ACCESS")),
                                 ("editor", ("CONNECTION_EDIT", "SERVICE_EDIT")), ("services", ("SERVICE_ACCESS",)))]
        password = encrypt_password(_PASSWORD)
        user, colleague = [User(email=f"synthetic-picker-{name}@example.com", is_active=True, hashed_password=password)
                           for name in ("reader", "colleague")]
        title = Title(label="Synthetic picker account holder", gender="N")
        team = Team(name="Synthetic picker team")
        timestamp = datetime(2026, 1, 21, 12, 0, 0, tzinfo=timezone.utc)
        connector = ServiceModel(
            code="synthetic-picker-connector", label="Synthetic team connector", description="Synthetic catalogue entry",
            icon={"data": "c3ludGhldGlj", "encoding": "base64", "media_type": "image/png"},
            capabilities=["http.mcp"], created_at=timestamp, updated_at=timestamp.replace(microsecond=2000),
            mcp_config={"type": "http", "url": _RELAY, "headers": {"X-Private": _HEADER},
                        "auth": {"type": "bearer", "param": "credential", "token_static": _TOKEN}},
            connection_schema={"params": {"credential": {"type": "string", "default": _DEFAULT},
                                          "region": {"type": "string", "default": "zone-a"},
                                          "unset": {"type": "password"}}},
            global_params={"credential": {"value": _GLOBAL_SECRET, "forced": True},
                           "region": {"value": "zone-b", "forced": True}, "undeclared": {"value": _STALE}},
        )
        no_account = ServiceModel(
            code="synthetic-picker-unconnected", label="Synthetic unconnected calendar", can_disable=False,
            rest_config={}, listener_config={}, file_share_config={},
            calendar_config={"settings": {"source_kind": "caldav", "auth_type": "oauth", "issuer": _ISSUER}},
        )
        writer.add_all([reader, editor, service_only, user, colleague, title, team, connector, no_account])
        await writer.flush()
        agent = Agent(user_id=colleague.id, title_id=title.id, code="synthetic-picker-agent", first_name="Synthetic",
                      last_name="Picker colleague", agent_driver="internal")
        writer.add_all([agent, TeamUser(team_id=team.id, user_id=user.id),
                        Assignment(user_id=user.id, role_id=reader.id, is_default=True),
                        Assignment(user_id=user.id, role_id=editor.id, is_default=False),
                        Assignment(user_id=colleague.id, role_id=service_only.id, is_default=True)])
        await writer.flush()
        writer.add_all([AgentTeam(team_id=team.id, agent_id=agent.id),
                        Connection(agent_id=agent.id, service_id=connector.id, active=True)])
        connector_id, no_account_id, editor_id = connector.id, no_account.id, editor.id
        service_edit_id, connection_edit_id = privileges["SERVICE_EDIT"].id, privileges["CONNECTION_EDIT"].id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def token_for(account: User) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": account.email, "password": _PASSWORD})
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        async def same(headers: dict[str, str], status: int = 200, suffix: str = "") -> list[dict[str, Any]]:
            old = await legacy.get(_PATH + suffix, headers=headers)
            new = await native.get(_PATH + suffix, headers=headers)
            assert old.status_code == new.status_code == status, (old.text, new.text)
            if status != 200:
                assert old.json() == new.json()
                return []
            assert all(value not in new.text for value in (_RELAY, _TOKEN, _HEADER, _DEFAULT, _GLOBAL_SECRET, _STALE, _ISSUER))
            actual, expected = new.json(), old.json()
            order = [row["code"] for row in actual]
            assert order == [row["code"] for row in expected] == sorted(order)
            differences = [f"{a['code']}.{key}" for a, e in zip(actual, expected, strict=True)
                           for key in sorted(a.keys() | e.keys())
                           if key not in a or key not in e or a[key] != e[key]]
            assert not differences, ", ".join(differences)
            return actual

        actor, rejected = await token_for(user), await token_for(colleague)
        await same({}, 401)
        await same(rejected, 403)
        rows = await same(actor)
        assert all(row["global_params"] == {} for row in rows)
        assert await same(actor, suffix="?agent_id=-1&limit=1") == rows
        catalogue = {row["id"]: row for row in rows}
        connection_list = await native.get("/api/connections/overview", headers=actor)
        assert connection_list.status_code == 200, connection_list.text
        [account] = connection_list.json()
        assert account["service_id"] == connector_id and not account["managed"]
        option = catalogue[account["service_id"]]
        assert option["label"] == "Synthetic team connector" and option["can_edit"] and option["desktop_mcp_relay"]
        assert option["mcp_config"] == {"type": "http", "auth": {"type": "bearer"}}
        assert option["connection_schema"]["params"]["credential"] == {"type": "password", "default": ""}
        secondary = catalogue[no_account_id]
        assert secondary["has_calendar"] and secondary["has_function_permissions"] and not secondary["can_edit"]
        assert not any(secondary[key] for key in ("has_api", "has_listener", "has_file_share"))
        assert secondary["calendar_config"] == {"settings": {"source_kind": "caldav", "auth_type": "oauth"}}

        # Another assigned role does not affect the reader until explicitly selected.
        swap = await native.post("/api/authorize/switch-role", json={"role_id": editor_id}, headers=actor)
        assert swap.status_code == 200, swap.text
        editor_headers = {"Authorization": f"Bearer {swap.json()['access_token']}"}
        globals_ = {row["id"]: row["global_params"] for row in await same(editor_headers)}
        assert globals_[connector_id] == {
            "region": {"value": "zone-b", "configured": True, "secret": False, "forced": True},
            "credential": {"value": None, "configured": True, "secret": True, "forced": True},
            "unset": {"value": None, "configured": False, "secret": True, "forced": False},
        }

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == editor_id,
                                                              RolePrivilege.privilege_id == service_edit_id))
        assert all(row["global_params"] == {} for row in await same(editor_headers))
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == editor_id,
                                                              RolePrivilege.privilege_id == connection_edit_id))
        await same(editor_headers, 403)
