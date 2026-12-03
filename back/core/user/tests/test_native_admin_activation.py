"""Existing administration form saves real accounts on the standalone server."""

import asyncio
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, func, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.document import Document
from app.share import ShareConfig, ShareEffectiveAccess, ShareGrant
from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User, UserRefreshSession
from core.user.user_service import encrypt_password


_PASSWORD = "Synthetic administrative form password 49!"
_USERS = "/api/auth/users"
_ME = "/api/auth/me"
_LOGIN = "/api/auth/login-json"
_ADMIN_GUARD = 20_042_655_670_612


def _user(label: str, hashed: str, *, active: bool = True, pending: bool = False) -> User:
    return User(email=f"account-admin-{label}@example.com", display_name=label, language="en",
                hashed_password=hashed, is_active=active, invitation_pending=pending)


def _bearer(token: str) -> dict[str, str]:
    return {"Authorization": f"Bearer {token}"}


async def _login(native: httpx.AsyncClient, email: str, password: str = _PASSWORD) -> tuple[dict[str, str], str]:
    native.cookies.clear()
    response = await native.post(_LOGIN, json={"email": email, "password": password})
    assert response.status_code == 200, response.text
    cookie = response.cookies.get(settings.AUTH_REFRESH_COOKIE_NAME)
    assert cookie is not None
    native.cookies.clear()
    return _bearer(response.json()["access_token"]), cookie


def _document(title: str, owner: int, global_access: int = 0) -> Document:
    return Document(title=title, owner_user_id=owner, provider_code="native", resource_id=str(uuid4()),
                    content="<p>Synthetic account projection</p>", content_hash="0" * 64,
                    share=ShareConfig(id=uuid4(), resource_kind="document", global_access=global_access, group_access=0))


