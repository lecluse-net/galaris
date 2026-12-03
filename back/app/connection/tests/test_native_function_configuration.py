"""Configure the integrated FileShare connection from the normal browser API."""

from hashlib import sha256
from typing import Any

import httpx
import pytest
from sqlalchemy import delete, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, AgentTeam, Title
from app.connection.models import Connection, ConnectionFunctionState, ConnectionParam, ServiceFunctionState
from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team.models import Team, TeamUser
from core.user.models import User, UserToken
from core.user.user_service import encrypt_password
from core.util.encryption import encrypt_value


_PASSWORD = "Synthetic configuration password for a riverside lab 18"
_SECRET = "Synthetic FileShare EAV credential not projected by the policy API"
_TOKEN = "ut_synthetic_file_share_configuration_read_credential"
_FUNCTION = "file_create"


@pytest.mark.asyncio
async def test_file_share_browser_policy_matches_incumbent_and_preserves_connection_state(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    codes = ["CONNECTION_ACCESS", "PERMISSION_DECIDE", "PERMISSION_REVOKE", "AGENT_MANAGE_ALL"]
    encrypted = encrypt_value(_SECRET)
    async with committed_database.begin() as writer:
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        assert set(privileges) == set(codes)
        password_hash = encrypt_password(_PASSWORD)
        owner, manager, visitor, revoker = users = [
            User(email=f"function-policy-{key}@example.com", is_active=True, hashed_password=password_hash)
            for key in ("owner", "global", "visitor", "revoker")
        ]
        roles = [Role(code=f"synthetic-file-share-policy-{index}", privileges=[privileges[code] for code in assigned])
                 for index, assigned in enumerate([
                     codes[:2], codes, codes[:2], [codes[0], codes[2], codes[3]],
                 ])]
        title = Title(label="Synthetic policy role", gender="N")
        team = Team(name="Synthetic read-only dialogue team")
        writer.add_all([*users, *roles, title, team])
        await writer.flush()
        owner_role, decide = roles[0].id, privileges[codes[1]].id
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                        for user, role in zip(users, roles, strict=True)])
        # A global assignment outside the selected role confers no authority.
        writer.add(Assignment(user_id=visitor.id, role_id=roles[1].id))
        writer.add(UserToken(user_id=owner.id, label="Synthetic read fallback", enabled=True,
                             token_encrypted=encrypt_value(_TOKEN), token_hash=sha256(_TOKEN.encode()).hexdigest()))
        agents = [Agent(user_id=owner.id, title_id=title.id, code=f"synthetic-policy-{key}",
                        first_name="Synthetic", last_name=key) for key in ("Native", "Oracle", "Inactive")]
        writer.add_all(agents)
        await writer.flush()
        writer.add_all([TeamUser(team_id=team.id, user_id=visitor.id), AgentTeam(team_id=team.id, agent_id=agents[0].id)])
        service = (await writer.scalars(select(ServiceModel).where(ServiceModel.code == "file_sharing"))).one()
        service_id = service.id
        unported = ServiceModel(code="synthetic-unported-policy", label="Synthetic unported configuration")
        writer.add(unported)
        await writer.flush()
        accounts = [Connection(service_id=service_id, agent_id=agent.id, active=index != 2)
                    for index, agent in enumerate(agents)]
        accounts.append(Connection(service_id=unported.id, agent_id=agents[0].id, active=True))
        writer.add_all(accounts)
        await writer.flush()
        native_id, oracle_id, inactive_id, unported_id = [account.id for account in accounts]
        agent_id = agents[0].id
        await writer.execute(delete(ServiceFunctionState).where(
            ServiceFunctionState.service_id == service_id, ServiceFunctionState.function_name == _FUNCTION,
        ))
        writer.add_all([
            ConnectionParam(connection_id=native_id, param_name="password", param_value=encrypted),
            ConnectionParam(connection_id=native_id, param_name="environment", param_value="synthetic sandbox"),
            ConnectionFunctionState(connection_id=native_id, function_name="file_read", state=None, enabled=False),
        ])

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def login(user: User) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": user.email, "password": _PASSWORD})
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        actor, global_actor, third_party, limited = [await login(user) for user in users]
        personal_token = {"Authorization": f"Bearer {_TOKEN}"}

        async def response(result: httpx.Response, expected: int) -> Any:
            assert result.status_code == expected, result.text
            assert _SECRET not in result.text and encrypted not in result.text
            return result.json()

        async def same_get(path: str, headers: dict[str, str], expected: int) -> Any:
            old = await response(await legacy.get(path, headers=headers), expected)
            new = await response(await native.get(path, headers=headers), expected)
            assert old == new
            return new

        base = f"/api/connections/{native_id}"
        old_base = f"/api/connections/{oracle_id}"
        functions = f"{base}/functions"
        policy = f"{base}/capabilities"
        payload: dict[str, object] = {"function_name": _FUNCTION}
        record = {"id": native_id, "service_id": service_id, "agent_id": agent_id, "active": True}
        assert await same_get(base, actor, 200) == {**record, "managed": True}
        assert await same_get(base, global_actor, 200) == {**record, "managed": True}
        assert await same_get(base, third_party, 200) == {**record, "managed": False}
        assert await same_get(base, personal_token, 200) == {**record, "managed": True}
        await same_get(base, {}, 401)
        await same_get(functions, third_party, 404)  # Dialogue does not grant management.
        await same_get(f"/api/connections/{inactive_id}/functions", actor, 200)
        assert (await native.get(f"/api/connections/{unported_id}/functions", headers=actor)).status_code == 501
        assert (await native.put(f"/api/connections/{unported_id}/capabilities", headers=actor,
                                 json={**payload, "state": "enabled"})).status_code == 501
        initial = await same_get(functions, actor, 200)
        assert initial["success"] and len(initial["functions"]) >= 2
        by_name = {item["name"]: item for item in initial["functions"]}
        assert by_name[_FUNCTION]["effective_state"] == "ask" and by_name[_FUNCTION]["state_source"] == "native_default"
        assert by_name["file_read"]["effective_state"] == "disabled"  # Pre-existing Boolean override.

        for headers, status, extra in (
            (third_party, 404, {}), (personal_token, 403, {}), (limited, 403, {}),
            (actor, 403, {"global_policy": True}),
        ):
            denied = {**payload, "state": "enabled", **extra}
            old = await response(await legacy.put(policy, headers=headers, json=denied), status)
            assert await response(await native.put(policy, headers=headers, json=denied), status) == old

        for state in ("ask", "enabled", "disabled", "default"):
            change = {**payload, "state": state}
            old = await response(await legacy.put(f"{old_base}/capabilities", headers=actor, json=change), 200)
            new = await response(await native.put(policy, headers=actor, json=change), 200)
            assert new == old and new["connection_state"] == state
            assert new["effective_state"] == ("ask" if state == "default" else state)
            assert new["effective"] is (state != "disabled")
            await same_get(functions, actor, 200)
            async with committed_database() as db:
                row = await db.scalar(select(ConnectionFunctionState).where(
                    ConnectionFunctionState.connection_id == native_id, ConnectionFunctionState.function_name == _FUNCTION,
                ))
                if state == "default":
                    assert row is None
                else:
                    assert row is not None and row.state == state and row.enabled is (state == "enabled")

        resource = {"function_name": "urn:fixture:policy/resource/été", "capability_kind": "resource", "state": "ask"}
        old_resource = await response(await legacy.put(f"{old_base}/capabilities", headers=actor, json=resource), 200)
        assert await response(await native.put(policy, headers=actor, json=resource), 200) == old_resource

        # Global edit and the caller's return to inheritance form one transaction.
        for url in (policy, f"{old_base}/capabilities"):
            assert (await native.put(url, headers=actor, json={**payload, "state": "enabled"})).status_code == 200
        async with committed_database.begin() as writer:
            await writer.execute(text("""
                CREATE FUNCTION reject_synthetic_policy_inheritance() RETURNS trigger LANGUAGE plpgsql
                AS $$ BEGIN
                     IF OLD.function_name='file_create' THEN RAISE EXCEPTION 'synthetic rollback witness'; END IF;
                     RETURN OLD;
                END $$"""))
            await writer.execute(text("""
                CREATE TRIGGER reject_synthetic_policy_inheritance BEFORE DELETE ON connection_function_state
                FOR EACH ROW EXECUTE FUNCTION reject_synthetic_policy_inheritance()"""))
        inherited = {**payload, "state": "disabled", "global_policy": True, "inherit_connection": True}
        fault = await native.put(policy, headers=global_actor, json=inherited)
        assert fault.status_code == 500 and fault.text == "Internal Server Error"
        assert (await same_get(functions, actor, 200))["functions"] != []
        async with committed_database.begin() as writer:
            assert await writer.scalar(select(ServiceFunctionState.id).where(
                ServiceFunctionState.service_id == service_id, ServiceFunctionState.function_name == _FUNCTION,
            )) is None
            await writer.execute(text("DROP TRIGGER reject_synthetic_policy_inheritance ON connection_function_state"))
            await writer.execute(text("DROP FUNCTION reject_synthetic_policy_inheritance()"))
        resumed = await response(await native.put(policy, headers=limited, json=inherited), 200)
        incumbent = await response(await legacy.put(policy, headers=limited, json=inherited), 200)
        assert resumed == incumbent and resumed["effective_state"] == "disabled"
        assert resumed["connection_state"] == "default" and resumed["local_override_count"] == 1
        assert (await native.put(policy, headers=limited, json={**payload, "state": "ask"})).status_code == 200
        await same_get(functions, actor, 200)

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == owner_role, RolePrivilege.privilege_id == decide,
            ))
            params = await writer.execute(select(ConnectionParam.param_name, ConnectionParam.param_value)
                                          .where(ConnectionParam.connection_id == native_id))
            assert dict(params.all()) == {"password": encrypted, "environment": "synthetic sandbox"}
            account = await writer.get(Connection, native_id)
            assert account is not None and account.active and (account.agent_id, account.service_id) == (agent_id, service_id)
            other = await writer.scalar(select(ConnectionFunctionState).where(
                ConnectionFunctionState.connection_id == oracle_id, ConnectionFunctionState.function_name == _FUNCTION,
            ))
            assert other is not None and other.state == "enabled"
        assert (await native.put(policy, headers=actor, json={**payload, "state": "enabled"})).status_code == 403
