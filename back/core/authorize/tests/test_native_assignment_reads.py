"""Replay the role menu's protected assignment lookup on PostgreSQL."""

from datetime import datetime, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import UserModel
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_user_assignments_use_current_role_and_live_revocation(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic role menu credential 04"
    password_hash = encrypt_password(password)
    avatar = uuid4()
    async with committed_database.begin() as writer:
        grants = {privilege.code: privilege for privilege in await writer.scalars(
            select(Privilege).where(Privilege.code.in_(["READ_ASSIGNMENT", "MANAGE_ASSIGNMENT"])),
        )}
        own = Role(code="synthetic-assignments-own", display_name="Project role")
        managed = Role(code="synthetic-assignments-manage", privileges=[grants["MANAGE_ASSIGNMENT"]])
        read = Role(code="synthetic-assignments-read", privileges=[grants["READ_ASSIGNMENT"]])
        retired = Role(code="synthetic-assignments-removed")
        current = UserModel(email="assignment-menu-owner@example.com", hashed_password=password_hash,
                            display_name="Synthetic current account", language="fr", is_active=True,
                            avatar_key=avatar, avatar_mime_type="image/png")
        other = UserModel(email="assignment-menu-other@example.com", hashed_password=password_hash, is_active=True)
        inactive = UserModel(email="assignment-menu-inactive@example.com", hashed_password=password_hash,
                             is_active=False, invitation_pending=True)
        writer.add_all([own, managed, read, retired, current, other, inactive])
        await writer.flush()
        regular = Assignment(user_id=current.id, role_id=own.id, is_default=True)
        elevated = Assignment(user_id=current.id, role_id=managed.id, is_default=False)
        reader = Assignment(user_id=other.id, role_id=read.id, is_default=True)
        pending = Assignment(user_id=inactive.id, role_id=own.id, is_default=True)
        writer.add_all([
            regular, elevated, reader, pending,
            Assignment(user_id=current.id, role_id=retired.id, is_default=False, deleted_at=datetime.now(timezone.utc)),
        ])
        await writer.flush()

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(account: UserModel) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": account.email, "password": password})
            assert signed.status_code == 200, signed.text
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        async def same(target: int | str, status: int, headers: dict[str, str] | None = None) -> httpx.Response:
            path = f"/api/authorize/users/{target}/assignments"
            rust = await native.get(path, headers=headers)
            python = await legacy.get(path, headers=headers)
            assert rust.status_code == python.status_code == status, (rust.text, python.text)
            if status == 200:
                # The historical route has no ORDER BY. Default flags, row
                # membership and the complete representation are contractual.
                assert sorted(rust.json(), key=lambda row: row["id"]) == sorted(python.json(), key=lambda row: row["id"])
            else:
                assert rust.json() == python.json()
            assert "Set-Cookie" not in rust.headers
            return rust

        ordinary = await login(current)
        unrelated = await login(other)
        await same(current.id, 401)
        my_profile = await native.get("/api/auth/me", headers=ordinary)
        assert my_profile.status_code == 200
        assignments = (await same(current.id, 200, ordinary)).json()
        assert {row["id"]: row["is_default"] for row in assignments} == {regular.id: True, elevated.id: False}
        assert all(row["user"] == my_profile.json() for row in assignments)
        assert assignments[0]["user"]["avatar_url"] == f"/api/auth/avatars/{avatar}"
        ordinary_role = next(row for row in assignments if row["id"] == regular.id)
        assert ordinary_role == {
            "id": regular.id, "user_id": current.id, "role_id": own.id, "is_default": True,
            "role": {"id": own.id, "code": own.code, "display_name": own.display_name}, "user": my_profile.json(),
        }
        assert (await native.get("/api/authorize/my-privileges", headers=ordinary)).json() == []
        await same(other.id, 403, ordinary)  # MANAGE_ASSIGNMENT on a different assigned role is not effective.
        await same(current.id, 403, unrelated)  # READ_ASSIGNMENT is not the fallback for this route.
        assert [row["id"] for row in (await same(other.id, 200, unrelated)).json()] == [reader.id]

        # Select the other scope through a fresh native login in the fixture.
        # The menu's POST switch-role route is a separate compatibility surface.
        async with committed_database.begin() as writer:
            first = await writer.get(Assignment, regular.id)
            second = await writer.get(Assignment, elevated.id)
            assert first is not None and second is not None
            first.is_default = False
            second.is_default = True
        manager = await login(current)
        assert (await native.get("/api/authorize/my-privileges", headers=manager)).json() == ["MANAGE_ASSIGNMENT"]
        await same(other.id, 403, ordinary)  # Existing session still has its original selected role.
        await same(other.id, 200, manager)
        target = (await same(inactive.id, 200, manager)).json()
        assert [row["id"] for row in target] == [pending.id]
        assert target[0]["user"]["is_active"] is False and target[0]["user"]["invitation_pending"] is True
        assert (await same(0, 200, manager)).json() == []
        for malformed in ("synthetic-not-an-id", f"{current.id}.0"):
            await same(malformed, 403, manager)

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == managed.id, RolePrivilege.privilege_id == grants["MANAGE_ASSIGNMENT"].id,
            ))
        await same(other.id, 403, manager)
        await same(inactive.id, 403, manager)
        still_assigned = (await same(current.id, 200, manager)).json()
        assert {row["id"]: row["is_default"] for row in still_assigned} == {regular.id: False, elevated.id: True}
        assert (await native.get("/api/authorize/my-privileges", headers=manager)).json() == []
        async with committed_database.begin() as writer:
            assignment = await writer.get(Assignment, elevated.id)
            assert assignment is not None
            assignment.soft_delete()
        assert [row["id"] for row in (await same(current.id, 200, manager)).json()] == [regular.id]
        await same(other.id, 403, manager)
