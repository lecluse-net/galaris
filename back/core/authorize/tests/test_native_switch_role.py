"""Reissue only the role-scoped browser JWT and retain the actual refresh family."""

import time

import httpx
import jwt
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import UserModel, create_access_token
from core.user.models import UserRefreshSession
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_switch_role_preserves_session_and_never_promotes_personal_tokens(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic role switch credential 34"
    password_hash = encrypt_password(password)
    async with committed_database.begin() as writer:
        permission = (await writer.scalars(select(Privilege).where(Privilege.code == "TEAM_ACCESS"))).one()
        simple = Role(code="synthetic-switch-origin", display_name="Original")
        selected = Role(code="synthetic-switch-target", display_name="Target", privileges=[permission])
        off_scope = Role(code="synthetic-switch-other-account")
        user = UserModel(email="switch-role-owner@example.com", hashed_password=password_hash, is_active=True,
                         display_name="Synthetic role owner", language="fr")
        other = UserModel(email="switch-role-unrelated@example.com", hashed_password=password_hash, is_active=True)
        writer.add_all([simple, selected, off_scope, user, other])
        await writer.flush()
        first = Assignment(user_id=user.id, role_id=simple.id, is_default=True)
        target = Assignment(user_id=user.id, role_id=selected.id, is_default=False)
        writer.add_all([first, target, Assignment(user_id=other.id, role_id=off_scope.id, is_default=True)])
        await writer.flush()

    cookie_name = settings.AUTH_REFRESH_COOKIE_NAME
    switch_path = "/api/authorize/switch-role"
    refresh_path = "/api/auth/refresh"

    def bearer(token: str) -> dict[str, str]:
        return {"Authorization": f"Bearer {token}"}

    def claims(token: str) -> dict[str, object]:
        return jwt.decode(token, options={"verify_signature": False})

    async def sessions() -> list[tuple[object, ...]]:
        async with committed_database() as db:
            rows = (await db.scalars(select(UserRefreshSession).order_by(UserRefreshSession.id))).all()
            return [(row.id, row.user_id, row.family_id, row.token_hash, row.expires_at, row.revoked_at)
                    for row in rows]

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(account: UserModel) -> tuple[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": account.email, "password": password})
            assert signed.status_code == 200, signed.text
            refresh = signed.cookies.get(cookie_name)
            assert refresh is not None
            native.cookies.clear()
            return signed.json()["access_token"], refresh

        async def same(body: dict[str, int | str], status: int, headers: dict[str, str]) -> httpx.Response:
            rust = await native.post(switch_path, json=body, headers=headers)
            python = await legacy.post(switch_path, json=body, headers=headers)
            assert rust.status_code == python.status_code == status, (rust.text, python.text)
            assert "Set-Cookie" not in rust.headers and "Set-Cookie" not in python.headers
            if status != 200:
                assert rust.json() == python.json()
                assert "access_token" not in rust.json()
            else:
                assert rust.json()["token_type"] == python.json()["token_type"] == "bearer"
                now = int(time.time())
                current = claims(rust.json()["access_token"])
                historical = claims(python.json()["access_token"])
                for payload in (current, historical):
                    expiry = payload.pop("exp")
                    assert isinstance(expiry, int) and now + settings.AUTH_TOKEN_EXPIRE_MINUTES * 60 - 5 <= expiry <= now + settings.AUTH_TOKEN_EXPIRE_MINUTES * 60
                assert current == historical
            return rust

        owner_token, owner_cookie = await login(user)
        _, foreign_cookie = await login(other)
        snapshot = await sessions()
        original = claims(owner_token)
        assert original["role_id"] == simple.id and original["assignment_id"] == first.id
        assert (await native.get("/api/authorize/my-privileges", headers=bearer(owner_token))).json() == []
        request = {"role_id": selected.id}
        await same(request, 401, {"Cookie": f"{cookie_name}={owner_cookie}"})
        await same({}, 422, bearer(owner_token))
        await same({"role_id": "synthetic-invalid"}, 422, bearer(owner_token))
        await same({"role_id": off_scope.id}, 403, bearer(owner_token))

        credential = await native.post("/api/auth/me/tokens", json={"label": "Synthetic role switch"},
                                       headers=bearer(owner_token))
        assert credential.status_code == 201
        personal_token = credential.json()["token"]
        assert (await native.get("/api/auth/me", headers=bearer(personal_token))).status_code == 200
        await same(request, 403, {**bearer(personal_token), "Cookie": f"{cookie_name}={owner_cookie}"})

        # Switch uses only the authenticated Bearer even if an unrelated cookie
        # and a different Origin accompany it. It must not alter either family.
        response = await same(request, 200, {
            **bearer(owner_token), "Cookie": f"{cookie_name}={foreign_cookie}", "Origin": "https://synthetic.example.com",
        })
        swapped = response.json()["access_token"]
        switched = claims(swapped)
        assert switched["user_id"] == user.id and switched["sub"] == user.email
        assert switched["role_id"] == selected.id and switched["assignment_id"] == target.id
        assert switched["role_name"] == selected.display_name
        assert switched["session_family"] == original["session_family"]
        assert switched["auth_version"] == original["auth_version"]
        assert await sessions() == snapshot
        assert (await native.get("/api/authorize/my-privileges", headers=bearer(swapped))).json() == ["TEAM_ACCESS"]
        assert (await native.get("/api/authorize/my-privileges", headers=bearer(owner_token))).json() == []

        historical_jwt = create_access_token({"sub": user.email, "user_id": user.id, "auth_version": user.auth_version})
        unbound = await same(request, 200, bearer(historical_jwt))
        assert "session_family" not in claims(unbound.json()["access_token"])
        assert await sessions() == snapshot

        # Refresh remains the only rotation route and keeps its Origin guard.
        cookie = {"Cookie": f"{cookie_name}={owner_cookie}"}
        blocked = await native.post(refresh_path, headers={
            **bearer(swapped), **cookie, "Origin": "https://synthetic.example.com",
        })
        assert blocked.status_code == 403 and await sessions() == snapshot
        assert "Set-Cookie" not in blocked.headers
        rotated = await native.post(refresh_path, headers={
            **bearer(swapped), **cookie, "Origin": str(native.base_url).rstrip("/"),
        })
        assert rotated.status_code == 200, rotated.text
        replacement = rotated.cookies.get(cookie_name)
        assert replacement is not None and replacement != owner_cookie
        renewed = rotated.json()["access_token"]
        assert claims(renewed)["session_family"] == original["session_family"]
        assert claims(renewed)["role_id"] == selected.id

        async with committed_database.begin() as writer:
            live = await writer.get(Assignment, target.id)
            assert live is not None
            live.soft_delete()
        await same(request, 403, bearer(renewed))
        assert (await native.get("/api/authorize/my-privileges", headers=bearer(swapped))).json() == []
        back = await same({"role_id": simple.id}, 200, bearer(renewed))
        assert claims(back.json()["access_token"])["session_family"] == original["session_family"]

        last_cookie = {"Cookie": f"{cookie_name}={replacement}"}
        assert (await native.post("/api/auth/logout", headers=last_cookie)).status_code == 200
        for token in (owner_token, swapped, renewed, back.json()["access_token"]):
            rejected = await same({"role_id": simple.id}, 401, bearer(token))
            assert rejected.headers["WWW-Authenticate"] == "Bearer"
