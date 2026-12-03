"""The signed-in browser edits only its own public profile on native HTTP."""

import asyncio
from datetime import datetime, timezone

import httpx
import jwt
import pytest
from sqlalchemy import select, text, update

from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params
from core.settings import settings
from core.user.models import User, UserRefreshSession
from core.user.user_service import encrypt_password


_ME = "/api/auth/me"
_LOGIN = "/api/auth/login-json"


async def _account(factory, label):
    credentials = {"email": f"profile-{label}-fixture@example.com", "password": "Synthetic-profile-editor-530"}
    async with factory.begin() as writer:
        owner = User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]),
                     display_name="Original name", is_active=True, language="en")
        writer.add(owner)
        await writer.flush()
        return credentials, owner.id


async def _login(native, credentials):
    login = await native.post(_LOGIN, json=credentials)
    assert login.status_code == 200 and login.headers["set-cookie"]
    token = login.json()["access_token"]
    fields = jwt.decode(token, options={"verify_signature": False})
    assert fields["session_family"]
    return {"Authorization": f"Bearer {token}"}, fields["session_family"]


@pytest.mark.asyncio
async def test_profile_form_updates_a_real_browser_session_and_reopens(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    credentials, owner_id = await _account(committed_database, "edit")
    async with committed_database.begin() as writer:
        other = User(email="profile-peer-fixture@example.com", hashed_password="unused",
                     display_name="Other account", is_active=True, language="zh")
        writer.add(other)
        await writer.flush()
        peer_id = other.id
        account = await writer.get(User, owner_id)
        assert account is not None
        snapshot_password, snapshot_version = account.hashed_password, account.auth_version

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        headers, _ = await _login(native, credentials)
        before = (await native.get(_ME, headers=headers)).json()
        unauthorized = await native.put(_ME, json={"display_name": "Denied"})
        assert unauthorized.status_code == 401 and unauthorized.headers["www-authenticate"] == "Bearer"
        old_put = await legacy.put(_ME, headers=headers, json={"display_name": "Profil synthétique"})
        assert old_put.status_code == 200
        assert old_put.json() == {**before, "display_name": "Profil synthétique"}
        new_put = await native.put(_ME, headers=headers, json={"display_name": ""})
        assert new_put.status_code == 200, new_put.text
        assert new_put.json() == {**before, "display_name": ""}
        assert "set-cookie" not in new_put.headers
        for field, raw in [("language", "es"), ("document_open_mode", False),
                           ("document_library_mode", "people"), ("display_name", 300)]:
            oracle = await legacy.put(_ME, headers=headers, json={field: raw})
            refused = await native.put(_ME, headers=headers, json={field: raw})
            assert refused.status_code == oracle.status_code == 422
            assert refused.json() == oracle.json()

        updates = {"language": "fr", "document_open_mode": "dialog", "document_library_mode": "topics"}
        preferences = await native.put(
            _ME, headers=headers, json={**updates, "id": peer_id}, params={"user_id": peer_id},
        )
        assert preferences.status_code == 200 and preferences.json() == {**new_put.json(), **updates}
        unchanged = await native.put(_ME, headers=headers, json={
            "display_name": None, "language": None, "document_open_mode": None,
            "document_library_mode": None, "password": None,
        })
        assert unchanged.status_code == 200 and unchanged.json() == preferences.json()
        assert (await legacy.get(_ME, headers=headers)).json() == preferences.json()

        issued = await legacy.post(f"{_ME}/tokens", headers=headers, json={"label": "Synthetic read token"})
        assert issued.status_code == 201
        personal = {"Authorization": f"Bearer {issued.json()['token']}"}
        assert (await native.get(_ME, headers=personal)).json() == preferences.json()
        old_denial = await legacy.put(_ME, headers=personal, json={"display_name": "Denied"})
        denial = await native.put(_ME, headers=personal, json={"display_name": "Denied"})
        assert denial.status_code == old_denial.status_code == 403 and denial.json() == old_denial.json()

        for extra in ({"email": "other@example.com"}, {"is_active": False}):
            refused = await native.put(_ME, headers=headers, json={"display_name": "Must not change", **extra})
            assert refused.status_code == 501
        assert (await native.get(_ME, headers=headers)).json() == preferences.json()
        async with committed_database() as reader:
            account = await reader.get(User, owner_id)
            peer = await reader.get(User, peer_id)
            assert account is not None and peer is not None
            assert account.hashed_password == snapshot_password and account.auth_version == snapshot_version
            assert account.is_active and account.email == credentials["email"]
            assert peer.language == "zh" and peer.display_name == "Other account"


async def _wait_for_writer(factory, statement, *, wait_event=None):
    async with asyncio.timeout(3):
        while True:
            async with factory() as observer:
                waiting = await observer.scalar(text("""
                    SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                        AND application_name='galaris-http-write' AND wait_event_type='Lock'
                        AND query LIKE :statement AND (CAST(:event AS text) IS NULL OR wait_event=:event))
                """), {"statement": statement, "event": wait_event})
            if waiting:
                return
            await asyncio.sleep(.025)


@pytest.mark.asyncio
async def test_profile_write_rechecks_the_browser_family_after_waiting_for_the_account(committed_database):
    credentials, owner_id = await _account(committed_database, "revoked")
    async with _standalone(settings.POSTGRES_DB) as native:
        headers, family = await _login(native, credentials)
        pending = None
        try:
            async with committed_database.begin() as revoker:
                await revoker.execute(select(User.id).where(User.id == owner_id).with_for_update())
                pending = asyncio.create_task(native.put(_ME, headers=headers, json={"display_name": "Do not save"}))
                await _wait_for_writer(committed_database, "%FROM public.users WHERE id=$1 AND is_active FOR UPDATE%")
                assert not pending.done()
                revoked = await revoker.execute(update(UserRefreshSession).where(
                    UserRefreshSession.user_id == owner_id, UserRefreshSession.family_id == family,
                ).values(revoked_at=datetime.now(timezone.utc)))
                assert revoked.rowcount == 1
            denied = await pending
            assert denied.status_code == 401 and denied.headers["www-authenticate"] == "Bearer"
            async with committed_database() as reader:
                assert await reader.scalar(select(User.display_name).where(User.id == owner_id)) == "Original name"
        finally:
            if pending is not None and not pending.done():
                pending.cancel()
                await asyncio.gather(pending, return_exceptions=True)


@pytest.mark.asyncio
async def test_profile_language_is_committed_before_the_registered_access_observer(committed_database):
    credentials, owner_id = await _account(committed_database, "observer")
    async with committed_database.begin() as writer:
        await writer.merge(Param(name=Params.GALARIS_AGENT_ID, value=None))
    async with _standalone(settings.POSTGRES_DB) as native:
        headers, _ = await _login(native, credentials)
        pending = None
        try:
            async with committed_database.begin() as blocker:
                # This known guard is held only by the real initial-assistant observer.
                await blocker.execute(text("SELECT pg_advisory_xact_lock(719362840125)"))
                pending = asyncio.create_task(native.put(_ME, headers=headers, json={"language": "zh"}))
                await _wait_for_writer(committed_database, "%pg_advisory_xact_lock(719362840125)%", wait_event="advisory")
                assert not pending.done()
                async with committed_database() as reader:
                    assert await reader.scalar(select(User.language).where(User.id == owner_id)) == "zh"
            assert (await pending).json()["language"] == "zh"
        finally:
            if pending is not None and not pending.done():
                pending.cancel()
                await asyncio.gather(pending, return_exceptions=True)
