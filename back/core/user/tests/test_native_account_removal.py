"""Verify browser account removal against the legacy HTTP and PostgreSQL contract."""

import asyncio
from datetime import datetime, timezone

import httpx
import pytest
from sqlalchemy import select, text

from app.agent.models import Agent, Title
from core.authorize import Assignment, Privilege, Role
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User, UserRefreshSession, UserToken
from core.user.tests.test_native_profile_password import _browser
from core.user.tests.test_native_profile_write import _ME, _account, _wait_for_writer


_USERS = "/api/auth/users"
_REFRESH = "/api/auth/refresh"


async def _deleter(factory, label):
    credentials, owner = await _account(factory, label)
    async with factory.begin() as writer:
        permission = (await writer.scalars(select(Privilege).where(Privilege.code == "DELETE_USER"))).one()
        role = Role(code=f"synthetic-remover-{label}", privileges=[permission])
        writer.add(role)
        await writer.flush()
        writer.add(Assignment(user_id=owner, role_id=role.id, is_default=True))
    return credentials, owner


async def _api_token(legacy, browser):
    issued = await legacy.post(f"{_ME}/tokens", headers=browser, json={"label": "Synthetic deletion scope"})
    assert issued.status_code == 201
    token = issued.json()
    return {"Authorization": f"Bearer {token['token']}"}, token["id"]


