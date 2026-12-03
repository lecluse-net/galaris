"""The profile password form rotates the account credential on standalone HTTP."""

import asyncio
from http.cookies import SimpleCookie

import httpx
import pytest
from sqlalchemy import select, text

from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User, UserRefreshSession
from core.user.tests.test_native_profile_write import _LOGIN, _ME, _account
from core.user.user_service import verify_password


_REFRESH = "/api/auth/refresh"


def _session(response):
    assert response.status_code == 200 and response.headers["set-cookie"]
    jar = SimpleCookie()
    jar.load(response.headers["set-cookie"])
    name = settings.AUTH_REFRESH_COOKIE_NAME
    return (
        {"Authorization": f"Bearer {response.json()['access_token']}"},
        {"Cookie": f"{name}={jar[name].value}"},
    )


async def _browser(native, credentials):
    native.cookies.clear()
    return _session(await native.post(_LOGIN, json=credentials))


async def _durable(factory, user_id):
    async with factory() as reader:
        user = await reader.get(User, user_id)
        assert user is not None
        sessions = (await reader.execute(
            select(UserRefreshSession.id, UserRefreshSession.family_id, UserRefreshSession.revoked_at)
            .where(UserRefreshSession.user_id == user_id).order_by(UserRefreshSession.id)
        )).all()
        return user.auth_version, user.hashed_password, sessions


