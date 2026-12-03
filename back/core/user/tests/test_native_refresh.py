"""Qualify Rust-owned browser session transactions on isolated PostgreSQL."""

import asyncio
import base64
import hmac
import json
from datetime import datetime, timedelta, timezone
from http.cookies import SimpleCookie
from uuid import uuid4

import jwt
import pytest
from httpx import ASGITransport, AsyncClient
from sqlalchemy import select, text

from core import settings
from core.authorize import Assignment, Role
from core.database import NativePostgresError, get_db_session, run_postgres_command
from core.database import middleware as database_middleware
from core.native_runtime import RuntimeFeature, runtime_binary
from core.secrets import auth_secret_key
from core.user import auth_service, browser_session_transport
from core.user import refresh_session_service as legacy
from core.user.models import User, UserRefreshSession
from core.util.token_hash import hash_token
from main import app


async def _native_session(kind: str, token: str, *, user_agent: str | None = None):
    binary = runtime_binary(RuntimeFeature.USER_BROWSER_SESSIONS)
    assert binary is not None, "Session qualification needs the rebuilt native runtime"
    payload: dict[str, object] = {"kind": kind, "token": token}
    if kind == "rotate":
        payload.update({
            "signing_key": auth_secret_key(), "user_agent": user_agent,
            "expiry_days": settings.AUTH_REFRESH_TOKEN_EXPIRE_DAYS,
            "grace_seconds": settings.AUTH_REFRESH_TOKEN_REUSE_GRACE_SECONDS,
        })
    return json.loads(await run_postgres_command(binary, "user-browser-sessions", payload, timeout=15))


async def _account_and_cookie() -> tuple[int, str, str]:
    async with get_db_session() as db:
        user = User(email=f"native-refresh-{uuid4()}@example.test", hashed_password="unused", is_active=True)
        db.add(user)
        await db.flush()
        token = await legacy.create_refresh_session(user.id, user_agent="original browser")
        return user.id, token, await legacy.family_for_token(token)


def _expected_replacement(token: str) -> str:
    digest = hmac.digest(auth_secret_key().encode(), f"galaris-refresh:{token}".encode(), "sha256")
    return base64.urlsafe_b64encode(digest).rstrip(b"=").decode()


@pytest.mark.asyncio
async def test_native_rotation_is_idempotent_in_grace_and_revokes_late_replay(committed_database):
    user_id, initial, family = await _account_and_cookie()
    expected_replacement = _expected_replacement(initial)
    other_user, _, other_family = await _account_and_cookie()
    async with get_db_session() as db:
        # A replay cannot revoke a different account even if its family ID is duplicated.
        other = await db.scalar(select(UserRefreshSession).where(UserRefreshSession.family_id == other_family))
        assert other is not None
        other.family_id = family

    results = await asyncio.gather(*(
        _native_session("rotate", initial, user_agent="native browser" * 80) for _ in range(2)
    ))
    assert sorted(result["kind"] for result in results) == ["reused", "rotated"]
    for result in results:
        assert result["user"]["id"] == user_id
        assert result["family"] == family
        assert result["token"] == expected_replacement

    async with get_db_session() as db:
        rows = list(await db.scalars(select(UserRefreshSession).where(UserRefreshSession.user_id == user_id)))
        assert len(rows) == 2
        previous = next(row for row in rows if row.token_hash == hash_token(initial))
        replacement = next(row for row in rows if row.token_hash == hash_token(expected_replacement))
        assert previous.revoked_at == previous.last_used_at
        assert previous.revoked_at is not None
        assert replacement.revoked_at is None
        assert replacement.user_agent == ("native browser" * 80)[:512]
        assert replacement.expires_at - previous.revoked_at == timedelta(days=settings.AUTH_REFRESH_TOKEN_EXPIRE_DAYS)

        # Rollback interoperability: the old adapter can rotate a credential emitted by Rust.
        restored = await legacy.rotate_refresh_token(expected_replacement)
        assert restored.family == family

        previous = await db.get(UserRefreshSession, previous.id)
        assert previous is not None
        previous.revoked_at = datetime.now(timezone.utc) - timedelta(minutes=5)

    assert await _native_session("rotate", initial) == {"kind": "replay"}
    async with get_db_session():
        assert not await legacy.is_family_active(user_id, family)
        assert await legacy.is_family_active(other_user, family)
    assert await _native_session("revoke", "unknown-cookie") is False


