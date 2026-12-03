"""Open the policy selector against the incumbent API using committed data."""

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


_PATH = "/api/connections/permission-options"
_PASSWORD = "Synthetic permission picker sign-in for a blank notebook 19"
_LOCAL_SECRET = "Synthetic picker-local credential"
_GLOBAL_SECRET = "Synthetic picker-global credential"
_ICON = {"media_type": "image/png", "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB"}


@pytest.mark.asyncio
async def test_normal_permission_picker_scopes_then_paginates_and_opens_file_share(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    codes = ("PERMISSION_DECIDE", "PERMISSION_ACCESS", "CONNECTION_ACCESS",
             "PERMISSION_REVOKE", "AGENT_MANAGE_ALL")
    sealed = encrypt_value(_LOCAL_SECRET)
    async with committed_database.begin() as writer:
        privileges = {item.code: item for item in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        assert set(privileges) == set(codes)
        password_hash = encrypt_password(_PASSWORD)
        users = [User(email=f"permission-picker-{kind}@example.com", is_active=True, hashed_password=password_hash)
                 for kind in ("editor", "neighbor", "connection-reader", "global")]
        editor, neighbor, _, _ = users
        roles = [Role(code=f"synthetic-permission-picker-{index}", privileges=[privileges[code] for code in assigned])
                 for index, assigned in enumerate(([codes[0]], [codes[1]], [codes[2]], codes[3:]))]
        title = Title(label="Synthetic picker fixture", gender="N")
        team = Team(name="Synthetic dialogue without management")
        custom = ServiceModel(code="synthetic-picker-custom", label="Synthetic custom capability",
                              icon=_ICON, can_disable=True,
                              global_params={"password": {"value": _GLOBAL_SECRET, "forced": True}})
        locked = ServiceModel(code="synthetic-picker-locked", label="Synthetic locked capability", can_disable=False)
        writer.add_all([*users, *roles, title, team, custom, locked])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                        for user, role in zip(users, roles, strict=True)])
        # A global assignment exists but must not be used by the editor's
        # selected role when opening the picker.
        writer.add(Assignment(user_id=editor.id, role_id=roles[3].id))
        edit_role = roles[0].id
        permission = privileges[codes[0]].id
        file_share = (await writer.scalars(select(ServiceModel).where(ServiceModel.code == "file_sharing"))).one()
        # An integrated Service remains software-owned even if a historical
        # record still says it can be disabled.
        file_share.can_disable = True
        agents = [Agent(user_id=neighbor.id if index == 2 else editor.id, title_id=title.id,
                        code=f"synthetic-permission-picker-{index}", first_name="Synthetic", last_name=str(index),
                        deleted_at=datetime(2026, 1, 15, tzinfo=timezone.utc) if index == 0 else None)
                  for index in range(56)]
        writer.add_all(agents)
        await writer.flush()
        writer.add_all([AgentTeam(agent_id=agents[3].id, team_id=team.id), TeamUser(team_id=team.id, user_id=neighbor.id)])
        accounts = []
        for index, agent in enumerate(agents):
            service = file_share if index == 3 else locked if index == 4 else custom
            account = Connection(agent_id=agent.id, service_id=service.id, active=index != 1)
            writer.add(account)
            await writer.flush()
            accounts.append(account)
        writer.add(ConnectionParam(connection_id=accounts[5].id, param_name="password", param_value=sealed))
        expected = [account.id for account in accounts[3:]]
        retired_id, inactive_id, neighbor_id, file_share_id, locked_id, custom_id = [account.id for account in accounts[:6]]
        file_share_identity = file_share.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def sign_in(user: User) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": user.email, "password": _PASSWORD})
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        actor, peer, deny, global_actor = [await sign_in(user) for user in users]

        async def same(headers: dict[str, str], query: str = "", *, status: int = 200) -> Any:
            old = await legacy.get(f"{_PATH}{query}", headers=headers)
            new = await native.get(f"{_PATH}{query}", headers=headers)
            assert old.status_code == new.status_code == status, (old.text, new.text)
            assert old.json() == new.json(), (old.text, new.text)
            assert all(value not in new.text for value in (sealed, _LOCAL_SECRET, _GLOBAL_SECRET))
            return new.json()

        first = await same(actor)
        assert [row["id"] for row in first] == expected[:50]
        assert [row["id"] for row in await same(actor, "?skip=50&limit=500")] == expected[50:]
        assert await same(actor, "?skip=500&limit=500") == []
        # Agent and Service filters are local to the picker. The API only
        # reads skip/limit, taking the last value just as Starlette does.
        page = await same(actor, "?agent_id=0&service_id=0&skip=99&skip=0&limit=500&limit=3")
        assert [row["id"] for row in page] == [file_share_id, locked_id, custom_id]
        assert set(page[0]) == {
            "id", "agent_id", "service_id", "active", "service_code", "service_label",
            "service_can_edit", "service_can_disable", "service_icon",
        }
        assert all(row["active"] for row in page)
        assert page[0]["service_id"] == file_share_identity
        assert page[0]["service_can_disable"] is True and page[0]["service_can_edit"] is False
        assert page[1]["service_can_disable"] is False and page[1]["service_can_edit"] is False
        assert page[1]["service_icon"] is None
        assert page[2]["service_can_disable"] is True and page[2]["service_can_edit"] is True
        assert page[2]["service_icon"] == _ICON
        # Team/dialogue visibility doesn't publish the editor's connections.
        assert [row["id"] for row in await same(peer, "?limit=500")] == [neighbor_id]
        all_ids = {row["id"] for row in await same(global_actor, "?limit=500")}
        assert all_ids.issuperset([*expected, neighbor_id])
        assert retired_id not in all_ids and inactive_id not in all_ids
        await same(deny, status=403)
        await same({}, status=401)
        for query in ("?skip=-1&limit=501", "?skip=Input&limit=0", "?limit=not-an-integer", "?limit="):
            errors = await same(actor, query, status=422)
            assert all(set(error) == {"loc", "msg", "type"} for error in errors["detail"])

        selected = page[0]
        target = f"/api/connections/{selected['id']}"
        old = await legacy.get(f"{target}/functions", headers=actor)
        chosen = await native.get(f"{target}/functions", headers=actor)
        assert old.status_code == chosen.status_code == 200 and old.json() == chosen.json()
        assert any(row["name"] == "file_create" for row in chosen.json()["functions"])

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == edit_role, RolePrivilege.privilege_id == permission,
            ))
        await same(actor, status=403)