@pytest.mark.asyncio
async def test_profile_password_form_matches_the_browser_contract(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    legacy_account, _ = await _account(committed_database, "old-password-oracle")
    native_account, owner_id = await _account(committed_database, "new-native-password")
    new_password = "Cap-2026+" + "Ω" * 30 + "gH9"
    assert len(new_password.encode()) == 72 and len(new_password) < 72
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        legacy_headers, _ = await _browser(native, legacy_account)
        expected = await legacy.put(_ME, headers=legacy_headers, json={"password": new_password})
        assert expected.status_code == 200 and new_password not in expected.text
        assert (await legacy.get(_ME, headers=legacy_headers)).status_code == 401
        peer, _ = await _browser(native, {**legacy_account, "password": new_password})

        _, original = await _browser(native, native_account)
        headers, renewed = _session(await native.post(_REFRESH, headers=original))
        second, separate = await _browser(native, native_account)
        profile = (await native.get(_ME, headers=headers)).json()
        issued = await legacy.post(f"{_ME}/tokens", headers=headers, json={"label": "Synthetic retained API token"})
        assert issued.status_code == 201
        personal_token = {"Authorization": f"Bearer {issued.json()['token']}"}
        before = await _durable(committed_database, owner_id)
        assert len({row.family_id for row in before[2]}) == 2
        assert sum(row.revoked_at is None for row in before[2]) == 2

        rejected = await native.put(_ME, headers=personal_token, json={"password": new_password})
        assert rejected.status_code == 403
        for invalid in ("short-55", "Z" * 73, new_password + "x", "password1234", 123456789012):
            reference = await legacy.put(_ME, headers=headers, json={"password": invalid})
            refused = await native.put(_ME, headers=headers, json={"password": invalid})
            assert refused.status_code == reference.status_code == 422
            assert refused.json() == reference.json()
            assert str(invalid) not in refused.text
        assert await _durable(committed_database, owner_id) == before

        # A late failure revoking the sessions must also undo the bcrypt
        # update, authentication version and any accompanying profile edit.
        async with committed_database.begin() as inject:
            await inject.execute(text("""
                CREATE FUNCTION reject_synthetic_password_revocation() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    RAISE EXCEPTION 'synthetic browser revocation failure';
                END; $$
            """))
            await inject.execute(text("""
                CREATE TRIGGER reject_synthetic_password_revocation BEFORE UPDATE OF revoked_at
                ON public.user_refresh_sessions FOR EACH ROW EXECUTE FUNCTION reject_synthetic_password_revocation()
            """))
        failed = await native.put(_ME, headers=headers, json={"password": new_password, "display_name": "Must roll back"})
        assert failed.status_code == 500 and new_password not in failed.text
        assert await _durable(committed_database, owner_id) == before
        assert (await native.get(_ME, headers=headers)).json() == profile
        async with committed_database.begin() as inject:
            await inject.execute(text("DROP TRIGGER reject_synthetic_password_revocation ON public.user_refresh_sessions"))
            await inject.execute(text("DROP FUNCTION reject_synthetic_password_revocation()"))

        # This is the actual UI payload, with no current password or extra
        # challenge; the existing browser session is the write authority.
        changed = await native.put(_ME, headers=headers, json={"password": new_password})
        assert changed.status_code == 200, changed.text
        assert changed.json() == profile and new_password not in changed.text
        assert "set-cookie" not in changed.headers
        after = await _durable(committed_database, owner_id)
        assert after[0] == before[0] + 1
        assert not verify_password(native_account["password"], after[1])
        assert verify_password(new_password, after[1])
        assert [row.id for row in before[2]] == [row.id for row in after[2]]
        for old, revoked in zip(before[2], after[2], strict=True):
            assert revoked.revoked_at is not None
            if old.revoked_at is not None:
                assert revoked.revoked_at == old.revoked_at
        for expired in (headers, second):
            denied = await native.get(_ME, headers=expired)
            assert denied.status_code == 401 and denied.headers["www-authenticate"] == "Bearer"
        for cookie in (original, renewed, separate):
            assert (await native.post(_REFRESH, headers=cookie)).status_code == 401
        assert (await native.get(_ME, headers=personal_token)).json() == profile
        assert (await native.get(_ME, headers=peer)).status_code == 200
        native.cookies.clear()
        assert (await native.post(_LOGIN, json=native_account)).status_code == 401
        fresh, _ = await _browser(native, {**native_account, "password": new_password})
        assert (await native.get(_ME, headers=fresh)).json() == profile


@pytest.mark.asyncio
async def test_two_browser_password_changes_cannot_overwrite_the_first_committed_credential(committed_database):
    credentials, owner_id = await _account(committed_database, "password-race")
    async with _standalone(settings.POSTGRES_DB) as native:
        first, _ = await _browser(native, credentials)
        second, _ = await _browser(native, credentials)
        candidates = [
            {"password": "Synthetic-password-winner-61", "display_name": "First contender"},
            {"password": "Synthetic-password-winner-82", "display_name": "Second contender"},
        ]
        before = await _durable(committed_database, owner_id)
        pending = []
        try:
            async with committed_database.begin() as locker:
                await locker.execute(select(User.id).where(User.id == owner_id).with_for_update())
                pending = [asyncio.create_task(native.put(_ME, headers=header, json=body, timeout=10))
                           for header, body in zip((first, second), candidates, strict=True)]
                async with asyncio.timeout(7):
                    while True:
                        async with committed_database() as observer:
                            waiting = await observer.scalar(text("""
                                SELECT count(*) FROM pg_stat_activity WHERE datname=current_database()
                                    AND application_name='galaris-http-write' AND wait_event_type='Lock'
                                    AND query LIKE '%FROM public.users WHERE id=$1 AND is_active FOR UPDATE%'
                            """))
                        if waiting == 2:
                            break
                        assert not any(task.done() for task in pending)
                        await asyncio.sleep(.025)
            outcomes = await asyncio.gather(*pending)
            assert sorted(response.status_code for response in outcomes) == [200, 401]
            winner = candidates[next(i for i, response in enumerate(outcomes) if response.status_code == 200)]
            current, _ = await _browser(native, {**credentials, "password": winner["password"]})
            assert (await native.get(_ME, headers=current)).json()["display_name"] == winner["display_name"]
            after = await _durable(committed_database, owner_id)
            assert after[0] == before[0] + 1
        finally:
            for task in pending:
                if not task.done():
                    task.cancel()
            if pending:
                await asyncio.gather(*pending, return_exceptions=True)
