"""Exercise the complete read side of Authorization administration."""

from datetime import datetime, timezone

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize.models import Assignment, Privilege, PrivilegeList, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_authorization_admin_reads_preserve_the_selected_privileges(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic authorization catalogue 92"
    hashed = encrypt_password(password)
    base = "/api/authorize"
    async with committed_database.begin() as writer:
        codes = ["READ_ROLE", "READ_ASSIGNMENT", "MANAGE_ASSIGNMENT"]
        grants = {value.code: value for value in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        assert set(grants) == set(codes)
        group = PrivilegeList(display_name="Synthetic ACL label", translation_key="synthetic.catalogue")
        empty_group = PrivilegeList(display_name="Synthetic ACL unused")
        privilege = Privilege(code="SYNTHETIC_ACL_CATALOGUE", display_name=None, privilege_list=group)
        role_reader = Role(code="synthetic-acl-role-reader", privileges=[grants["READ_ROLE"], privilege])
        assignment_reader = Role(code="synthetic-acl-assignment-reader", privileges=[grants["READ_ASSIGNMENT"]])
        assignment_manager = Role(code="synthetic-acl-manager", privileges=[grants["MANAGE_ASSIGNMENT"]])
        empty_role = Role(code="synthetic-acl-empty")
        users = [User(email=f"synthetic-acl-{name}@example.com", hashed_password=hashed,
                      display_name=label, is_active=active, invitation_pending=not active)
                 for name, label, active in (("roles", "Role reader", True), ("assignments", "Assignment reader", True),
                    ("manager", "Assignment manager", True), ("invited", "Internal Lo%_cal account", False),
                    ("decoy", "Internal Loxxcal account", True))]
        roles = [role_reader, assignment_reader, assignment_manager, empty_role]
        writer.add_all([group, empty_group, *roles, *users])
        await writer.flush()
        role_user, assignment_user, manager, invited, _ = users
        outsider_role = Assignment(user_id=role_user.id, role_id=assignment_manager.id, is_default=False)
        removed = Assignment(user_id=assignment_user.id, role_id=empty_role.id, deleted_at=datetime.now(timezone.utc))
        writer.add_all([*(Assignment(user_id=user.id, role_id=role.id, is_default=True)
                          for user, role in zip(users[:4], roles, strict=True)), outsider_role, removed])
        await writer.flush()
        removed_id, invited_id, role_id, empty_id = removed.id, invited.id, role_reader.id, empty_role.id
        role_grant_id, manager_role_id, manager_grant_id = grants["READ_ROLE"].id, assignment_manager.id, grants["MANAGE_ASSIGNMENT"].id
        category_id, empty_category_id, privilege_id = group.id, empty_group.id, privilege.id

    def normalized(value: object) -> object:
        if isinstance(value, dict):
            return {key: normalized(item) for key, item in value.items()}
        if isinstance(value, list) and all(isinstance(item, dict) and "id" in item for item in value):
            return [normalized(item) for item in sorted(value, key=lambda item: item["id"])]
        return value

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(user: User) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": user.email, "password": password})
            assert signed.status_code == 200, signed.text
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        async def read(path: str, expected: int, auth: dict[str, str] | None = None):
            oracle = await legacy.get(base + path, headers=auth)
            response = await native.get(base + path, headers=auth)
            assert oracle.status_code == expected, oracle.text
            assert response.status_code == expected, response.text
            assert "Set-Cookie" not in response.headers
            if expected == 422:
                assert [(issue["loc"], issue["type"]) for issue in response.json()["detail"]] == [
                    (issue["loc"], issue["type"]) for issue in oracle.json()["detail"]
                ]
            else:
                assert normalized(response.json()) == normalized(oracle.json()), (response.json(), oracle.json())
            return response.json()

        role_auth, reader_auth, manager_auth = await login(role_user), await login(assignment_user), await login(manager)
        for path in ("/roles", "/privileges", "/privilege-lists", "/role-options", "/assignment-user-options?q=catalogue", "/assignments"):
            await read(path, 401)
        catalogue = await read("/roles", 200, role_auth)
        selected = await read(f"/roles/{role_id}", 200, role_auth)
        assert selected == next(item for item in catalogue if item["id"] == role_id)
        assert {item["id"] for item in selected["privileges"]} == {role_grant_id, privilege_id}
        assert (await read(f"/roles/{empty_id}", 200, role_auth))["privileges"] == []
        await read("/roles/0", 404, role_auth)
        await read("/roles/not-an-identifier", 422, role_auth)
        all_privileges = await read("/privileges", 200, role_auth)
        custom = next(item for item in all_privileges if item["id"] == privilege_id)
        categories = await read("/privilege-lists", 200, role_auth)
        assert next(item for item in categories if item["id"] == category_id)["privileges"] == [custom]
        assert next(item for item in categories if item["id"] == empty_category_id)["privileges"] == []

        await read("/roles", 403, reader_auth)
        await read("/privilege-lists", 403, manager_auth)
        await read("/assignments", 403, role_auth)  # Being assigned another role is not authority to use it.
        await read("/assignment-user-options?q=Lo%25_cal", 403, reader_auth)
        options = await read("/role-options", 200, reader_auth)
        assert all(set(option) == {"id", "code", "display_name"} for option in options)
        found = await read("/assignment-user-options?q=lo%25_cal", 200, manager_auth)
        assert found == [{"id": invited_id, "email": invited.email, "display_name": invited.display_name}]
        await read("/assignment-user-options", 422, manager_auth)
        await read("/assignment-user-options?q=", 422, manager_auth)
        await read("/assignments?skip=-1&limit=501", 422, reader_auth)
        assignments = await read("/assignments?limit=500", 200, reader_auth)
        assert removed_id not in {entry["id"] for entry in assignments["items"]}
        invitation = next(entry for entry in assignments["items"] if entry["user_id"] == invited_id)
        assert invitation["user"]["invitation_pending"] and not invitation["user"]["is_active"]
        assert "hashed_password" not in invitation["user"]
        assert await read(f"/assignments?skip={assignments['total']}", 200, reader_auth) == {
            "items": [], "total": assignments["total"],
        }

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == manager_role_id, RolePrivilege.privilege_id == manager_grant_id,
            ))
        for denied in ("/role-options", "/assignment-user-options?q=lo%25_cal", "/assignments"):
            await read(denied, 403, manager_auth)
