"""Exercise the post-login identity load on the native listener and live PostgreSQL."""

from datetime import datetime, timezone

import httpx
import jwt
import pytest
from sqlalchemy import delete
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize import Assignment, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.user.models import User, UserToken
from core.user.user_service import encrypt_password


_ME = "/api/auth/me"


@pytest.mark.asyncio
async def test_native_login_loads_the_exact_current_profile_for_web_and_personal_bearers(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "fr")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    credentials = {"email": "synthetic-native-profile@example.com", "password": "synthetic-profile-password-927"}
    async with committed_database.begin() as writer:
        account = User(
            email=credentials["email"], hashed_password=encrypt_password(credentials["password"]),
            display_name="Synthetic profile", is_active=True, language="zh",
            document_open_mode="dialog", document_library_mode="topics",
            created_at=datetime(2025, 3, 7, 9, 13, 35, tzinfo=timezone.utc),
        )
        other = User(email="other-synthetic-profile@example.com", hashed_password="unused", is_active=True)
        role = Role(code="synthetic-profile-role")
        writer.add_all([account, other, role])
        await writer.flush()
        assignment = Assignment(user_id=account.id, role_id=role.id, is_default=True)
        writer.add(assignment)
        await writer.flush()
        account_id, other_id, selected_id, assignment_id = account.id, other.id, role.id, assignment.id
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        _standalone(settings.POSTGRES_DB, app_host="http://localhost") as native,
    ):
        anonymous = await legacy.get(_ME)
        assert anonymous.status_code == 401 and anonymous.json() == {"detail": "Authentification requise"}
        login = await native.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200 and "set-cookie" in login.headers
        jwt_value = login.json()["access_token"]
        assert jwt.decode(jwt_value, options={"verify_signature": False})["role_id"] == selected_id
        web = {"Authorization": f"Bearer {jwt_value}"}
        expected = await legacy.get(_ME, headers=web)
        current = await native.get(_ME, headers=web, params={"user_id": other_id, "role_id": selected_id})
        assert current.status_code == expected.status_code == 200
        profile = current.json()
        assert profile == expected.json() == {
            "id": account_id, "email": credentials["email"], "display_name": "Synthetic profile", "language": "zh",
            "is_active": True, "invitation_pending": False, "avatar_url": None,
            "document_open_mode": "dialog", "document_library_mode": "topics", "created_at": "2025-03-07T09:13:35Z",
        }
        issued = await legacy.post(f"{_ME}/tokens", headers=web, json={"label": "Synthetic profile integration"})
        assert issued.status_code == 201
        personal_token = issued.json()
        personal = {"Authorization": f"Bearer {personal_token['token']}"}
        for bearer in ({}, {"Authorization": "Bearer invalid-synthetic-credential"}):
            denied = await native.get(_ME, headers=bearer)
            assert denied.status_code == 401 and denied.json() == anonymous.json()
            assert denied.headers["WWW-Authenticate"] == "Bearer" and "Set-Cookie" not in denied.headers

        # A stale role must not deny basic identity or give the token access to another account.
        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.id == assignment_id))
        for bearer in (web, personal):
            own_profile = await native.get(_ME, headers=bearer)
            assert own_profile.status_code == 200 and own_profile.json() == profile
            assert "Set-Cookie" not in own_profile.headers
        assert (await native.post("/api/auth/logout")).status_code == 200
        assert (await native.get(_ME, headers=web)).status_code == 401
        assert (await native.get(_ME, headers=personal)).json() == profile

        # Account deactivation and token revocation each take effect on the next read.
        async with committed_database.begin() as writer:
            saved = await writer.get(User, account_id)
            assert saved is not None
            saved.is_active = False
        assert (await native.get(_ME, headers=personal)).status_code == 401
        async with committed_database.begin() as writer:
            saved = await writer.get(User, account_id)
            credential = await writer.get(UserToken, personal_token["id"])
            assert saved is not None and credential is not None
            saved.is_active = True
            credential.enabled = False
        assert (await native.get(_ME, headers=personal)).status_code == 401


@pytest.mark.asyncio
async def test_native_profile_exposes_the_current_opaque_public_avatar_only(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "fr")
    credentials = {"email": "synthetic-avatar-profile@example.com", "password": "synthetic-avatar-password-931"}
    async with committed_database.begin() as writer:
        writer.add(User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]),
                        is_active=True, language="zh"))
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        _standalone(settings.POSTGRES_DB) as native,
    ):
        login = await native.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200
        bearer = {"Authorization": f"Bearer {login.json()['access_token']}"}
        assert (await native.get(_ME, headers=bearer)).json()["avatar_url"] is None
        previous = None
        for part in (b"first", b"replaced"):
            png = b"\x89PNG\r\n\x1a\nsynthetic-avatar-" + part
            uploaded = await legacy.post(f"{_ME}/avatar", headers=bearer, files={"file": ("avatar.png", png, "image/png")})
            assert uploaded.status_code == 200 and uploaded.json()["avatar_url"]
            profile = await native.get(_ME, headers=bearer)
            assert profile.json() == uploaded.json()
            current = profile.json()["avatar_url"]
            fetched = await native.get(current)
            assert fetched.status_code == 200 and fetched.content == png
            assert fetched.headers["Content-Type"] == "image/png"
            assert fetched.headers["Cache-Control"] == "public, max-age=31536000, immutable"
            if previous is not None:
                assert previous != current
                for headers, message in (({}, "Avatar introuvable"), (bearer, "未找到头像")):
                    missing = await native.get(previous, headers=headers)
                    expected = await legacy.get(previous, headers=headers)
                    assert missing.status_code == expected.status_code == 404
                    assert missing.json() == expected.json() == {"detail": message}
            previous = current
        invalid = await native.get("/api/auth/avatars/not-a-uuid")
        assert invalid.status_code == 422 and invalid.json()["detail"][0]["loc"] == ["path", "avatar_key"]
