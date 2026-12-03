"""The browser's effective privileges follow its current, live role assignment."""

from unittest.mock import AsyncMock

import pytest
from sqlalchemy import delete, select

from core.authorize import role_privileges
from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", ["native", "pre-v86"])
async def test_my_privileges_do_not_include_other_roles_or_revoked_assignments(
    client, committed_database, monkeypatch, mode,
):
    execute = AsyncMock(wraps=role_privileges.run_postgres_command)
    monkeypatch.setattr(role_privileges, "run_postgres_command", execute)
    if mode == "pre-v86":
        monkeypatch.setattr(role_privileges, "runtime_binary", lambda _feature: None)
    else:
        assert runtime_binary(RuntimeFeature.AUTHORIZE_ROLE_PRIVILEGES) is not None
    email = "active-role-owner@example.com"
    password = "synthetic-active-role-password"
    async with committed_database() as writer:
        read_role = (await writer.scalars(select(Privilege).where(Privilege.code == "READ_ROLE"))).one()
        active = Role(code="active-role-reader", privileges=[read_role, Privilege(code="ACTIVE_ROLE_EXTRA")])
        other = Role(code="unselected-role-reader", privileges=[read_role, Privilege(code="OTHER_ROLE_EXTRA")])
        user = UserModel(email=email, hashed_password=encrypt_password(password), is_active=True)
        writer.add_all([user, active, other])
        await writer.flush()
        assignment = Assignment(user_id=user.id, role_id=active.id, is_default=True)
        writer.add_all([assignment, Assignment(user_id=user.id, role_id=other.id)])
        await writer.commit()

        url = "/api/authorize/my-privileges"
        assert (await client.get(url)).status_code == 401
        login = await client.post("/api/auth/login-json", json={"email": email, "password": password})
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}

        allowed = await client.get(url, headers=headers)
        assert allowed.status_code == 200, allowed.text
        assert set(allowed.json()) == {"ACTIVE_ROLE_EXTRA", "READ_ROLE"}
        assert (await client.get("/api/authorize/roles", headers=headers)).status_code == 200

        await writer.execute(delete(RolePrivilege).where(
            RolePrivilege.role_id == active.id, RolePrivilege.privilege_id == read_role.id,
        ))
        await writer.commit()
        reduced = await client.get(url, headers=headers)
        assert reduced.status_code == 200, reduced.text
        assert reduced.json() == ["ACTIVE_ROLE_EXTRA"]
        assert (await client.get("/api/authorize/roles", headers=headers)).status_code == 403

        assignment.soft_delete()
        await writer.commit()
        revoked = await client.get(url, headers=headers)
        assert revoked.status_code == 200, revoked.text
        assert revoked.json() == []
        assert execute.await_count == (3 if mode == "native" else 0)