@pytest.mark.asyncio
async def test_profile_and_directory_delete_routes_follow_the_browser_contract(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    old_self, _ = await _account(committed_database, "old-self-delete")
    new_self, self_id = await _account(committed_database, "native-self-delete")
    _, old_other = await _account(committed_database, "old-directory-delete")
    other_credentials, new_other = await _account(committed_database, "native-directory-delete")
    actor, actor_id = await _deleter(committed_database, "account-delete-actor")
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        admin, _ = await _browser(native, actor)
        old, _ = await _browser(native, old_self)
        original_self = await legacy.delete(_ME, headers=old)
        original_other = await legacy.delete(f"{_USERS}/{old_other}", headers=admin)
        assert [original_self.status_code, original_other.status_code] == [204, 204]
        assert original_self.content == original_other.content == b""

        self_headers, self_cookie = await _browser(native, new_self)
        other_headers, other_cookie = await _browser(native, other_credentials)
        self_token, self_token_id = await _api_token(legacy, self_headers)
        other_token, other_token_id = await _api_token(legacy, other_headers)
        admin_token, _ = await _api_token(legacy, admin)
        other_path = f"{_USERS}/{new_other}"
        for path, credential in [(_ME, self_token), (other_path, admin_token), (other_path, self_headers)]:
            expected = await legacy.delete(path, headers=credential)
            denied = await native.delete(path, headers=credential)
            assert denied.status_code == expected.status_code == 403
            assert denied.json() == expected.json()
        anonymous = await native.delete(_ME)
        assert anonymous.status_code == 401 and anonymous.headers["www-authenticate"] == "Bearer"
        for identifier, code in [("not-an-id", 422), (old_other, 404)]:
            path = f"{_USERS}/{identifier}"
            expected = await legacy.delete(path, headers=admin)
            denied = await native.delete(path, headers=admin)
            assert denied.status_code == expected.status_code == code
            assert denied.json() == expected.json()

        # A personal API token is deliberately restrictive in the schema.
        # Both surfaces leave the account and its token intact until the
        # browser explicitly deletes the token through its own endpoint.
        for path, credential, existing in [
            (_ME, self_headers, self_token),
            (other_path, admin, other_token),
        ]:
            oracle = await legacy.delete(path, headers=credential)
            blocked = await native.delete(path, headers=credential)
            assert oracle.status_code == blocked.status_code == 409, (oracle.text, blocked.text)
            assert blocked.json() == oracle.json() and "still owns resources" in blocked.json()["detail"]
            assert (await native.get(_ME, headers=existing)).status_code == 200
        for credential, token_id in [(self_headers, self_token_id), (other_headers, other_token_id)]:
            removed = await native.delete(f"{_ME}/tokens/{token_id}", headers=credential)
            assert removed.status_code == 204
        for existing in (self_token, other_token):
            assert (await native.get(_ME, headers=existing)).status_code == 401

        # A query-string user ID does not change the subject of self-removal.
        local_self = await native.delete(_ME, headers=self_headers, params={"user_id": actor_id})
        local_other = await native.delete(other_path, headers=admin)
        assert [local_self.status_code, local_other.status_code] == [204, 204], (local_self.text, local_other.text)
        assert local_self.content == local_other.content == b""
        assert "set-cookie" not in local_self.headers and "set-cookie" not in local_other.headers
        for old in (self_headers, other_headers, self_token, other_token):
            assert (await native.get(_ME, headers=old)).status_code == 401
        for cookie in (self_cookie, other_cookie):
            assert (await native.post(_REFRESH, headers=cookie)).status_code == 401
        assert (await native.get(_ME, headers=admin)).status_code == 200
        assert (await native.get(_ME, headers=admin_token)).status_code == 200
        async with committed_database() as reader:
            for model, column in (
                (User, User.id), (UserRefreshSession, UserRefreshSession.user_id), (UserToken, UserToken.user_id),
            ):
                assert await reader.scalar(select(model.id).where(column.in_([self_id, new_other]))) is None


@pytest.mark.asyncio
async def test_last_administrator_and_active_or_archived_resources_refuse_removal(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    admin, admin_id = await _account(committed_database, "last-admin")
    _, backup_id = await _account(committed_database, "inactive-admin")
    _, live_owner = await _account(committed_database, "live-owner")
    archive_browser, archive_owner = await _account(committed_database, "archived-owner")
    async with committed_database.begin() as writer:
        administrator = (await writer.scalars(select(Role).where(Role.code == "admin"))).one()
        backup = await writer.get(User, backup_id)
        live_admin = await writer.get(User, admin_id)
        assert backup is not None and live_admin is not None
        backup.is_active = False
        live_admin.language = "fr"
        writer.add_all([Assignment(user_id=user_id, role_id=administrator.id, is_default=True)
                        for user_id in (admin_id, backup_id)])
        title = Title(label="Synthetic ownership", gender="X")
        writer.add(title)
        await writer.flush()
        writer.add_all([
            Agent(user_id=live_owner, title_id=title.id, code="synthetic-removal-live",
                  first_name="Active", last_name="Fixture"),
            Agent(user_id=archive_owner, title_id=title.id, code="synthetic-removal-archived",
                  first_name="Archived", last_name="Fixture", deleted_at=datetime.now(timezone.utc)),
        ])

    async def resources():
        async with committed_database() as reader:
            return (await reader.execute(text("""
                SELECT id,user_id,deleted_at FROM public.agents WHERE code LIKE 'synthetic-removal-%' ORDER BY id
            """))).all()

    before = await resources()
    assert len(before) == 2 and sum(row.deleted_at is None for row in before) == 1
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        admin_headers, _ = await _browser(native, admin)
        archive_headers, _ = await _browser(native, archive_browser)
        for path, bearer, fragment in [
            (_ME, admin_headers, "administrateur actif"),
            (f"{_USERS}/{admin_id}", admin_headers, "administrateur actif"),
            (f"{_USERS}/{live_owner}", admin_headers, "Réaffectez"),
            (f"{_USERS}/{archive_owner}", admin_headers, "Réaffectez"),
            (_ME, archive_headers, "archived agents"),
        ]:
            oracle = await legacy.delete(path, headers=bearer)
            refused = await native.delete(path, headers=bearer)
            assert refused.status_code == oracle.status_code == 409
            assert refused.json() == oracle.json() and fragment in refused.json()["detail"]
        assert (await native.get(_ME, headers=admin_headers)).status_code == 200
        assert (await native.get(_ME, headers=archive_headers)).status_code == 200
        assert await resources() == before
        async with committed_database() as reader:
            kept = (await reader.scalars(select(User.id).where(User.id.in_([admin_id, backup_id, live_owner, archive_owner])))).all()
            assert set(kept) == {admin_id, backup_id, live_owner, archive_owner}


@pytest.mark.asyncio
async def test_directory_removal_rechecks_the_exact_grant_after_waiting_on_the_policy_lock(committed_database):
    actor, actor_id = await _deleter(committed_database, "revoked-delete-grant")
    _, target = await _account(committed_database, "after-delete-grant")
    async with _standalone(settings.POSTGRES_DB) as native:
        bearer, _ = await _browser(native, actor)
        pending = None
        try:
            async with asyncio.timeout(7), committed_database.begin() as revoker:
                await revoker.execute(text("SELECT pg_advisory_xact_lock(20042655670612)"))
                pending = asyncio.create_task(native.delete(f"{_USERS}/{target}", headers=bearer, timeout=9))
                await _wait_for_writer(committed_database, "%pg_advisory_xact_lock($1)%", wait_event="advisory")
                assert not pending.done()
                revoked = await revoker.execute(text("""
                    DELETE FROM public.role_privileges
                    WHERE role_id=(SELECT role_id FROM public.assignments WHERE user_id=:actor)
                    AND privilege_id=(SELECT id FROM public.privileges WHERE code='DELETE_USER')
                """), {"actor": actor_id})
                assert revoked.rowcount == 1
            assert (await pending).status_code == 403
            async with committed_database() as reader:
                assert await reader.get(User, target) is not None
        finally:
            if pending is not None and not pending.done():
                pending.cancel()
                await asyncio.gather(pending, return_exceptions=True)
