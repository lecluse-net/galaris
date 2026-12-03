"""Edit a role through its catalogue and observe the grant on a live session."""

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize.models import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_role_editor_updates_live_grants_without_weakening_administrator(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic role editor 587"
    path = "/api/authorize/roles"
    hashed = encrypt_password(password)
    async with committed_database.begin() as writer:
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["MANAGE_ROLE", "READ_ROLE"],
        )))}
        assert set(privileges) == {"MANAGE_ROLE", "READ_ROLE"}
        admin = await writer.scalar(select(Role).where(Role.code == "admin"))
        assert admin is not None
        admin_id = admin.id
        editor_role = Role(code="synthetic-role-editor", privileges=[privileges["MANAGE_ROLE"]])
        editor, oracle_user, native_user = [User(email=f"synthetic-role-edit-{kind}@example.com",
                                hashed_password=hashed, is_active=True, language="en")
                                for kind in ("editor", "oracle", "native")]
        writer.add_all([editor_role, editor, oracle_user, native_user])
        await writer.flush()
        writer.add(Assignment(user_id=editor.id, role_id=editor_role.id, is_default=True))
        grant_id = privileges["READ_ROLE"].id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(account: User) -> dict[str, str]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": account.email, "password": password})
            assert response.status_code == 200, response.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        actor = await login(editor)

        async def exercise(client: httpx.AsyncClient, tag: str, user: User) -> tuple[str, str]:
            code = f"synthetic-role-edit-{tag}"
            draft = {"code": code, "display_name": "Synthetic label"}
            result = await client.post(path, headers=actor, json=draft)
            assert result.status_code == 201, result.text
            role_id = result.json()["id"]
            assert result.json() == {"id": role_id, **draft}
            duplicate = await client.post(path, headers=actor, json=draft)
            assert duplicate.status_code == 400, duplicate.text

            role = f"{path}/{role_id}"
            grants = f"{role}/privileges"
            changed = await client.put(role, headers=actor, json={"code": f"{code}-changed", "display_name": None})
            assert changed.status_code == 200, changed.text
            assert changed.json() == {"id": role_id, "code": f"{code}-changed", "display_name": None}
            async with committed_database.begin() as writer:
                row = await writer.get(Role, role_id)
                assert row is not None
                assert row.domain_privileges_initialized_at is not None and row.functional_isolation_initialized_at is not None
                writer.add(Assignment(user_id=user.id, role_id=role_id, is_default=True))
            subject = await login(user)
            assert (await client.get(path, headers=subject)).status_code == 403
            denied = await client.post(grants, json={"privilege_ids": [grant_id]}, headers=subject)
            assert denied.status_code == 403, denied.text

            granted = await client.post(grants, headers=actor, json={"privilege_ids": [grant_id, grant_id, 0]})
            assert granted.status_code == 200, granted.text
            assert [value["id"] for value in granted.json()["privileges"]] == [grant_id]
            assert (await client.get(role, headers=subject)).json() == granted.json()
            removed = await client.request("DELETE", grants, headers=actor, json={"privilege_ids": [grant_id]})
            assert removed.status_code == 200 and removed.json()["privileges"] == [], removed.text
            assert (await client.get(path, headers=subject)).status_code == 403

            protected = await client.put(f"{path}/{admin_id}", headers=actor, json={"code":"formerly-admin"})
            assert protected.status_code == 409, protected.text
            protected_grant = await client.request("DELETE", f"{path}/{admin_id}/privileges", headers=actor,
                                                   json={"privilege_ids": [grant_id]})
            assert protected_grant.status_code == 409, protected_grant.text
            assert protected.json() == protected_grant.json()
            assert (await client.get(f"{path}/{admin_id}", headers=actor)).json()["code"] == "admin"
            return duplicate.json()["detail"], protected.json()["detail"]

        expected = await exercise(legacy, "historical", oracle_user)
        assert (await native.post(path, json={"code":"synthetic-unauthenticated"})).status_code == 401
        assert await exercise(native, "native", native_user) == expected
