"""Exercise the browser token manager over native HTTP and committed PostgreSQL."""

import asyncio
from hashlib import sha256
import re

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.user.models import User, UserToken
from core.user.user_service import encrypt_password
from core.util.encryption import decrypt_value, encrypt_value


_PATH = "/api/auth/me/tokens"
_PASSWORD = "Synthetic-personal-user-password-731"


def _bearer(value: str) -> dict[str, str]:
    return {"Authorization": f"Bearer {value}"}


async def _login(client: httpx.AsyncClient, email: str) -> dict[str, str]:
    result = await client.post("/api/auth/login-json", json={"email": email, "password": _PASSWORD})
    assert result.status_code == 200
    return _bearer(result.json()["access_token"])


@pytest.mark.asyncio
async def test_native_personal_tokens_keep_browser_authority_and_legacy_credential_interop(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "fr")
    owner_email = "synthetic-native-token-owner@example.com"
    neighbor_email = "synthetic-native-token-neighbor@example.com"
    async with committed_database.begin() as writer:
        await writer.merge(Param(name=Params.ALLOW_USER_REGISTRATION, value="true"))
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))

    async with (
        _standalone(settings.POSTGRES_DB, app_host="http://localhost") as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        for email, language in ((owner_email, "zh"), (neighbor_email, "fr")):
            account = await native.post("/api/auth/register", json={"email": email, "password": _PASSWORD, "language": language})
            assert account.status_code == 201
        web = await _login(native, owner_email)
        assert native.cookies
        expected = await legacy.post(_PATH, headers=web, json={"label": "Synthetic legacy client"})
        assert expected.status_code == 201
        legacy_token = expected.json()

        created = await native.post(_PATH, headers=web, json={"label": "Synthetic native client", "enabled": "true"})
        assert created.status_code == 201 and "Set-Cookie" not in created.headers
        token = created.json()
        secret = token["token"]
        token_id = token["id"]
        item = f"{_PATH}/{token_id}"
        personal = _bearer(secret)
        assert re.fullmatch(r"ut_[A-Za-z0-9_-]{64}", secret) is not None
        masked = f"{secret[:8]}...{secret[-8:]}"
        assert token["label"] == "Synthetic native client" and token["enabled"] is True
        assert set(token) == {"id", "user_id", "label", "token", "enabled", "created_at"}
        async with committed_database() as reader:
            stored = await reader.get(UserToken, token_id)
            assert stored is not None
            assert stored.token_encrypted != secret and decrypt_value(stored.token_encrypted) == secret
            assert stored.token_hash == sha256(secret.encode()).hexdigest()
            ciphertext, token_hash = stored.token_encrypted, stored.token_hash

        direct = await native.get(_PATH, headers=web)
        assert direct.status_code == 200
        assert direct.json() == (await legacy.get(_PATH, headers=web)).json()
        assert direct.json()[0] == {**token, "token": masked}
        assert all(value not in direct.text for value in (secret, ciphertext, token_hash))
        for client, credential in ((native, _bearer(legacy_token["token"])), (legacy, personal)):
            profile = await client.get("/api/auth/me", headers=credential)
            assert profile.status_code == 200 and profile.json()["email"] == owner_email

        for headers, status in (({}, 401), (personal, 403)):
            for method, path, body in (("GET", _PATH, None), ("POST", _PATH, {}),
                                       ("PUT", item, {"enabled": False}), ("DELETE", item, None)):
                rust = await native.request(method, path, headers=headers, json=body, params={"web_session_user_id": token["user_id"]})
                python = await legacy.request(method, path, headers=headers, json=body)
                assert rust.status_code == python.status_code == status
                assert rust.json() == python.json() and secret not in rust.text
                assert rust.headers.get("WWW-Authenticate") == python.headers.get("WWW-Authenticate")

        async with httpx.AsyncClient(base_url=native.base_url, trust_env=False) as other_browser:
            other = await _login(other_browser, neighbor_email)
            assert (await other_browser.get(_PATH, headers=other)).json() == []
            for method, body in (("PUT", {"enabled": False}), ("DELETE", None)):
                denied = await other_browser.request(method, item, headers=other, json=body, params={"user_id": token["user_id"]})
                expected = await legacy.request(method, item, headers=other, json=body)
                assert denied.status_code == expected.status_code == 404
                assert denied.json() == expected.json()

        for method, path, body in (("DELETE", f"{_PATH}/not-a-number", None),
                                   ("PUT", item, {"label": 1, "enabled": "never"}),
                                   ("POST", _PATH, {"enabled": None})):
            rust = await native.request(method, path, headers=web, json=body)
            python = await legacy.request(method, path, headers=web, json=body)
            assert rust.status_code == python.status_code == 422
            assert rust.json() == python.json()

        implicit = await native.post(_PATH, headers=web)
        assert implicit.status_code == 201 and implicit.json()["label"] is None and implicit.json()["enabled"] is True
        assert (await native.delete(f"{_PATH}/{implicit.json()['id']}", headers=web)).status_code == 204
        updated = await native.put(item, headers=web, json={"label": "Synthetic renamed", "enabled": False})
        assert updated.status_code == 200
        assert updated.json() == {**token, "token": masked, "label": "Synthetic renamed", "enabled": False}
        for client in (native, legacy):
            assert (await client.get("/api/auth/me", headers=personal)).status_code == 401
        patch = await native.put(item, headers=web, json={"label": None, "enabled": True})
        assert patch.status_code == 200 and patch.json() == {**updated.json(), "enabled": True}

        # Historical values may be short or unreadable at rest. The mask is
        # fail-closed, while the established hash-based client authority stays.
        short_secret = "ut_historical_short"
        async with committed_database.begin() as writer:
            writer.add_all([
                UserToken(user_id=token["user_id"], label="Short", token_encrypted=encrypt_value(short_secret),
                          token_hash=sha256(short_secret.encode()).hexdigest(), enabled=True),
                UserToken(user_id=token["user_id"], label="Corrupt", token_encrypted="synthetic-invalid-ciphertext",
                          token_hash=sha256(b"synthetic-corrupted-credential").hexdigest(), enabled=False),
            ])
        listed = await native.get(_PATH, headers=web)
        history = {row["label"]: row["token"] for row in listed.json()}
        assert history["Short"] == history["Corrupt"] == "ut_***...***"
        assert short_secret not in listed.text and "synthetic-invalid-ciphertext" not in listed.text
        assert (await native.get("/api/auth/me", headers=_bearer(short_secret))).status_code == 200

        renewed = await native.post("/api/auth/refresh", headers=web)
        assert renewed.status_code == 200
        newer = _bearer(renewed.json()["access_token"])
        assert (await native.get(_PATH, headers=newer)).status_code == 200
        assert (await native.post("/api/auth/logout")).status_code == 200
        for revoked in (web, newer):
            assert (await native.get(_PATH, headers=revoked)).status_code == 401
            assert (await native.delete(item, headers=revoked)).status_code == 401
        for client in (native, legacy):
            assert (await client.get("/api/auth/me", headers=personal)).status_code == 200

        fresh = await _login(native, owner_email)
        removed = await native.delete(item, headers=fresh)
        assert removed.status_code == 204 and removed.content == b""
        assert (await native.delete(item, headers=fresh)).status_code == 404
        for client in (native, legacy):
            assert (await client.get("/api/auth/me", headers=personal)).status_code == 401
        async with committed_database() as reader:
            assert await reader.get(UserToken, token_id) is None


@pytest.mark.asyncio
async def test_native_personal_issuance_cannot_commit_after_session_revoked_while_waiting_for_owner(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    email = "synthetic-native-token-race@example.com"
    async with committed_database.begin() as writer:
        user = User(email=email, hashed_password=encrypt_password(_PASSWORD), is_active=True)
        writer.add(user)
        await writer.flush()
        owner_id = user.id

    async with _standalone(settings.POSTGRES_DB) as native:
        headers = await _login(native, email)
        pending: asyncio.Task[httpx.Response] | None = None
        try:
            async with committed_database.begin() as locker, committed_database() as observer:
                await locker.execute(text("SELECT id FROM public.users WHERE id = :id FOR UPDATE"), {"id": owner_id})
                blocker = await locker.scalar(text("SELECT pg_backend_pid()"))
                pending = asyncio.create_task(native.post(_PATH, headers=headers, json={"label": "Revoked writer"}))
                async with asyncio.timeout(3):
                    while True:
                        await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                        blocked = await observer.scalar(text("""
                            SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                                WHERE datname=current_database() AND application_name='galaris-http-write'
                                AND CAST(:blocker AS integer) = ANY(pg_blocking_pids(pid)))
                        """), {"blocker": blocker})
                        if blocked:
                            break
                        await asyncio.sleep(.01)
                await locker.execute(text("UPDATE public.user_refresh_sessions SET revoked_at=now() WHERE user_id = :id"),
                                     {"id": owner_id})
            denied = await pending
            assert denied.status_code == 401 and denied.headers["WWW-Authenticate"] == "Bearer"
        finally:
            if pending is not None and not pending.done():
                pending.cancel()
                await asyncio.gather(pending, return_exceptions=True)
        assert (await native.get(_PATH, headers=headers)).status_code == 401
        async with committed_database() as reader:
            assert await reader.scalar(select(UserToken.id).where(UserToken.user_id == owner_id)) is None
