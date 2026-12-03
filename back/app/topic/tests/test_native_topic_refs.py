"""Topic badge names resolve from the same authorized public references on both servers."""

from datetime import datetime, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.topic.models import Topic
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


_PATH = "/api/topics/refs"
_PASSWORD = "Synthetic topic badge account yellow index 27"


@pytest.mark.asyncio
async def test_native_topic_badges_match_public_identity_visibility_and_batch_limit(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        codes = ("CHAT_ACCESS", "PERMISSION_ACCESS")
        grants = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        allowed = Role(code="synthetic-topic-badge-chat", privileges=[grants["CHAT_ACCESS"]])
        unrelated = Role(code="synthetic-topic-badge-unrelated", privileges=[grants["PERMISSION_ACCESS"]])
        password = encrypt_password(_PASSWORD)
        reader = User(email="topic-badge-reader@example.com", hashed_password=password, is_active=True)
        outsider = User(email="topic-badge-outsider@example.com", hashed_password=password, is_active=True)
        writer.add_all([allowed, unrelated, reader, outsider])
        await writer.flush()
        allowed_role, chat_grant = allowed.id, grants["CHAT_ACCESS"].id
        writer.add_all([
            Assignment(user_id=reader.id, role_id=allowed.id, is_default=True),
            Assignment(user_id=outsider.id, role_id=unrelated.id, is_default=True),
            Assignment(user_id=outsider.id, role_id=allowed.id),
        ])
        second, first, last, archived, missing = (UUID(int=index) for index in (2, 1, 3, 4, 5))
        writer.add_all([
            Topic(id=second, title="A synthetic topic", description="Body must not appear in this picker"),
            Topic(id=first, title="A synthetic topic", keywords=["keyword-not-a-badge-field"]),
            Topic(id=last, title="B synthetic topic"),
            Topic(id=archived, title="A archived synthetic topic", deleted_at=datetime(2026, 1, 15, tzinfo=timezone.utc)),
            Topic(id=uuid4(), title="C active but not requested"),
        ])

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def sign_in(user: User) -> dict[str, str]:
            signed = await native.post("/api/auth/login-json", json={"email": user.email, "password": _PASSWORD})
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        actor, restricted = [await sign_in(user) for user in (reader, outsider)]

        async def same(headers: dict[str, str], ids: list[str], status: int) -> httpx.Response:
            params = [("ids", value) for value in ids]
            old = await legacy.get(_PATH, headers=headers, params=params)
            new = await native.get(_PATH, headers=headers, params=params)
            assert old.status_code == new.status_code == status, (old.text, new.text)
            assert old.json() == new.json(), (old.text, new.text)
            return new

        ids = [str(last), str(second), first.hex, str(archived), str(missing), str(first)]
        expected = [{"id": str(key), "title": label} for key, label in (
            (first, "A synthetic topic"), (second, "A synthetic topic"), (last, "B synthetic topic"),
        )]
        assert (await same(actor, ids, 200)).json() == expected
        assert (await same(actor, [], 200)).json() == []
        assert (await same(actor, [str(first)] * 500, 200)).json() == [expected[0]]
        await same(actor, [str(first)] * 501, 422)
        await same({}, ids, 401)
        await same(restricted, ids, 403)

        bad = "synthetic-invalid-uuid-redacted"
        for server in (legacy, native):
            response = await server.get(_PATH, headers=actor, params=[("ids", str(first)), ("ids", bad)])
            assert response.status_code == 422 and bad not in response.text
            [issue] = response.json()["detail"]
            assert issue["type"] == "uuid_parsing" and issue["loc"] == ["query", "ids", 1]

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == allowed_role, RolePrivilege.privilege_id == chat_grant,
            ))
        await same(actor, ids, 403)
