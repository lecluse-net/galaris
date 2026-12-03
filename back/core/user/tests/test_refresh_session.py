"""Persistent browser-session integration tests."""

import base64
import hmac

import pytest
from httpx import AsyncClient

from core import settings
from core.native_runtime import NativeProcess
from core.secrets import auth_secret_key
from datetime import datetime, timedelta, timezone
from sqlalchemy import event, select
from sqlalchemy.engine import Engine
from core.user import refresh_session_service as sessions
from core.user.models import User, UserRefreshSession
from core.database import get_db_session


async def _register_and_login(client: AsyncClient, email: str) -> tuple[str, str]:
    registration = await client.post(
        "/api/auth/register",
        json={"email": email, "password": "persistent-password"},
    )
    assert registration.status_code == 201

    login = await client.post(
        "/api/auth/login-json",
        json={"email": email, "password": "persistent-password"},
    )
    assert login.status_code == 200
    refresh_token = client.cookies.get(settings.AUTH_REFRESH_COOKIE_NAME)
    assert refresh_token
    return login.json()["access_token"], refresh_token


@pytest.mark.asyncio
async def test_login_refresh_and_logout_browser_session(
    client: AsyncClient,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    access_token, initial_refresh_token = await _register_and_login(
        client,
        "persistent-session@example.com",
    )

    set_cookie = client.cookies.get(settings.AUTH_REFRESH_COOKIE_NAME)
    assert set_cookie == initial_refresh_token

    refreshed = await client.post(
        "/api/auth/refresh",
        headers={"Authorization": f"Bearer {access_token}"},
    )
    assert refreshed.status_code == 200
    assert refreshed.json()["access_token"]

    rotated_refresh_token = client.cookies.get(settings.AUTH_REFRESH_COOKIE_NAME)
    assert rotated_refresh_token
    assert rotated_refresh_token != initial_refresh_token

    # Reopening the identity endpoint must still validate the account and the
    # session, without reloading the account or its unrelated role graph.
    statements: list[str] = []

    def record_sql(_conn, _cursor, statement, _parameters, _context, _many):
        if statement.lstrip().upper().startswith("SELECT"):
            statements.append(statement)

    event.listen(Engine, "before_cursor_execute", record_sql)
    try:
        for _ in range(2):
            statements.clear()
            current_user = await client.get(
                "/api/auth/me",
                headers={"Authorization": f"Bearer {refreshed.json()['access_token']}"},
            )
            assert current_user.status_code == 200
            assert len(statements) == 1, "Account and session must share one SQL snapshot"
    finally:
        event.remove(Engine, "before_cursor_execute", record_sql)

    logged_out = await client.post("/api/auth/logout")
    assert logged_out.status_code == 200
    assert client.cookies.get(settings.AUTH_REFRESH_COOKIE_NAME) is None

    old_access = await client.get(
        "/api/auth/me", headers={"Authorization": f"Bearer {access_token}"},
    )
    assert old_access.status_code == 401
    rotated_access = await client.get(
        "/api/auth/me", headers={"Authorization": f"Bearer {refreshed.json()['access_token']}"},
    )
    assert rotated_access.status_code == 401

    refresh_after_logout = await client.post("/api/auth/refresh")
    assert refresh_after_logout.status_code == 401


@pytest.mark.asyncio
async def test_concurrent_refresh_reuses_same_rotation(
    client: AsyncClient,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    access_token, initial_refresh_token = await _register_and_login(
        client,
        "concurrent-refresh@example.com",
    )

    first = await client.post(
        "/api/auth/refresh",
        headers={"Authorization": f"Bearer {access_token}"},
    )
    assert first.status_code == 200
    rotated_refresh_token = client.cookies.get(settings.AUTH_REFRESH_COOKIE_NAME)
    assert rotated_refresh_token
    expected = hmac.digest(
        auth_secret_key().encode(), f"galaris-refresh:{initial_refresh_token}".encode(), "sha256",
    )
    assert rotated_refresh_token == base64.urlsafe_b64encode(expected).rstrip(b"=").decode()

    concurrent = await client.post(
        "/api/auth/refresh",
        headers={
            "Authorization": f"Bearer {access_token}",
            "Cookie": (
                f"{settings.AUTH_REFRESH_COOKIE_NAME}={initial_refresh_token}"
            ),
        },
    )
    assert concurrent.status_code == 200
    assert client.cookies.get(settings.AUTH_REFRESH_COOKIE_NAME) == rotated_refresh_token


@pytest.mark.asyncio
@pytest.mark.parametrize("state", [
    "expired", "expired_revoked", "inactive", "replayed_inactive", "replayed_after_grace", "unknown",
])
async def test_invalid_refresh_cannot_resurrect_a_browser_session(db, state):
    user = User(email=f"{state}@example.test", hashed_password="unused", is_active=True)
    db.add(user)
    await db.commit()
    token = await sessions.create_refresh_session(user.id, user_agent="browser" * 100)
    row = await db.scalar(select(UserRefreshSession).where(UserRefreshSession.user_id == user.id))
    family = row.family_id
    assert len(row.user_agent) == 512
    if state.startswith("expired"):
        row.expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
        if state == "expired_revoked":
            row.revoked_at = datetime.now(timezone.utc)
    elif state == "replayed_inactive":
        await sessions.rotate_refresh_token(token)
        user.is_active = False
    elif state == "replayed_after_grace":
        await sessions.rotate_refresh_token(token)
        row.revoked_at = datetime.now(timezone.utc) - timedelta(
            seconds=settings.AUTH_REFRESH_TOKEN_REUSE_GRACE_SECONDS + 1,
        )
    elif state == "inactive":
        user.is_active = False
    await db.commit()
    error = sessions.RefreshTokenReplayError if state.startswith("replayed") else sessions.InvalidRefreshTokenError
    with pytest.raises(error):
        await sessions.rotate_refresh_token("unknown" if state == "unknown" else token)
    if state != "unknown":
        assert not await sessions.is_family_active(user.id, family)
    else:
        assert await sessions.is_family_active(user.id, family)
    with pytest.raises(sessions.InvalidRefreshTokenError):
        await sessions.family_for_token("unknown")
    assert not await sessions.revoke_refresh_token("unknown")


@pytest.mark.asyncio
async def test_failed_native_rotation_leaves_the_original_session_usable(db, monkeypatch):
    user = User(email="lost-refresh-runtime@example.test", hashed_password="unused", is_active=True)
    db.add(user)
    await db.commit()
    initial = await sessions.create_refresh_session(user.id)
    family = await sessions.family_for_token(initial)
    wait = NativeProcess.wait

    async def report_failed_exit(process):
        await wait(process)
        return 1

    with monkeypatch.context() as broken:
        broken.setattr(NativeProcess, "wait", report_failed_exit)
        with pytest.raises(RuntimeError, match="native refresh engine did not finish"):
            await sessions.rotate_refresh_token(initial)

    assert await sessions.is_family_active(user.id, family)
    row = (await db.scalars(select(UserRefreshSession).where(UserRefreshSession.family_id == family))).one()
    assert row.revoked_at is None and row.last_used_at is None
    assert (await sessions.rotate_refresh_token(initial)).family == family


@pytest.mark.asyncio
@pytest.mark.parametrize("missing", [True, False])
async def test_inactive_or_missing_account_cannot_create_refresh_credentials(db, missing):
    user = User(email="inactive-create@example.test", hashed_password="unused", is_active=False)
    db.add(user)
    await db.commit()
    with pytest.raises(sessions.InvalidRefreshTokenError):
        await sessions.create_refresh_session(2147483647 if missing else user.id)
    assert list(await db.scalars(select(UserRefreshSession))) == []


@pytest.mark.asyncio
@pytest.mark.parametrize("change", ["inactive", "version", "session", "expired", "user_token"])
async def test_warm_identity_never_survives_credential_revocation(client, change):
    from core.user import auth_service, token_service

    async with get_db_session() as db:
        user = User(email=f"cache-{change}@example.com", hashed_password="unused", is_active=True)
        db.add(user)
        await db.commit()
        if change == "user_token":
            record, token = await token_service.create_token_for_user(user.id)
        else:
            refresh = await sessions.create_refresh_session(user.id)
            family = await sessions.family_for_token(refresh)
            token = await auth_service.create_access_token_for_user(user, session_family=family)
        user_id = user.id

    headers = {"Authorization": f"Bearer {token}"}
    for _ in range(2):
        response = await client.get("/api/auth/me", headers=headers)
        assert response.status_code == 200
        assert response.json()["id"] == user_id

    async with get_db_session() as db:
        user = await db.get(User, user_id)
        if change == "inactive":
            user.is_active = False
        elif change == "version":
            user.auth_version += 1
        elif change == "session":
            await sessions.revoke_all_user_sessions(user_id)
        elif change == "expired":
            stored = await db.scalar(select(UserRefreshSession).where(UserRefreshSession.user_id == user_id))
            stored.expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
        else:
            await db.merge(record)
            stored = await db.get(type(record), record.id)
            stored.enabled = False
        await db.commit()
    assert (await client.get("/api/auth/me", headers=headers)).status_code == 401


@pytest.mark.asyncio
@pytest.mark.parametrize("claims,expected", [
    ({}, 200),  # Legacy JWT with neither a family nor an explicit auth version.
    ({"session_family": "unknown"}, 401),
    ({"session_family": 123}, 401),
    ({"user_id": 2147483647}, 401),
    ({"auth_version": 1}, 401),
])
async def test_access_claims_keep_legacy_compatibility_without_accepting_invalid_families(client, claims, expected):
    from core.user import auth_service

    email = "access-claims@example.com"
    async with get_db_session() as db:
        user = User(email=email, hashed_password="unused", is_active=True)
        db.add(user)
        await db.commit()
        user_id = user.id
    token = auth_service.create_access_token({"sub": email, "user_id": user_id, **claims})
    response = await client.get("/api/auth/me", headers={"Authorization": f"Bearer {token}"})
    assert response.status_code == expected
