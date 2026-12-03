"""Use the administration UI's three Connection reads on one real database."""

from datetime import datetime, timezone
from typing import Any

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, AgentTeam, Title
from app.connection.models import Connection, ConnectionParam
from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team.models import Team, TeamUser
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util.encryption import encrypt_value


_PATH = "/api/connections"
_PASSWORD = "Synthetic login for a Connection management notebook 43"
_DIRECT = "Synthetic declared local password"
_INDIRECT = "Synthetic effective local credential"
_HISTORY = "Synthetic old credential with no schema"
_DIALOGUE_ONLY = "Synthetic teammate-only account value"
_GLOBAL = "Synthetic forced service credential"


@pytest.mark.asyncio
async def test_management_reads_show_local_redacted_settings_only_under_live_scope(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    encrypted = encrypt_value(_HISTORY)
    codes = ("CONNECTION_ACCESS", "CONNECTION_EDIT", "AGENT_MANAGE_ALL", "PERMISSION_ACCESS")
    async with committed_database.begin() as writer:
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        assert set(privileges) == set(codes)
        password = encrypt_password(_PASSWORD)
        users = [User(email=f"connection-management-{key}@example.com", is_active=True, hashed_password=password)
                 for key in ("owner", "global", "team", "outside", "no-route")]
        owner, manager, teammate, outside, denied = users
        read_role = Role(code="synthetic-connection-management-read", privileges=[privileges[codes[0]]])
        global_role = Role(code="synthetic-connection-management-global", privileges=[privileges[codes[1]], privileges[codes[2]]])
        deny_role = Role(code="synthetic-connection-management-deny", privileges=[privileges[codes[3]]])
        title = Title(label="Synthetic management scope", gender="N")
        team = Team(name="Synthetic read-only dialogue team")
        custom = ServiceModel(
            code="synthetic-management-get", label="Synthetic management probe",
            mcp_config={"type": "http", "url": "https://provider.example.test/mcp",
                        "auth": {"type": "bearer", "param": "credential", "token_static": _GLOBAL}},
            connection_schema={"params": {
                "password": {"type": "password"}, "credential": {"type": "string"},
                "empty_password": {"type": "password"}, "host": {"type": "string"},
                "unset_password": {"type": "password"},
            }},
            global_params={"password": {"value": _GLOBAL, "forced": True},
                           "host": {"value": "global-only.example.test", "forced": True}},
        )
        another = ServiceModel(code="synthetic-management-other", label="Another synthetic service")
        writer.add_all([*users, read_role, global_role, deny_role, title, team, custom, another])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                        for user, role in ((owner, read_role), (manager, global_role), (denied, deny_role))])
        writer.add(Assignment(user_id=owner.id, role_id=global_role.id))
        readonly_role_id, read_code_id = read_role.id, privileges[codes[0]].id
        agents = [Agent(user_id=user.id, title_id=title.id, code=f"synthetic-management-scope-{index}",
                        first_name="Synthetic", last_name=str(index),
                        deleted_at=datetime(2026, 1, 15, tzinfo=timezone.utc) if index == 0 else None)
                  for index, user in enumerate((owner, teammate, owner, outside, owner))]
        writer.add_all(agents)
        await writer.flush()
        managed_agent_id = agents[2].id
        writer.add_all([TeamUser(team_id=team.id, user_id=owner.id), AgentTeam(team_id=team.id, agent_id=agents[1].id)])
        team_id = team.id
        accounts = []
        for index, agent in enumerate(agents):
            account = Connection(agent_id=agent.id, service_id=custom.id, active=index != 4)
            writer.add(account)
            await writer.flush()
            accounts.append(account)
        other_account = Connection(agent_id=managed_agent_id, service_id=another.id, active=True)
        writer.add(other_account)
        await writer.flush()
        retired_id, team_connection_id, own_id, outside_id, inactive_id = [account.id for account in accounts]
        other_id, service_id = other_account.id, custom.id
        stored = {
            "password": _DIRECT, "credential": _INDIRECT, "empty_password": "",
            "old_token": encrypted, "host": "local-host.example.test", "untyped_blank": "",
            "untyped_null": None, "unset_password": None,
        }
        writer.add_all([ConnectionParam(connection_id=own_id, param_name=name, param_value=value)
                        for name, value in stored.items()])
        writer.add_all([
            ConnectionParam(connection_id=team_connection_id, param_name="host", param_value=_DIALOGUE_ONLY),
            ConnectionParam(connection_id=team_connection_id, param_name="password", param_value=_DIRECT),
        ])

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def sign_in(user: User) -> dict[str, str]:
            native.cookies.clear()
            login = await native.post("/api/auth/login-json", json={"email": user.email, "password": _PASSWORD})
            assert login.status_code == 200, login.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {login.json()['access_token']}"}

        actor, global_actor, rejected = [await sign_in(user) for user in (owner, manager, denied)]

        async def same(path: str, headers: dict[str, str], status: int = 200) -> Any:
            old = await legacy.get(path, headers=headers)
            new = await native.get(path, headers=headers)
            assert old.status_code == new.status_code == status, (old.text, new.text)
            assert old.json() == new.json(), (old.text, new.text)
            assert all(value not in new.text for value in (encrypted, _HISTORY, _DIRECT, _INDIRECT, _GLOBAL))
            return new.json()

        overview = f"{_PATH}/overview"
        initial = await same(overview, actor)
        assert [row["id"] for row in initial] == [team_connection_id, own_id, inactive_id, other_id]
        assert initial[0]["managed"] is False
        assert initial[0]["params"] == {} and initial[0]["configured_params"] == []
        assert _DIALOGUE_ONLY not in repr(initial)
        own = initial[1]
        safe = {
            "password": None, "credential": None, "empty_password": None,
            "old_token": None, "host": "local-host.example.test", "untyped_blank": "",
            "untyped_null": None, "unset_password": None,
        }
        configured = ["credential", "old_token", "password"]
        assert own["managed"] and own["params"] == safe and own["configured_params"] == configured
        assert initial[2]["active"] is False
        assert initial[3]["params"] == {} and initial[3]["configured_params"] == []
        paged = await same(f"{overview}?skip=1&limit=1", actor)
        assert paged == [own]

        rows = await same(_PATH, actor)
        assert [row["id"] for row in rows] == [own_id, inactive_id, other_id]
        assert set(rows[0]) == {"id", "active", "agent_id", "service_id"}
        visible = await same(f"{_PATH}?agent_id={managed_agent_id}&service_id={service_id}&active_only=YES&limit=500", actor)
        assert visible == [rows[0]]
        assert await same(f"{_PATH}?service_id={service_id}&active_only=true&skip=1&limit=1", actor) == []
        assert await same(f"{_PATH}?agent_id=-1", actor) == []
        globals_ = await same(f"{overview}?limit=500", global_actor)
        by_id = {row["id"]: row for row in globals_}
        assert set(by_id).issuperset([own_id, outside_id, team_connection_id, inactive_id, other_id])
        assert retired_id not in by_id and by_id[team_connection_id]["params"]["host"] == _DIALOGUE_ONLY

        target = f"{_PATH}/{own_id}"
        assert await same(target, actor) == {**rows[0], "managed": True}
        read_settings = {
            "connection_id": own_id, "service_id": service_id, "agent_id": managed_agent_id,
            "params": safe, "configured_params": configured,
        }
        for suffix in ("", "?decrypt=true", "?decrypt=false&decrypt=yes"):
            assert await same(f"{target}/params{suffix}", actor) == read_settings
        assert (await same(f"{_PATH}/{team_connection_id}", actor))["managed"] is False
        await same(f"{_PATH}/{team_connection_id}/params", actor, 404)
        await same(f"{_PATH}/{outside_id}/params", actor, 404)
        await same(f"{target}/params?decrypt=invalid", actor, 422)
        await same(f"{_PATH}?service_id=Input&agent_id=failed&active_only=never&skip=-1&limit=501", actor, 422)
        await same(overview, {}, 401)
        await same(_PATH, rejected, 403)
        await same(f"{target}/params", rejected, 403)

        async with committed_database.begin() as writer:
            observed = await writer.execute(select(ConnectionParam.param_name, ConnectionParam.param_value)
                                             .where(ConnectionParam.connection_id == own_id))
            assert dict(observed.all()) == stored
            await writer.execute(delete(TeamUser).where(TeamUser.team_id == team_id))
        assert [row["id"] for row in await same(overview, actor)] == [own_id, inactive_id, other_id]
        await same(f"{_PATH}/{team_connection_id}", actor, 404)
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == readonly_role_id, RolePrivilege.privilege_id == read_code_id,
            ))
        await same(overview, actor, 403)