@pytest.mark.asyncio
async def test_native_admin_form_activation_preserves_sessions_and_document_scope(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    hashed = encrypt_password(_PASSWORD)
    async with committed_database.begin() as writer:
        grants = {item.code: item for item in await writer.scalars(
            select(Privilege).where(Privilege.code.in_(("READ_USER", "UPDATE_USER"))),
        )}
        reader = Role(code="synthetic-account-list", privileges=[grants["READ_USER"]])
        editor = Role(code="synthetic-account-edit", privileges=[grants["UPDATE_USER"]])
        manager = _user("manager", hashed)
        member = _user("member", hashed)
        invited = _user("invited", hashed, active=False, pending=True)
        invited.invitation_digest = "d" * 64
        invited.invitation_expires_at = datetime.now(timezone.utc) + timedelta(days=1)
        writer.add_all([reader, editor, manager, member, invited])
        await writer.flush()
        writer.add_all([Assignment(user_id=manager.id, role_id=reader.id, is_default=True),
                        Assignment(user_id=manager.id, role_id=editor.id, is_default=False)])
        global_doc = _document("Global", manager.id, 1)
        owner_doc = _document("Owned", member.id)
        direct_doc = _document("Direct", manager.id)
        process = ShareConfig(id=uuid4(), resource_kind="process", global_access=0, group_access=0)
        writer.add_all([global_doc, owner_doc, direct_doc, process])
        await writer.flush()
        global_id, owner_id, direct_id, process_id = global_doc.share_id, owner_doc.share_id, direct_doc.share_id, process.id
        writer.add_all([
            ShareGrant(share_id=direct_id, user_id=member.id, can_write=True),
            ShareEffectiveAccess(share_id=global_id, user_id=member.id, can_write=False),
            ShareEffectiveAccess(share_id=owner_id, user_id=member.id, can_write=True),
            ShareEffectiveAccess(share_id=direct_id, user_id=member.id, can_write=True),
            ShareEffectiveAccess(share_id=global_id, user_id=manager.id, can_write=True),
            ShareEffectiveAccess(share_id=process_id, user_id=member.id, can_write=True),
        ])
        member_id, manager_id, invitation_id, editor_id = member.id, manager.id, invited.id, editor.id

    target = f"{_USERS}/{member_id}"
    invitation = f"{_USERS}/{invitation_id}"
    renamed = "renamed-account-fixture@example.com"
    patch = {"email": member.email, "display_name": "Synthetic renamed member", "is_active": False}

    async def state():
        async with committed_database() as db:
            user = await db.get(User, member_id)
            assert user is not None
            sessions = list(await db.scalars(select(UserRefreshSession.revoked_at).where(
                UserRefreshSession.user_id == member_id,
            ).order_by(UserRefreshSession.id)))
            rows = dict((await db.execute(select(
                ShareEffectiveAccess.share_id, ShareEffectiveAccess.can_write,
            ).where(
                ShareEffectiveAccess.user_id == member_id,
                ShareEffectiveAccess.share_id.in_((global_id, owner_id, direct_id, process_id)),
            ))).all())
            manager_acl = await db.scalar(select(ShareEffectiveAccess.can_write).where(
                ShareEffectiveAccess.user_id == manager_id, ShareEffectiveAccess.share_id == global_id,
            ))
            assert manager_acl is True
            return (user.is_active, user.auth_version, user.display_name, user.email), sessions, rows

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        read_only, session_cookie = await _login(native, manager.email)
        preexisting, member_cookie = await _login(native, member.email)
        another_browser, _ = await _login(native, member.email)
        grant = await native.post(f"{_ME}/tokens", headers=preexisting, json={"label": "Synthetic preserved credentials"})
        assert grant.status_code == 201
        personal = _bearer(grant.json()["token"])
        manager_grant = await native.post(f"{_ME}/tokens", headers=read_only, json={"label": "Admin cannot use API token"})
        assert manager_grant.status_code == 201
        manager_personal = _bearer(manager_grant.json()["token"])

        async def oracle(path: str, headers: dict[str, str], body: dict[str, object], status: int) -> None:
            expected = await legacy.put(path, headers=headers, json=body)
            actual = await native.put(path, headers=headers, json=body)
            assert actual.status_code == expected.status_code == status, (actual.text, expected.text)
            assert actual.json() == expected.json()

        await oracle(target, {"Cookie": f"{settings.AUTH_REFRESH_COOKIE_NAME}={session_cookie}"}, patch, 401)
        await oracle(target, manager_personal, patch, 403)
        await oracle(target, read_only, patch, 403)

        selected = await native.post("/api/authorize/switch-role", headers=read_only, json={"role_id": editor_id})
        assert selected.status_code == 200
        editor_headers = _bearer(selected.json()["access_token"])
        await oracle(f"{_USERS}/2147483647", editor_headers, patch, 404)
        await oracle(invitation, editor_headers, {"is_active": True}, 409)
        await oracle(invitation, editor_headers, {"password": _PASSWORD}, 409)
        await oracle(target, editor_headers, {**patch, "email": manager.email}, 400)
        await oracle(target, editor_headers, {"is_active": "unclear"}, 422)
        refused = await native.put(target, headers=editor_headers, json={**patch, "settings": {"unknown": {}}})
        assert refused.status_code == 400
        assert refused.json() == {"detail": "Unknown user settings section"}
        before, sessions_before, acls_before = await state()
        assert before == (True, 0, "member", member.email) and sessions_before == [None, None]
        assert acls_before == {global_id: False, owner_id: True, direct_id: True, process_id: True}

        disabled = await native.put(target, headers=editor_headers, json={**patch, "email": renamed})
        assert disabled.status_code == 200, disabled.text
        assert disabled.json() == (await legacy.get(target, headers=editor_headers)).json()
        assert disabled.json()["email"] == renamed and disabled.json()["is_active"] is False
        after, sessions, acls = await state()
        assert after == (False, 1, patch["display_name"], renamed)
        assert len(sessions) == 2 and all(value is not None for value in sessions)
        assert acls == {process_id: True}
        for credential in (preexisting, another_browser, personal):
            assert (await native.get(_ME, headers=credential)).status_code == 401
        origin = str(native.base_url).rstrip("/")
        old_refresh = {"Cookie": f"{settings.AUTH_REFRESH_COOKIE_NAME}={member_cookie}", "Origin": origin}
        assert (await native.post("/api/auth/refresh", headers=old_refresh)).status_code == 401

        # Fault injection at the real Document SQL projection. A failed
        # reactivation cannot leave the account, its profile or ACLs changed.
        async with committed_database.begin() as db:
            await db.execute(text(
                "ALTER TABLE public.share_effective_access ADD CONSTRAINT native_activation_fixture "
                f"CHECK (user_id IS NULL OR user_id <> {member_id:d}) NOT VALID"
            ))
        try:
            failed = await native.put(target, headers=editor_headers, json={
                "is_active": True, "display_name": "Must roll back",
            })
            assert failed.status_code == 500, failed.text
            assert await state() == (after, sessions, acls)
        finally:
            async with committed_database.begin() as db:
                await db.execute(text(
                    "ALTER TABLE public.share_effective_access DROP CONSTRAINT native_activation_fixture"
                ))

        restored = await native.put(target, headers=editor_headers, json={
            "email": renamed, "display_name": patch["display_name"], "is_active": True,
        })
        assert restored.status_code == 200, restored.text
        assert restored.json() == {**disabled.json(), "is_active": True}
        assert await state() == ((True, 1, patch["display_name"], renamed), sessions, acls_before)
        assert (await native.post("/api/auth/refresh", headers=old_refresh)).status_code == 401
        assert (await native.get(_ME, headers=preexisting)).status_code == 401
        assert (await native.get(_ME, headers=personal)).status_code == 200  # existing API token was not rewritten
        fresh, _ = await _login(native, renamed)
        assert (await native.get(_ME, headers=fresh)).json() == restored.json()

        changed_password = "Synthetic administrative reset passphrase 812!"
        changed = await native.put(target, headers=editor_headers, json={"password": changed_password})
        assert changed.status_code == 200 and changed.json() == restored.json()
        assert (await native.get(_ME, headers=fresh)).status_code == 401
        assert (await native.post(_LOGIN, json={"email": renamed, "password": _PASSWORD})).status_code == 401
        fresh, _ = await _login(native, renamed, changed_password)
        assert (await native.get(_ME, headers=fresh)).json() == restored.json()
        assert (await native.get(_ME, headers=editor_headers)).status_code == 200


async def _wait_for_waiters(factory: async_sessionmaker[AsyncSession], blocker: AsyncSession, count: int) -> None:
    pid = await blocker.scalar(text("SELECT pg_backend_pid()"))
    async with factory() as observer, asyncio.timeout(3):
        while True:
            await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
            waiting = await observer.scalar(text("""
                SELECT count(*) FROM pg_stat_activity WHERE datname=current_database()
                  AND CAST(:pid AS integer)=ANY(pg_blocking_pids(pid))
            """), {"pid": pid})
            if waiting is not None and waiting >= count:
                return
            await asyncio.sleep(.01)


@pytest.mark.asyncio
async def test_native_account_removal_serializes_against_assignment_and_rechecks_actor(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    hashed = encrypt_password(_PASSWORD)
    async with committed_database.begin() as writer:
        codes = ("UPDATE_USER", "MANAGE_ASSIGNMENT")
        grants = {item.code: item for item in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        admin = await writer.scalar(select(Role).where(Role.code == "admin"))
        assert admin is not None
        editor = Role(code="synthetic-admin-guard-operator", privileges=list(grants.values()))
        manager, first, second = (_user(label, hashed) for label in ("operator", "first-admin", "second-admin"))
        writer.add_all([editor, manager, first, second])
        await writer.flush()
        editor_role, admin_role = editor.id, admin.id
        first_id, second_id, manager_id = first.id, second.id, manager.id
        second_assignment = Assignment(user_id=second_id, role_id=admin_role, is_default=True)
        writer.add_all([Assignment(user_id=manager_id, role_id=editor_role, is_default=True),
                        Assignment(user_id=first_id, role_id=admin_role, is_default=True), second_assignment])
        await writer.flush()
        assignment_id, update_privilege = second_assignment.id, grants["UPDATE_USER"].id

    async with _standalone(settings.POSTGRES_DB) as native:
        manager_headers, _ = await _login(native, manager.email)
        target = f"{_USERS}/{first_id}"
        assignment = f"/api/authorize/assignments/{assignment_id}"
        async with asyncio.TaskGroup() as tasks:
            async with committed_database.begin() as blocker:
                await blocker.execute(text("SELECT pg_advisory_xact_lock(:key)"), {"key": _ADMIN_GUARD})
                deactivate = tasks.create_task(native.put(target, headers=manager_headers, json={"is_active": False}))
                remove = tasks.create_task(native.delete(assignment, headers=manager_headers))
                await _wait_for_waiters(committed_database, blocker, 2)
        results = deactivate.result(), remove.result()
        assert tuple(result.status_code for result in results) in {(200, 409), (409, 204)}, [result.text for result in results]
        async with committed_database() as db:
            active_admin = list(await db.scalars(select(User.id).join(Assignment, Assignment.user_id == User.id)
                .where(User.is_active, Assignment.role_id == admin_role, Assignment.deleted_at.is_(None))))
            assert len(active_admin) == 1
        guarded = await native.put(f"{_USERS}/{active_admin[0]}", headers=manager_headers, json={"is_active": False})
        assert guarded.status_code == 409, guarded.text

        # Win the same lock as the role writer while the HTTP request is
        # already admitted, then remove its exact signed role's UPDATE_USER.
        async with asyncio.TaskGroup() as tasks:
            async with committed_database.begin() as blocker:
                await blocker.execute(text("SELECT pg_advisory_xact_lock(:key)"), {"key": _ADMIN_GUARD})
                pending = tasks.create_task(native.put(target, headers=manager_headers, json={
                    "is_active": True, "display_name": "Must not save",
                }))
                await _wait_for_waiters(committed_database, blocker, 1)
                await blocker.execute(delete(RolePrivilege).where(
                    RolePrivilege.role_id == editor_role, RolePrivilege.privilege_id == update_privilege,
                ))
        assert pending.result().status_code == 403, pending.result().text

        async with committed_database.begin() as db:
            first_account = await db.get(User, first_id)
            assert first_account is not None and first_account.display_name == first.display_name
            assert first_account.is_active == (results[0].status_code == 409)
            role = await db.get(Role, editor_role)
            grant = await db.get(Privilege, update_privilege)
            assert role is not None and grant is not None
            db.add(RolePrivilege(role_id=editor_role, privilege_id=update_privilege))

        # Likewise, revalidating a grant alone is not enough if the actor's
        # browser/account was deactivated during the request's wait.
        async with asyncio.TaskGroup() as tasks:
            async with committed_database.begin() as blocker:
                await blocker.execute(text("SELECT pg_advisory_xact_lock(:key)"), {"key": _ADMIN_GUARD})
                pending = tasks.create_task(native.put(target, headers=manager_headers, json={
                    "is_active": True, "display_name": "Must not save",
                }))
                await _wait_for_waiters(committed_database, blocker, 1)
                actor = await blocker.get(User, manager_id)
                assert actor is not None
                actor.is_active = False
        assert pending.result().status_code == 401
        assert pending.result().headers["www-authenticate"] == "Bearer"
        async with committed_database() as db:
            assert await db.scalar(select(func.count(User.id)).where(
                User.id.in_((first_id, second_id)), User.display_name == "Must not save",
            )) == 0
