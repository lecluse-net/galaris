"""Dismiss help through the native browser API over committed PostgreSQL."""

import asyncio

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.user.auth_service import AccessTokenSubject, create_access_token_for_user
from core.user.models import User, UserHelpDismissal
from core.user.user_service import encrypt_password


_PATH = "/api/auth/me/help-dismissals"


@pytest.mark.asyncio
async def test_native_help_is_durable_per_account_and_requires_a_live_web_credential(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "fr")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    account_credentials = {
        "email": "synthetic-help-browser@example.com", "password": "synthetic-browser-715-help",
    }
    other_credentials = {
        "email": "synthetic-help-unassigned@example.com", "password": "synthetic-browser-419-help",
    }
    async with committed_database.begin() as writer:
        owner = User(email=account_credentials["email"], hashed_password=encrypt_password(account_credentials["password"]),
                     is_active=True, language="zh")
        other = User(email=other_credentials["email"], hashed_password=encrypt_password(other_credentials["password"]),
                     is_active=True)
        writer.add_all([owner, other])
        await writer.flush()
        owner_id, other_id = owner.id, other.id
        old_subject = AccessTokenSubject(id=owner.id, email=owner.email, display_name=None, auth_version=owner.auth_version)
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))

    async with (
        _standalone(settings.POSTGRES_DB, app_host="http://localhost") as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(credentials: dict[str, str]) -> dict[str, str]:
            response = await native.post("/api/auth/login-json", json=credentials)
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        web = await login(account_credentials)
        assert native.cookies
        issued = await legacy.post("/api/auth/me/tokens", headers=web, json={"label": "Synthetic help read denial"})
        assert issued.status_code == 201, issued.text
        personal = {"Authorization": f"Bearer {issued.json()['token']}"}
        for headers, status in (({}, 401), (personal, 403)):
            for method, path in (("GET", _PATH), ("PUT", f"{_PATH}/denied"), ("PUT", f"{_PATH}/Invalid%20key")):
                rust = await native.request(method, path, headers=headers)
                python = await legacy.request(method, path, headers=headers)
                assert rust.status_code == python.status_code == status, (rust.text, python.text)
                assert rust.json() == python.json()
                assert rust.headers.get("WWW-Authenticate") == python.headers.get("WWW-Authenticate")

        empty = await native.get(_PATH, headers=web)
        assert empty.status_code == 200 and empty.json() == []
        assert empty.headers["Cache-Control"] == "no-store"
        for key in ("invalid%20key", "_first", "-", "a" * 101):
            rust = await native.put(f"{_PATH}/{key}", headers=web)
            python = await legacy.put(f"{_PATH}/{key}", headers=web)
            assert rust.status_code == python.status_code == 422, (rust.text, python.text)
            assert rust.json() == python.json()

        result = await native.put(f"{_PATH}/documents", headers=web, params={"user_id": other_id})
        assert result.status_code == 204 and result.content == b""
        assert "Set-Cookie" not in result.headers
        duplicates = await asyncio.gather(*[native.put(f"{_PATH}/agents", headers=web) for _ in range(2)])
        assert all(result.status_code == 204 and result.content == b"" for result in duplicates)
        # A family-less historical Web JWT is still valid under require_web_session.
        old_token = await create_access_token_for_user(old_subject)
        historical = {"Authorization": f"Bearer {old_token}"}
        rust = await native.get(_PATH, headers=historical)
        python = await legacy.get(_PATH, headers=historical)
        assert rust.status_code == python.status_code == 200
        assert rust.json() == python.json() == ["agents", "documents"]

        # Logout revokes the first session; a fresh sign-in restores account state.
        assert (await native.post("/api/auth/logout")).status_code == 200
        assert (await native.get(_PATH, headers=web)).status_code == 401
        web = await login(account_credentials)
        restored = await native.get(_PATH, headers=web)
        assert restored.json() == ["agents", "documents"]
        assert restored.headers["Cache-Control"] == "no-store"

        # Revocation can happen after the request reaches the server but before
        # it obtains the account lock. It must not leave a committed acknowledgement.
        waiting: asyncio.Task[httpx.Response] | None = None
        try:
            async with committed_database.begin() as locker, committed_database() as observer:
                await locker.execute(text("SELECT id FROM public.users WHERE id = :id FOR UPDATE"), {"id": owner_id})
                blocker = await locker.scalar(text("SELECT pg_backend_pid()"))
                waiting = asyncio.create_task(native.put(f"{_PATH}/revoked", headers=web))
                async with asyncio.timeout(3):
                    while True:
                        await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                        blocked = await observer.scalar(text("""
                        SELECT EXISTS (
                            SELECT 1 FROM pg_stat_activity
                            WHERE datname = current_database()
                            AND application_name = 'galaris-http-write'
                            AND CAST(:blocker AS integer) = ANY(pg_blocking_pids(pid))
                        )
                        """), {"blocker": blocker})
                        if blocked:
                            break
                        await asyncio.sleep(.01)
                await locker.execute(text("UPDATE public.user_refresh_sessions SET revoked_at=now() WHERE user_id = :id"),
                                     {"id": owner_id})
            denied = await waiting
            assert denied.status_code == 401, denied.text
        finally:
            if waiting is not None and not waiting.done():
                waiting.cancel()
                await asyncio.gather(waiting, return_exceptions=True)

        member = await login(other_credentials)
        assert (await native.get(_PATH, headers=member)).json() == []
        assert (await native.put(f"{_PATH}/tasks.v2_next-run", headers=member, params={"user_id": owner_id})).status_code == 204
        assert (await native.get(_PATH, headers=member)).json() == ["tasks.v2_next-run"]

    async with committed_database() as reader:
        rows = await reader.execute(select(UserHelpDismissal.user_id, UserHelpDismissal.help_key)
                                    .order_by(UserHelpDismissal.user_id, UserHelpDismissal.help_key))
        assert list(rows.tuples()) == [(owner_id, "agents"), (owner_id, "documents"), (other_id, "tasks.v2_next-run")]
