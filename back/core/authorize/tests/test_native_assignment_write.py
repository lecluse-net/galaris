"""Follow the standalone grant and removal through the actual role menu."""

import asyncio
from datetime import datetime, timezone

import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_assignment_writes_preserve_live_authority_default_and_last_administrator(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    password = "Synthetic assignment writer 522"
    hashed = encrypt_password(password)
    async with committed_database.begin() as writer:
        codes = ("READ_ROLE", "MANAGE_ASSIGNMENT")
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        assert set(privileges) == set(codes)
        admin_role = await writer.scalar(select(Role).where(Role.code == "admin"))
        assert admin_role is not None
        manager_role = Role(code="synthetic-grant-manager", privileges=[privileges["MANAGE_ASSIGNMENT"]])
        ordinary_role = Role(code="synthetic-grant-ordinary")
        granted_role = Role(code="synthetic-grant-read-roles", privileges=[privileges["READ_ROLE"]])
        retired_role = Role(code="synthetic-grant-retired")
        manager, recipient, admin = [User(email=f"synthetic-native-grant-{kind}@example.com",
                           hashed_password=hashed, is_active=True) for kind in ("manager", "recipient", "admin")]
        writer.add_all([manager, recipient, admin, manager_role, ordinary_role, granted_role, retired_role])
        await writer.flush()
        initial = Assignment(user_id=recipient.id, role_id=ordinary_role.id, is_default=True)
        last_admin = Assignment(user_id=admin.id, role_id=admin_role.id, is_default=True)
        retired = Assignment(user_id=recipient.id, role_id=retired_role.id, is_default=False,
                             deleted_at=datetime.now(timezone.utc))
        writer.add_all([initial, last_admin, retired,
                        Assignment(user_id=manager.id, role_id=manager_role.id, is_default=True)])
        await writer.flush()
        actor_id, target_id, active_role, retired_role_id = manager.id, recipient.id, granted_role.id, retired_role.id
        initial_id, admin_assignment_id, retired_id = initial.id, last_admin.id, retired.id
        manager_role_id, manager_privilege_id = manager_role.id, privileges["MANAGE_ASSIGNMENT"].id

    async with _standalone(settings.POSTGRES_DB) as native:
        async def login(user: User) -> dict[str, str]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": user.email, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        manager_auth = await login(manager)
        before_auth = await login(recipient)
        path = "/api/authorize/assignments"
        body = {"user_id": target_id, "role_id": active_role, "is_default": True}
        assert (await native.post(path, json=body)).status_code == 401
        assert (await native.post(path, json=body, headers=before_auth)).status_code == 403
        assert (await native.get("/api/authorize/roles", headers=before_auth)).status_code == 403

        contenders = await asyncio.gather(*(native.post(path, json=body, headers=manager_auth) for _ in range(2)))
        assert sorted(reply.status_code for reply in contenders) == [201, 400], [reply.text for reply in contenders]
        created = next(reply.json() for reply in contenders if reply.status_code == 201)
        granted = created["id"]
        assert created == {"id": granted, **body}
        duplicate_retired = await native.post(path, json={**body, "role_id": retired_role_id}, headers=manager_auth)
        assert duplicate_retired.status_code == 400
        assert (await native.get("/api/authorize/roles", headers=before_auth)).status_code == 403
        new_auth = await login(recipient)
        assert (await native.get("/api/authorize/roles", headers=new_auth)).status_code == 200

        async with committed_database.begin() as writer:
            initial_row = await writer.get(Assignment, initial_id)
            created_row = await writer.get(Assignment, granted)
            # Inspect the physical archive. The default ORM loader excludes it.
            retired_row = (await writer.execute(select(
                Assignment.__table__.c.deleted_at, Assignment.__table__.c.is_default,
            ).where(Assignment.__table__.c.id == retired_id))).one()
            assert initial_row is not None and not initial_row.is_default
            assert created_row is not None and created_row.is_default and created_row.created_by == actor_id
            assert retired_row.deleted_at is not None and not retired_row.is_default

        stopped = await native.delete(f"{path}/{admin_assignment_id}", headers=manager_auth)
        assert stopped.status_code == 409, stopped.text
        assert (await native.delete(f"{path}/{granted}", headers=new_auth)).status_code == 403
        assert (await native.delete(f"{path}/{granted}", headers=manager_auth)).status_code == 204
        assert (await native.delete(f"{path}/{granted}", headers=manager_auth)).status_code == 404
        assert (await native.get("/api/authorize/roles", headers=new_auth)).status_code == 403

        async with committed_database.begin() as writer:
            assert await writer.get(Assignment, admin_assignment_id) is not None
            assert await writer.get(Assignment, granted) is None
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == manager_role_id, RolePrivilege.privilege_id == manager_privilege_id,
            ))
        assert (await native.post(path, json=body, headers=manager_auth)).status_code == 403
