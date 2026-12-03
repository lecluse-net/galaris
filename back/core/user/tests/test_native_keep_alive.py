"""Renew a browser Bearer without rotating or widening its session."""

from datetime import timedelta
import time

import httpx
import jwt
import pytest
from sqlalchemy import delete, select, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize.models import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.auth_service import create_access_token
from core.user.models import User, UserRefreshSession
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_keep_alive_renews_only_the_valid_bearer_and_keeps_its_live_role(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic keep-alive account 865"
    async with committed_database.begin() as writer:
        grant = await writer.scalar(select(Privilege).where(Privilege.code == "READ_ROLE"))
        assert grant is not None
        ordinary = Role(code="synthetic-renewal-ordinary")
        selected = Role(code="synthetic-renewal-selected", privileges=[grant])
        account = User(email="synthetic-renewal@example.com", hashed_password=encrypt_password(password),
                       display_name="Synthetic original name", is_active=True, language="en")
        writer.add_all([ordinary, selected, account])
        await writer.flush()
        changed = Assignment(user_id=account.id, role_id=selected.id, is_default=False)
        writer.add_all([Assignment(user_id=account.id, role_id=ordinary.id, is_default=True), changed])
        await writer.flush()
        user_id, selected_id, assignment_id = account.id, selected.id, changed.id

    async def sessions():
        async with committed_database() as reader:
            return (await reader.execute(select(
                UserRefreshSession.id, UserRefreshSession.family_id, UserRefreshSession.token_hash,
                UserRefreshSession.expires_at, UserRefreshSession.last_used_at, UserRefreshSession.revoked_at,
            ).where(UserRefreshSession.user_id == user_id).order_by(UserRefreshSession.id))).all()

    def claims(token: str) -> dict[str, object]:
        return jwt.decode(token, options={"verify_signature": False})

    def bearer(token: str) -> dict[str, str]:
        return {"Authorization": f"Bearer {token}"}

    path = "/api/auth/keep-alive"
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        login = await native.post("/api/auth/login-json", json={"email": account.email, "password": password})
        assert login.status_code == 200, login.text
        refresh_name = settings.AUTH_REFRESH_COOKIE_NAME
        cookie = {"Cookie": f"{refresh_name}={login.cookies[refresh_name]}"}
        starter = bearer(login.json()["access_token"])
        switched = await native.post("/api/authorize/switch-role", json={"role_id": selected_id}, headers=starter)
        assert switched.status_code == 200, switched.text
        current_token = switched.json()["access_token"]
        original = claims(current_token)
        assert original["role_id"] == selected_id and original["assignment_id"] == assignment_id
        auth = {**bearer(current_token), **cookie}
        personal = await native.post("/api/auth/me/tokens", json={"label": "Synthetic renewal denial"}, headers=starter)
        assert personal.status_code == 201, personal.text
        unrelated = {**bearer(personal.json()["token"]), **cookie}
        expired = create_access_token(data=original, expires_delta=timedelta(seconds=-5))
        before = await sessions()
        assert len(before) == 1

        async def compared(headers: dict[str, str], status: int) -> dict[str, object]:
            oracle = await legacy.post(path, headers=headers)
            response = await native.post(path, headers=headers)
            assert response.status_code == oracle.status_code == status, (response.text, oracle.text)
            assert "Set-Cookie" not in response.headers and "Set-Cookie" not in oracle.headers
            data = response.json()
            if status != 200:
                assert "access_token" not in data and "access_token" not in oracle.json()
                return data
            assert data["token_type"] == oracle.json()["token_type"] == "bearer"
            actual, expected = claims(data["access_token"]), claims(oracle.json()["access_token"])
            now = int(time.time())
            for value in (actual, expected):
                expiry = value.pop("exp")
                assert isinstance(expiry, int) and 1790 <= expiry - now <= 1805
            assert actual == expected
            return actual

        await compared(cookie, 401)
        await compared(unrelated, 403)
        await compared({**bearer(expired), **cookie}, 401)
        async with committed_database.begin() as writer:
            await writer.execute(update(User).where(User.id == user_id).values(display_name="Synthetic renewed name"))
        current = await compared(auth, 200)
        assert current["session_family"] == original["session_family"]
        assert current["role_id"] == selected_id and current["assignment_id"] == assignment_id
        assert current["display_name"] == "Synthetic renewed name"

        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.id == assignment_id))
        narrowed = await compared(auth, 200)
        assert "role_id" not in narrowed and "assignment_id" not in narrowed
        assert narrowed["session_family"] == original["session_family"]
        assert await sessions() == before
        assert (await native.post("/api/auth/logout", headers=cookie)).status_code == 200
        await compared(auth, 401)
