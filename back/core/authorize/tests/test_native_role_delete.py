"""Remove an unused role without taking active assignments with it."""

import asyncio
from datetime import datetime, timezone

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize.models import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_delete_unused_role_preserves_administrator_and_live_assignments(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic role removal 238"
    hashed = encrypt_password(password)
    async with committed_database.begin() as writer:
        grant = await writer.scalar(select(Privilege).where(Privilege.code == "MANAGE_ROLE"))
        admin = await writer.scalar(select(Role).where(Role.code == "admin"))
        assert grant is not None and admin is not None
        admin_id = admin.id
        editor_role = Role(code="synthetic-role-removal-editor", privileges=[grant])
        editor = User(email="synthetic-role-removal-editor@example.com", hashed_password=hashed, is_active=True)
        subject = User(email="synthetic-role-removal-subject@example.com", hashed_password=hashed, is_active=True)
        roles = {kind: Role(code=f"synthetic-role-removal-{kind}") for kind in ("oracle-empty", "oracle-live", "native-empty", "native-live")}
        writer.add_all([editor_role, editor, subject, *roles.values()])
        await writer.flush()
        writer.add(Assignment(user_id=editor.id, role_id=editor_role.id, is_default=True))
        writer.add_all([Assignment(user_id=subject.id, role_id=roles[key].id) for key in ("oracle-live", "native-live")])
        archived_roles = {kind: Role(code=f"synthetic-role-removal-{kind}") for kind in ("oracle-archived", "native-archived")}
        writer.add_all(archived_roles.values())
        concurrently_assigned = Role(code="synthetic-role-removal-concurrent")
        writer.add(concurrently_assigned)
        await writer.flush()
        writer.add_all(Assignment(user_id=subject.id, role_id=row.id, deleted_at=datetime.now(timezone.utc))
                       for row in archived_roles.values())
        ids = {mode: row.id for mode, row in (roles | archived_roles).items()}
        subject_id = subject.id
        concurrent_role_id = concurrently_assigned.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False), base_url="http://localhost") as legacy,
    ):
        login = await native.post("/api/auth/login-json", json={"email": editor.email, "password": password})
        assert login.status_code == 200, login.text
        token = {"Authorization": f"Bearer {login.json()['access_token']}"}

        async def remove(client: httpx.AsyncClient, id: int, code: int) -> httpx.Response:
            response = await client.delete(f"/api/authorize/roles/{id}", headers=token)
            assert response.status_code == code, response.text
            assert "Set-Cookie" not in response.headers
            return response

        admin_rejected = await remove(legacy, admin_id, 409)
        assert not (await remove(legacy, ids["oracle-empty"], 204)).content
        # The existing editor cannot delete a role that still carries a live
        # assignment. Keep that no-mutation boundary, without the ORM error.
        await remove(legacy, ids["oracle-live"], 500)
        await remove(legacy, ids["oracle-archived"], 204)

        assert (await remove(native, admin_id, 409)).json() == admin_rejected.json()
        assert not (await remove(native, ids["native-empty"], 204)).content
        await remove(native, ids["native-empty"], 404)
        await remove(native, ids["native-live"], 409)
        await remove(native, ids["native-archived"], 204)

        # A concurrent insert holds a key-share lock on the role. The edit
        # must observe the grant after that lock drains, not cascade it away.
        async with asyncio.TaskGroup() as waiting:
            async with committed_database.begin() as writer, committed_database() as observer:
                writer.add(Assignment(user_id=subject_id, role_id=concurrent_role_id))
                await writer.flush()
                waiting.create_task(remove(native, concurrent_role_id, 409))
                async with asyncio.timeout(3):
                    while True:
                        await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                        blocked = await observer.scalar(text("""SELECT EXISTS(
                          SELECT FROM pg_stat_activity WHERE datname=current_database()
                          AND application_name='galaris-http-write' AND wait_event_type='Lock'
                          AND query LIKE '%FROM public.roles WHERE id=%FOR UPDATE%')"""))
                        if blocked:
                            break
                        await asyncio.sleep(.02)

        async with committed_database.begin() as writer:
            assert await writer.get(Role, admin_id) is not None
            for kind in ("oracle-empty", "native-empty", "oracle-archived", "native-archived"):
                assert await writer.get(Role, ids[kind]) is None
            for kind in ("oracle-live", "native-live"):
                assert await writer.get(Role, ids[kind]) is not None
                assert await writer.scalar(select(Assignment.id).where(
                    Assignment.user_id == subject_id, Assignment.role_id == ids[kind],
                )) is not None
            assert await writer.scalar(select(Assignment.id).where(
                Assignment.user_id == subject_id, Assignment.role_id == concurrent_role_id,
            )) is not None