@pytest.mark.asyncio
async def test_native_rotation_rolls_back_if_replacement_cannot_be_committed(committed_database):
    user_id, initial, family = await _account_and_cookie()
    async with get_db_session() as db:
        collision = UserRefreshSession(
            user_id=user_id, family_id=str(uuid4()), token_hash=hash_token(_expected_replacement(initial)),
            expires_at=datetime.now(timezone.utc) + timedelta(days=1),
        )
        db.add(collision)
        await db.flush()
        collision_id = collision.id

    with pytest.raises(NativePostgresError, match="duplicate key"):
        await _native_session("rotate", initial)

    async with get_db_session() as db:
        original = await db.scalar(select(UserRefreshSession).where(UserRefreshSession.family_id == family))
        assert original is not None
        assert original.revoked_at is None and original.last_used_at is None
        collision = await db.get(UserRefreshSession, collision_id)
        assert collision is not None
        await db.delete(collision)

    replacement = await _native_session("rotate", initial)
    assert replacement["kind"] == "rotated"
    assert await _native_session("revoke", initial) is True
    async with get_db_session():
        assert not await legacy.is_family_active(user_id, family)


@pytest.mark.asyncio
async def test_native_rotation_reloads_family_after_legacy_account_revocation(committed_database):
    user_id, initial, family = await _account_and_cookie()
    rotating = None
    try:
        async with get_db_session() as db:
            assert await db.get(User, user_id, with_for_update=True) is not None
            rotating = asyncio.create_task(_native_session("rotate", initial))
            async with asyncio.timeout(10), committed_database() as observer:
                while not await observer.scalar(text(
                    "SELECT EXISTS (SELECT FROM pg_stat_activity "
                    "WHERE application_name = 'galaris-browser-sessions' AND wait_event_type = 'Lock')"
                )):
                    await observer.commit()
                    await asyncio.sleep(0.01)
            await legacy.revoke_all_user_sessions(user_id)
    finally:
        if rotating is not None:
            outcome = await rotating
    assert outcome == {"kind": "replay"}
    async with get_db_session():
        assert not await legacy.is_family_active(user_id, family)


