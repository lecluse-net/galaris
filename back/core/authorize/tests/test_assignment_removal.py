"""Mounted assignment removal shares role revocation and last-admin admission."""

import asyncio
from unittest.mock import AsyncMock

import pytest
import pytest_asyncio
from fastapi import Request
from httpx import ASGITransport, AsyncClient
from sqlalchemy import delete, func, select, text

from core import settings
from core.authorize import assignment_storage, global_authorization_guard
from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel, get_current_user, register_user_access_observer, unregister_user_access_observer
from core.user.auth_service import create_access_token
from main import app


@pytest_asyncio.fixture
async def mounted_client(committed_database, monkeypatch):
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    async with AsyncClient(transport=ASGITransport(app=app), base_url="http://localhost") as client:
        yield client


@pytest.fixture(params=["sqlx", "compatibility"])
def writer_backend(request, monkeypatch):
    execute = AsyncMock(wraps=assignment_storage.run_postgres_command)
    monkeypatch.setattr(assignment_storage, "run_postgres_command", execute)
    if request.param == "compatibility":
        monkeypatch.setattr(assignment_storage, "binary_for", lambda _session: None)
    else:
        assert runtime_binary(RuntimeFeature.AUTHORIZE_ASSIGNMENT_DELETE) is not None
    return request.param, execute


async def _actor(factory):
    async with factory.begin() as writer:
        grants = list(await writer.scalars(select(Privilege).where(
            Privilege.code.in_(["MANAGE_ASSIGNMENT", "UPDATE_USER"]),
        )))
        manager = Role(code="synthetic-assignment-writer", privileges=grants)
        other = Role(code="synthetic-assignment-other-role", privileges=grants)
        user = UserModel(email="assignment-writer@example.com", hashed_password="unused", is_active=True)
        writer.add_all([user, manager, other])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id) for role in [manager, other]])
        token = create_access_token({"sub": user.email, "user_id": user.id, "role_id": manager.id})
        return {"Authorization": f"Bearer {token}"}, manager.id, grants


@pytest.mark.asyncio
async def test_assignment_removal_rechecks_revoked_grant_after_http_admission(
    mounted_client, committed_database, monkeypatch, writer_backend,
):
    headers, manager_id, grants = await _actor(committed_database)
    async with committed_database.begin() as db:
        user = UserModel(email="assignment-target@example.com", hashed_password="unused", is_active=True)
        role = Role(code="synthetic-assignment-target")
        db.add_all([user, role])
        await db.flush()
        target = Assignment(user_id=user.id, role_id=role.id)
        db.add(target)
        await db.flush()
    url = f"/api/authorize/assignments/{target.id}"
    manage = next(grant.id for grant in grants if grant.code == "MANAGE_ASSIGNMENT")

    async def revoke_after_http_guard(request: Request) -> None:
        await global_authorization_guard(request, await get_current_user())
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == manager_id, RolePrivilege.privilege_id == manage,
            ))

    seen = []

    async def committed_observer(user_id):
        async with committed_database() as reader:
            still_exists = await reader.get(Assignment, target.id)
        seen.append((user_id, still_exists))

    register_user_access_observer("synthetic_assignment_removal", committed_observer)
    try:
        assert (await mounted_client.delete(url)).status_code == 401
        with monkeypatch.context() as late_revoke:
            late_revoke.setitem(
                app.other_asgi_app.dependency_overrides, global_authorization_guard, revoke_after_http_guard,
            )
            denied = await mounted_client.delete(url, headers=headers)
        assert denied.status_code == 403, denied.text
        assert seen == []
        async with committed_database.begin() as writer:
            assert await writer.get(Assignment, target.id) is not None
            writer.add(RolePrivilege(role_id=manager_id, privilege_id=manage))

        assert (await mounted_client.delete(url, headers=headers)).status_code == 204
        assert (await mounted_client.delete(url, headers=headers)).status_code == 404
        assert seen == [(target.user_id, None)]
        mode, execute = writer_backend
        assert execute.await_count == (3 if mode == "sqlx" else 0)
    finally:
        unregister_user_access_observer("synthetic_assignment_removal")


@pytest.mark.asyncio
async def test_assignment_removal_and_account_deactivation_share_last_admin_lock(
    mounted_client, committed_database, writer_backend,
):
    headers, _, _ = await _actor(committed_database)
    async with committed_database.begin() as writer:
        admin_role = (await writer.scalars(select(Role).where(Role.code == "admin"))).one()
        administrators = [
            UserModel(email=f"assignment-admin-{n}@example.com", hashed_password="unused", is_active=True)
            for n in range(2)
        ]
        writer.add_all(administrators)
        await writer.flush()
        assignment = Assignment(user_id=administrators[1].id, role_id=admin_role.id)
        writer.add_all([Assignment(user_id=administrators[0].id, role_id=admin_role.id), assignment])
        await writer.flush()

    lock_key = 20_042_655_670_612
    async with asyncio.TaskGroup() as tasks:
        async with committed_database.begin() as blocker:
            await blocker.execute(text("SELECT pg_advisory_xact_lock(:key)"), {"key": lock_key})
            deactivate = tasks.create_task(mounted_client.put(
                f"/api/auth/users/{administrators[0].id}", headers=headers, json={"is_active": False},
            ))
            remove = tasks.create_task(mounted_client.delete(
                f"/api/authorize/assignments/{assignment.id}", headers=headers,
            ))
            async with asyncio.timeout(10), committed_database() as observer:
                while await observer.scalar(text(
                    "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted "
                    "AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) "
                    "AND classid = :upper AND objid = :lower AND objsubid = 1"
                ), {"upper": lock_key >> 32, "lower": lock_key & 0xFFFFFFFF}) != 2:
                    await observer.commit()
                    await asyncio.sleep(0.01)

    outcomes = (deactivate.result().status_code, remove.result().status_code)
    assert outcomes in {(200, 409), (409, 204)}, [deactivate.result().text, remove.result().text]
    mode, execute = writer_backend
    assert execute.await_count == (1 if mode == "sqlx" else 0)
    async with committed_database() as reader:
        assert await reader.scalar(
            select(func.count(Assignment.id))
            .join(UserModel, UserModel.id == Assignment.user_id)
            .where(Assignment.role_id == admin_role.id, UserModel.is_active.is_(True))
        ) == 1
