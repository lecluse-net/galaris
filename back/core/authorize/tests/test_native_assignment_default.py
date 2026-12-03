"""The role preference changes the next login, never the active Bearer."""

import asyncio
from contextlib import suppress
from uuid import uuid4

import httpx
import jwt
import pytest
from sqlalchemy import delete, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import UserModel
from core.user.models import UserRefreshSession
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_profile_default_role_preserves_browser_and_rechecks_assignment_authority(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic profile role preference password 18!"
    hashed = encrypt_password(password)
    async with committed_database.begin() as writer:
        codes = ("TEAM_ACCESS", "TASK_ACCESS", "MANAGE_ASSIGNMENT")
        grants = {item.code: item for item in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        roles = [
            Role(code="default-choice-initial", privileges=[grants["TEAM_ACCESS"]]),
            Role(code="default-choice-next", privileges=[grants["TASK_ACCESS"]]),
            Role(code="default-choice-inert"),
            Role(code="default-choice-operator", privileges=[grants["MANAGE_ASSIGNMENT"]]),
        ]
        accounts = [
            UserModel(email=f"default-choice-{index}-{uuid4().hex}@example.com", hashed_password=hashed,
                      is_active=True, language="en")
            for index in range(2)
        ]
        writer.add_all([*roles, *accounts])
        await writer.flush()
        owner, manager = accounts
        initial, preferred, inert, privileged = roles
        old = Assignment(user_id=owner.id, role_id=initial.id, is_default=True)
        choice = Assignment(user_id=owner.id, role_id=preferred.id, is_default=False)
        actor_default = Assignment(user_id=manager.id, role_id=inert.id, is_default=True)
        operator = Assignment(user_id=manager.id, role_id=privileged.id, is_default=False)
        archived = Assignment(user_id=owner.id, role_id=inert.id, is_default=False)
        writer.add_all([old, choice, actor_default, operator, archived])
        await writer.flush()
        archived.soft_delete()
        user_id, operator_id = owner.id, manager.id
        owner_email, manager_email = owner.email, manager.email
        old_id, choice_id, archived_id = old.id, choice.id, archived.id
        initial_role, chosen_role, operator_role = initial.id, preferred.id, privileged.id
        manage_grant = grants["MANAGE_ASSIGNMENT"].id

    cookie_name = settings.AUTH_REFRESH_COOKIE_NAME

    def path(assignment_id: int) -> str:
        return f"/api/authorize/assignments/{assignment_id}/default"

    def bearer(token: str) -> dict[str, str]:
        return {"Authorization": f"Bearer {token}"}

    def claims(token: str) -> dict[str, object]:
        return jwt.decode(token, options={"verify_signature": False})

    async def defaults() -> list[int]:
        async with committed_database() as reader:
            return list(await reader.scalars(select(Assignment.id).where(
                Assignment.user_id == user_id, Assignment.is_default,
            )))

    async def session_status() -> list[tuple[object, ...]]:
        async with committed_database() as reader:
            return [tuple(row) for row in (await reader.execute(
                select(UserRefreshSession.id, UserRefreshSession.family_id, UserRefreshSession.token_hash,
                       UserRefreshSession.revoked_at, UserRefreshSession.expires_at)
                .order_by(UserRefreshSession.id),
            )).all()]

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(address: str) -> tuple[str, str]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": address, "password": password})
            assert response.status_code == 200
            cookie = response.cookies.get(cookie_name)
            assert cookie is not None
            native.cookies.clear()
            return response.json()["access_token"], cookie

        async def same(assignment_id: int, credential: dict[str, str], status: int) -> httpx.Response:
            actual = await native.put(path(assignment_id), headers=credential)
            assert actual.status_code == status, actual.text
            if status == 200:
                # The native receipt must reflect committed storage even
                # before calling the historical oracle on the same target.
                assert await defaults() == [assignment_id]
            expected = await legacy.put(path(assignment_id), headers=credential)
            assert expected.status_code == status, expected.text
            assert actual.json() == expected.json()
            assert "set-cookie" not in actual.headers and "set-cookie" not in expected.headers
            return actual

        owner_token, owner_cookie = await login(owner_email)
        low_operator, operator_cookie = await login(manager_email)
        assert claims(owner_token)["role_id"] == initial_role
        await same(choice_id, {"Cookie": f"{cookie_name}={owner_cookie}"}, 401)
        personal = await native.post("/api/auth/me/tokens", headers=bearer(owner_token), json={"label": "Synthetic API key"})
        assert personal.status_code == 201
        await same(choice_id, {**bearer(personal.json()["token"]), "Cookie": f"{cookie_name}={owner_cookie}"}, 403)
        await same(choice_id, bearer(low_operator), 403)
        await same(archived_id, bearer(owner_token), 404)
        assert await defaults() == [old_id]

        starting_sessions = await session_status()
        result = await same(choice_id, {
            **bearer(owner_token), "Cookie": f"{cookie_name}={operator_cookie}", "Origin": "https://synthetic.example.test",
        }, 200)
        assert result.json() == {"id": choice_id, "user_id": user_id, "role_id": chosen_role, "is_default": True}
        assert await session_status() == starting_sessions
        listed = await native.get(f"/api/authorize/users/{user_id}/assignments", headers=bearer(owner_token))
        assert listed.status_code == 200
        assert {item["id"]: item["is_default"] for item in listed.json()} == {old_id: False, choice_id: True}
        assert (await native.get("/api/authorize/my-privileges", headers=bearer(owner_token))).json() == ["TEAM_ACCESS"]

        # A refresh with this Bearer retains its explicitly selected role.
        refreshed = await native.post("/api/auth/refresh", headers={
            **bearer(owner_token), "Cookie": f"{cookie_name}={owner_cookie}", "Origin": str(native.base_url).rstrip("/"),
        })
        assert refreshed.status_code == 200
        assert claims(refreshed.json()["access_token"])["role_id"] == initial_role
        renewed, _ = await login(owner_email)
        assert claims(renewed)["role_id"] == chosen_role
        assert claims(renewed)["assignment_id"] == choice_id
        assert (await native.get("/api/authorize/my-privileges", headers=bearer(renewed))).json() == ["TASK_ACCESS"]

        # Concurrent updates both commit, but only one default can remain.
        both = await asyncio.gather(*(native.put(path(target), headers=bearer(renewed)) for target in (old_id, choice_id)))
        assert [response.status_code for response in both] == [200, 200]
        winner, = await defaults()
        assert winner in (old_id, choice_id)
        reopened, _ = await login(owner_email)
        assert claims(reopened)["assignment_id"] == winner
        await same(choice_id, bearer(reopened), 200)

        upgraded = await native.post("/api/authorize/switch-role", json={"role_id": operator_role}, headers=bearer(low_operator))
        assert upgraded.status_code == 200
        manager_token = upgraded.json()["access_token"]
        await same(old_id, bearer(manager_token), 200)
        async with committed_database() as reader:
            audit = await reader.get(Assignment, old_id)
            assert audit is not None and audit.updated_by == operator_id and audit.updated_at is not None

        # A request already in the writer must recheck the account's browser
        # family and the role grant after acquiring its blocked account row.
        for token, lost_authority, expected in ((manager_token, "grant", 403), (reopened, "family", 401)):
            task: asyncio.Task[httpx.Response] | None = None
            try:
                async with committed_database.begin() as locker, committed_database() as observer:
                    await locker.execute(text("SELECT id FROM public.users WHERE id=:id FOR NO KEY UPDATE"), {"id": user_id})
                    pid = await locker.scalar(text("SELECT pg_backend_pid()"))
                    task = asyncio.create_task(native.put(path(choice_id), headers=bearer(token)))
                    async with asyncio.timeout(6):
                        while True:
                            await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                            blocked = await observer.scalar(text("""
                                SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                                    AND CAST(:pid AS integer)=ANY(pg_blocking_pids(pid)))
                            """), {"pid": pid})
                            if blocked:
                                break
                            await asyncio.sleep(.01)
                    if lost_authority == "grant":
                        await locker.execute(delete(RolePrivilege).where(
                            RolePrivilege.role_id == operator_role, RolePrivilege.privilege_id == manage_grant,
                        ))
                    else:
                        await locker.execute(text("UPDATE public.user_refresh_sessions SET revoked_at=now() WHERE user_id=:id"), {"id": user_id})
                denied = await asyncio.wait_for(task, 8)
                assert denied.status_code == expected, denied.text
                assert "set-cookie" not in denied.headers
                assert await defaults() == [old_id]
            finally:
                if task is not None and not task.done():
                    task.cancel()
                    with suppress(asyncio.CancelledError):
                        await task