@pytest.mark.asyncio
@pytest.mark.parametrize("native", [True, False], ids=["sqlx", "older-image"])
async def test_committed_http_refresh_and_logout_preserve_browser_and_role_contract(committed_database, monkeypatch, native):
    base_url = "https://native-sessions.example.test"
    monkeypatch.setattr(settings, "APP_HOST", base_url)
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    name = settings.AUTH_REFRESH_COOKIE_NAME

    def cookie_from(response):
        value = SimpleCookie()
        value.load(response.headers["set-cookie"])
        cookie = value[name]
        assert cookie["path"] == "/api/auth"
        assert cookie["httponly"] is True
        assert cookie["secure"] is True
        assert cookie["samesite"] == "lax"
        return cookie

    async with AsyncClient(transport=ASGITransport(app=app), base_url=base_url) as browser:
        email = "native-browser-http@example.com"
        password = "synthetic-browser-password"
        registration = await browser.post("/api/auth/register", json={"email": email, "password": password})
        assert registration.status_code == 201
        user_id = registration.json()["id"]
        login = await browser.post("/api/auth/login-json", json={"email": email, "password": password})
        assert login.status_code == 200
        initial = cookie_from(login).value
        original_bearer = login.json()["access_token"]
        assert browser.cookies.get(name) == initial
        original_claims = jwt.decode(original_bearer, auth_secret_key(), algorithms=[settings.ALGORITHM])
        family = original_claims["session_family"]

        async with get_db_session() as db:
            role = Role(code="native-refresh-member", display_name="Synthetic browser role")
            db.add(role)
            await db.flush()
            assignment = Assignment(user_id=user_id, role_id=role.id, is_default=False)
            db.add(assignment)
            await db.flush()
            role_id, assignment_id = role.id, assignment.id

        async def unexpected_legacy(*_args, **_kwargs):
            pytest.fail("The committed HTTP session mutation used the legacy transaction")

        if native:
            monkeypatch.setattr(legacy, "rotate_refresh_token", unexpected_legacy)
            monkeypatch.setattr(legacy, "revoke_refresh_token", unexpected_legacy)
        else:
            monkeypatch.setattr(browser_session_transport, "runtime_binary", lambda _feature: None)

        for endpoint in ("refresh", "logout"):
            denied = await browser.post(f"/api/auth/{endpoint}", headers={"Origin": "https://foreign.example.test"})
            assert denied.status_code == 403
            assert "set-cookie" not in denied.headers
        async with get_db_session() as db:
            rows = list(await db.scalars(select(UserRefreshSession).where(UserRefreshSession.family_id == family)))
            assert len(rows) == 1 and rows[0].revoked_at is None

        expired_hint = auth_service.create_access_token({**original_claims, "role_id": role_id}, -timedelta(minutes=1))
        stale_hint = auth_service.create_access_token({**original_claims, "role_id": 2_147_483_647})
        forged_hint = jwt.encode(
            {**original_claims, "role_id": role_id}, "different-synthetic-signing-key-00001", algorithm=settings.ALGORITHM,
        )
        refreshes = await asyncio.gather(*(
            browser.post("/api/auth/refresh", headers={
                "Origin": base_url, "Cookie": f"{name}={initial}", "Authorization": f"Bearer {previous}",
            }) for previous in (expired_hint, stale_hint, forged_hint)
        ))
        issued = []
        for response in refreshes:
            assert response.status_code == 200
            assert set(response.json()) == {"access_token", "token_type"}
            assert response.json()["token_type"] == "bearer"
            current = cookie_from(response)
            assert current.value == _expected_replacement(initial)
            assert int(current["max-age"]) == settings.AUTH_REFRESH_TOKEN_EXPIRE_DAYS * 86_400
            access = response.json()["access_token"]
            claims = jwt.decode(access, auth_secret_key(), algorithms=[settings.ALGORITHM])
            assert claims["session_family"] == family
            assert claims["user_id"] == user_id and claims["sub"] == email
            issued.append((access, claims))

        selected, stale, forged = (claims for _, claims in issued)
        assert selected["role_id"] == role_id and selected["assignment_id"] == assignment_id
        assert selected["role_code"] == "native-refresh-member" and selected["role_name"] == "Synthetic browser role"
        assert "role_id" not in stale and "assignment_id" not in stale
        assert forged["role_id"] == original_claims["role_id"] != role_id
        async with get_db_session() as db:
            rows = list(await db.scalars(select(UserRefreshSession).where(UserRefreshSession.family_id == family)))
            assert len(rows) == 2 and sum(row.revoked_at is None for row in rows) == 1

        access = issued[0][0]
        assert (await browser.get("/api/auth/me", headers={"Authorization": f"Bearer {access}"})).status_code == 200
        logout = await browser.post("/api/auth/logout", headers={"Origin": base_url, "Cookie": f"{name}={initial}"})
        assert logout.status_code == 200
        assert cookie_from(logout)["max-age"] == "0"
        assert browser.cookies.get(name) is None
        for revoked in (original_bearer, *(token for token, _ in issued)):
            assert (await browser.get("/api/auth/me", headers={"Authorization": f"Bearer {revoked}"})).status_code == 401
        assert (await browser.post("/api/auth/refresh", headers={"Cookie": f"{name}={initial}"})).status_code == 401
