"""Exercise native avatar mutations, browser authority and committed invalidations."""

import asyncio
from uuid import uuid4

import asyncpg
import httpx
import pytest
from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_avatar_journey_keeps_profile_urls_and_notifications_in_sync(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "fr")
    credentials = {"email": "synthetic-avatar-writer@example.com", "password": "Jays against summer skies"}
    png = b"\x89PNG\r\n\x1a\n" + b"synthetic committed profile image"
    gif = b"GIF89a" + b"synthetic replacement image"
    other_avatar = uuid4()
    path = "/api/auth/me/avatar"
    async with committed_database.begin() as writer:
        account = User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]),
                       display_name="Synthetic profile photo owner", is_active=True, language="zh")
        other = User(email="synthetic-other-avatar@example.com", hashed_password="unused", is_active=True,
                     avatar=png, avatar_key=other_avatar, avatar_mime_type="image/png")
        writer.add_all([account, other])
        await writer.flush()
        account_id, other_id = account.id, other.id
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))

    observer = await asyncpg.connect(
        host=settings.POSTGRES_HOST, port=settings.POSTGRES_PORT, database=settings.POSTGRES_DB,
        user=settings.POSTGRES_USER, password=settings.POSTGRES_PASSWORD, timeout=4,
    )
    notifications: asyncio.Queue[str] = asyncio.Queue()

    def received(_connection: asyncpg.Connection, _pid: int, _channel: str, user_id: str) -> None:
        notifications.put_nowait(user_id)

    try:
        await observer.add_listener("galaris_user_avatar", received)
        async with (
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
            _standalone(settings.POSTGRES_DB, app_host="http://localhost") as native,
        ):
            login = await native.post("/api/auth/login-json", json=credentials)
            assert login.status_code == 200, login.text
            web = {"Authorization": f"Bearer {login.json()['access_token']}"}
            issued = await legacy.post("/api/auth/me/tokens", headers=web, json={"label": "Synthetic avatar readonly"})
            assert issued.status_code == 201, issued.text
            personal = {"Authorization": f"Bearer {issued.json()['token']}"}
            original = (await native.get("/api/auth/me", headers=web)).json()
            assert original["id"] == account_id and original["avatar_url"] is None
            for auth, expected in (({}, 401), (personal, 403)):
                for method in ("POST", "DELETE"):
                    files = {"file": ("synthetic.png", png, "image/png")} if method == "POST" else None
                    rust = await native.request(method, path, headers=auth, files=files)
                    python = await legacy.request(method, path, headers=auth, files=files)
                    assert rust.status_code == python.status_code == expected, (rust.text, python.text)
                    assert rust.json() == python.json()
                    assert rust.headers.get("WWW-Authenticate") == python.headers.get("WWW-Authenticate")

            for files, expected in (
                ({"unrelated": ("synthetic.png", png, "image/png")}, 422),
                ({"file": ("synthetic.svg", b"<svg />", "image/svg+xml")}, 400),
                ({"file": ("synthetic-spoof.png", gif, "image/png")}, 400),
                ({"file": ("synthetic-oversized.png", png.ljust(5_000_001, b"a"), "image/png")}, 413),
            ):
                rust = await native.post(path, headers=web, files=files)
                python = await legacy.post(path, headers=web, files=files)
                assert rust.status_code == python.status_code == expected, (rust.text, python.text)
                assert rust.json() == python.json()
            assert notifications.empty()
            assert await observer.fetchval("SELECT avatar_key FROM public.users WHERE id=$1", account_id) is None

            previous = None
            for media_type, content in (("image/png", png.ljust(5_000_000, b"a")), ("image/gif", gif)):
                rust = await native.post(path, headers=web, params={"user_id": other_id},
                                         files={"file": ("synthetic-avatar", content, media_type)})
                assert rust.status_code == 200, rust.text
                assert "Set-Cookie" not in rust.headers
                assert await asyncio.wait_for(notifications.get(), 3) == str(account_id)
                key = await observer.fetchval("SELECT avatar_key FROM public.users WHERE id=$1", account_id)
                url = rust.json()["avatar_url"]
                assert url == f"/api/auth/avatars/{key}"
                assert rust.json() == {**original, "avatar_url": url}
                assert rust.json() == (await legacy.get("/api/auth/me", headers=web)).json()
                public = await native.get(url)
                assert public.status_code == 200 and public.content == content
                assert public.headers["content-type"] == media_type
                assert public.headers["cache-control"] == "public, max-age=31536000, immutable"
                if previous is not None:
                    assert previous != url and (await native.get(previous)).status_code == 404
                previous = url

            removed = await native.delete(path, headers=web)
            assert removed.status_code == 200 and removed.json() == original
            assert await asyncio.wait_for(notifications.get(), 3) == str(account_id)
            assert await observer.fetchval("SELECT avatar_key FROM public.users WHERE id=$1", account_id) is None
            assert previous is not None and (await native.get(previous)).status_code == 404
            assert (await native.get(f"/api/auth/avatars/{other_avatar}")).content == png

            # Race a valid upload against revocation by holding the same real
            # owner lock that refresh/logout use. The writer must recheck after it waits.
            async with committed_database.begin() as locker:
                await locker.execute(text("SELECT id FROM public.users WHERE id = :id FOR UPDATE"), {"id": account_id})
                blocker = await locker.scalar(text("SELECT pg_backend_pid()"))
                waiting = asyncio.create_task(native.post(path, headers=web, files={"file": ("racing.png", png, "image/png")}))
                async with asyncio.timeout(3):
                    while not await observer.fetchval(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1::integer = ANY(pg_blocking_pids(pid)))", blocker,
                    ):
                        await asyncio.sleep(.01)
                assert notifications.empty()
                await locker.execute(text("UPDATE public.user_refresh_sessions SET revoked_at=now() WHERE user_id = :id"), {"id": account_id})
            denied = await waiting
            assert denied.status_code == 401, denied.text
            assert notifications.empty()
            assert await observer.fetchval("SELECT avatar_key FROM public.users WHERE id=$1", account_id) is None
    finally:
        await observer.close()
