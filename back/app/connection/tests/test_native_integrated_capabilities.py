"""A newly provisioned Agent can disable a built-in tool for its own connection."""

from hashlib import sha256

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Title
from app.connection.models import Connection, ConnectionFunctionState, ServiceFunctionState
from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User, UserToken
from core.user.user_service import encrypt_password
from core.util import encrypt_value


def test_builtin_conversation_allowlist_is_eligible_for_inventory() -> None:
    from app.services.mandatory_services import INTEGRATED_SERVICE_CODES
    from app.services.mcp_loader import BUILTIN_CONVERSATION_TOOLS, mcp_tools_by_service_code

    definitions = mcp_tools_by_service_code()
    for service in INTEGRATED_SERVICE_CODES:
        owners = (service, "messenger") if service == "chat" else (service,)
        for owner in owners:
            for tool in definitions.get(owner, ()):
                if tool.name in BUILTIN_CONVERSATION_TOOLS.get(service, frozenset()):
                    assert tool.conversation_policy != "forbidden", (service, tool.name)


@pytest.mark.asyncio
async def test_new_agent_disables_one_builtin_tool_through_the_browser(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A synthetic Agent capabilities test password 92"
    token = "ut_synthetic_integrated_function_config_56"
    tool, family = "task_list", "task"
    async with committed_database.begin() as writer:
        codes = ("AGENT_EDIT", "PERMISSION_ACCESS", "PERMISSION_REVOKE", "AGENT_MANAGE_ALL", "PERMISSION_DECIDE")
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        local = Role(code="synthetic-integrated-local", privileges=[privileges[code] for code in codes[:3]])
        global_role = Role(code="synthetic-integrated-unselected-global", privileges=list(privileges.values()))
        users = [User(email=f"synthetic-integrated-{kind}@example.com", hashed_password=encrypt_password(password),
                      is_active=True, language="en") for kind in ("owner", "other")]
        title = Title(label="Synthetic Capability Agent title", gender="X")
        writer.add_all([local, global_role, title, *users])
        await writer.flush()
        title_id = title.id
        global_role_id = global_role.id
        writer.add_all([Assignment(user_id=user.id, role_id=local.id, is_default=True) for user in users])
        writer.add(Assignment(user_id=users[1].id, role_id=global_role.id, is_default=False))
        writer.add(UserToken(user_id=users[0].id, label="Synthetic scoped API token", enabled=True,
                             token_encrypted=encrypt_value(token), token_hash=sha256(token.encode()).hexdigest()))
        service_id = (await writer.scalars(select(ServiceModel.id).where(ServiceModel.code == family))).one()
        writer.add(ServiceFunctionState(service_id=service_id, function_name=tool, capability_kind="tool", state="ask", enabled=False))

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(kind: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": f"synthetic-integrated-{kind}@example.com", "password": password})
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        owner, other = await login("owner"), await login("other")

        async def new_agent(kind: str) -> tuple[int, int]:
            created = await native.post("/api/agents", headers=owner, json={
                "code": f"synthetic-configure-permissions-{kind}", "title_id": title_id,
                "first_name": "Synthetic", "last_name": kind, "agent_driver": "internal",
            })
            assert created.status_code == 201, created.text
            agent = created.json()["id"]
            async with committed_database() as db:
                connection = (await db.scalars(select(Connection).where(Connection.agent_id == agent,
                                                                        Connection.service_id == service_id))).one()
                assert connection.active
                return agent, connection.id

        (agent, selected), (_, sibling) = [await new_agent(kind) for kind in ("selected", "sibling")]
        url = f"/api/connections/{selected}"
        reference = await legacy.get(f"{url}/functions", headers=owner)
        assert reference.status_code == 200 and reference.json()["success"], reference.text
        opened = await native.get(f"{url}/functions", headers=owner)
        if opened.status_code != 200:
            attempted = await native.put(f"{url}/capabilities", headers=owner, json={"function_name": tool, "state": "disabled"})
            pytest.fail(f"GET {opened.status_code} {opened.text}; PUT {attempted.status_code} {attempted.text}")

        async def listing(connection: int) -> dict[str, object]:
            path = f"/api/connections/{connection}/functions"
            expected, actual = await legacy.get(path, headers=owner), await native.get(path, headers=owner)
            assert expected.status_code == actual.status_code == 200
            incumbent, candidate = expected.json(), actual.json()
            assert candidate["success"] == incumbent["success"] and candidate["message"] == incumbent["message"]
            indexed = {row["key"]: row for row in candidate["functions"]}
            assert indexed == {row["key"]: row for row in incumbent["functions"]}
            assert len(indexed) == len(candidate["functions"])
            return {row["name"]: row for row in candidate["functions"]}

        before = (await listing(selected))[tool]
        assert before["connection_state"] == "default" and before["global_state"] == "ask"
        assert before["effective_state"] == "ask" and before["policy_source"] == "tool"
        async with committed_database() as db:
            sample = dict((await db.execute(select(ServiceModel.code, Connection.id).join(
                Connection, Connection.service_id == ServiceModel.id,
            ).where(Connection.agent_id == agent, ServiceModel.code.in_(("memory", "chat", "calendar"))))).all())
        assert set(sample) == {"memory", "chat", "calendar"}
        for family_code in ("memory", "chat", "calendar"):
            assert await listing(sample[family_code])
        update = {"function_name": tool, "capability_kind": "tool", "state": "disabled"}
        assert (await native.get(f"{url}/functions", headers=other)).status_code == 404
        assert (await native.put(f"{url}/capabilities", headers=other, json=update)).status_code == 404
        assert (await native.put(f"{url}/capabilities", headers={"Authorization": f"Bearer {token}"}, json=update)).status_code == 403
        assert (await native.put(f"{url}/capabilities", headers=owner, json={**update, "global_policy": True})).status_code == 403
        assert (await native.put(f"{url}/capabilities", headers=owner, json={**update, "function_name": "unknown_synthetic_tool"})).status_code == 501
        assert (await native.put(f"{url}/capabilities", headers=owner, json={**update, "capability_kind": "resource"})).status_code == 501
        saved = await native.put(f"{url}/capabilities", headers=owner, json=update)
        assert saved.status_code == 200, saved.text
        assert (await listing(selected))[tool]["effective_state"] == "disabled"  # Before the oracle writes anything.
        expected = await legacy.put(f"{url}/capabilities", headers=owner, json=update)
        assert expected.status_code == 200 and expected.json() == saved.json(), expected.text
        assert saved.json()["connection_state"] == "disabled" and saved.json()["global_state"] == "ask"
        assert saved.json()["effective"] is False and saved.json()["policy_source"] == "connection"
        assert (await listing(sibling))[tool] == before
        inventory = await native.get(f"/api/services/agents/{agent}/permissions", headers=owner)
        assert inventory.status_code == 200, inventory.text
        [selected_tool] = [row for row in inventory.json()["capabilities"] if row["connection_id"] == selected and row["name"] == tool]
        assert selected_tool["connection_state"] == "disabled" and selected_tool["effective_state"] == "disabled"

        # A browser with just revoke authority may not turn a tool back on.
        assert (await native.put(f"{url}/capabilities", headers=owner, json={**update, "state": "enabled"})).status_code == 403
        switched = await native.post("/api/authorize/switch-role", headers=other, json={"role_id": global_role_id})
        assert switched.status_code == 200, switched.text
        global_headers = {"Authorization": f"Bearer {switched.json()['access_token']}"}
        for unsupported in ({"state": "enabled"}, {"state": "ask"}, {"state": "default"}, {"global_policy": True}):
            rejected = await native.put(f"{url}/capabilities", headers=global_headers, json={**update, **unsupported})
            assert rejected.status_code == 501, rejected.text
        again = await native.put(f"{url}/capabilities", headers=owner, json=update)
        assert again.status_code == 200 and again.json() == saved.json()
        async with committed_database() as db:
            override_rows = (await db.scalars(select(ConnectionFunctionState).where(
                ConnectionFunctionState.connection_id.in_((selected, sibling)),
            ))).all()
            assert [(row.connection_id, row.function_name, row.capability_kind, row.state, row.enabled) for row in override_rows] == [
                (selected, tool, "tool", "disabled", False),
            ]
            global_rule = (await db.scalars(select(ServiceFunctionState).where(ServiceFunctionState.service_id == service_id,
                                                                               ServiceFunctionState.function_name == tool))).one()
            assert global_rule.state == "ask"
