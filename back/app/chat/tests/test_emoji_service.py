from __future__ import annotations

import asyncio
from datetime import datetime, timezone

import httpx
import pytest
from sqlalchemy import delete, func, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.chat.emoji_service import list_frequent_emojis, record_emoji_use
from app.chat.models import ChatEmojiUsage
from app.messenger.models import Message
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import runtime_settings
from core.settings import settings
from core.user import UserModel as User
from core.user.user_service import encrypt_password


def _user(email: str) -> User:
    return User(
        email=email,
        display_name=email,
        hashed_password="unused",
        is_active=True,
    )


@pytest.mark.asyncio
async def test_frequent_emojis_are_ranked_and_isolated_per_user(
    db: AsyncSession,
) -> None:
    first = _user("emoji-first@example.test")
    second = _user("emoji-second@example.test")
    db.add_all([first, second])
    await db.flush()

    await record_emoji_use(first.id, "😀")
    await record_emoji_use(first.id, "🚀")
    await record_emoji_use(first.id, "😀")
    await record_emoji_use(second.id, "🚀")

    assert await list_frequent_emojis(first.id) == ("😀", "🚀")
    assert await list_frequent_emojis(second.id) == ("🚀",)


@pytest.mark.asyncio
async def test_emoji_usage_rejects_arbitrary_text(db: AsyncSession) -> None:
    user = _user("emoji-invalid@example.test")
    db.add(user)
    await db.flush()

    with pytest.raises(ValueError, match="Invalid emoji"):
        await record_emoji_use(user.id, "not-an-emoji")


@pytest.mark.asyncio
async def test_frequent_emoji_list_is_limited_to_twenty_five(
    db: AsyncSession,
) -> None:
    user = _user("emoji-limit@example.test")
    db.add(user)
    await db.flush()
    emojis = [chr(0x1F600 + index) for index in range(30)]
    db.add_all(
        [
            ChatEmojiUsage(
                user_id=user.id,
                emoji=emoji,
                usage_count=index + 1,
            )
            for index, emoji in enumerate(emojis)
        ]
    )
    await db.flush()

    result = await list_frequent_emojis(user.id)

    assert len(result) == 25
    assert result == tuple(reversed(emojis[5:]))


@pytest.mark.asyncio
async def test_native_emoji_picker_preserves_ranked_private_usage_after_restart(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    frequent, usage = "/api/chat/emojis/frequent", "/api/chat/emojis/usage"
    password = "Synthetic separate picker sessions 578"
    emoji, other_emoji = "🧑🏽‍🚀", "🚀"
    stamp = datetime(2026, 8, 24, 9, 0, tzinfo=timezone.utc)
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    async with committed_database.begin() as writer:
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(
            Privilege.code.in_(("CHAT_ACCESS", "CHAT_SEND")),
        ))}
        reader = Role(code="synthetic-emoji-reader", privileges=[privileges["CHAT_ACCESS"]])
        send_only = Role(code="synthetic-emoji-send-only", privileges=[privileges["CHAT_SEND"]])
        owner = _user("synthetic-emoji-owner@example.com")
        other = _user("synthetic-emoji-other@example.com")
        for account in (owner, other):
            account.hashed_password = encrypt_password(password)
            account.language = "en"
        writer.add_all([owner, other, reader, send_only])
        await writer.flush()
        grant = Assignment(user_id=owner.id, role_id=reader.id, is_default=True)
        writer.add_all([grant, Assignment(user_id=owner.id, role_id=send_only.id),
                        Assignment(user_id=other.id, role_id=reader.id, is_default=True)])
        writer.add_all([
            ChatEmojiUsage(user_id=owner.id, emoji=chr(0x1F600 + index),
                           usage_count=3 if index in {0, 1, 2} else 1,
                           last_used_at=stamp.replace(minute=1 if index == 2 else 0))
            for index in reversed(range(28))
        ])
        await writer.flush()
        owner_id, other_id, grant_id, send_role = owner.id, other.id, grant.id, send_only.id
        initial_journal_entries = await writer.scalar(select(func.count(Message.id)))

    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy:
        async def compared(native, method, path, status, *, headers=None, **request):
            expected = await legacy.request(method, path, headers=headers, **request)
            result = await native.request(method, path, headers=headers, **request)
            assert result.status_code == expected.status_code == status, (result.text, expected.text)
            assert result.json() == expected.json()
            return result.json()

        async def login(native, account):
            native.cookies.clear()
            result = await native.post("/api/auth/login-json", json={"email": account.email, "password": password})
            assert result.status_code == 200
            return {"Authorization": f"Bearer {result.json()['access_token']}"}

        async with _standalone(settings.POSTGRES_DB) as native:
            first = await login(native, owner)
            second = await login(native, other)
            native.cookies.clear()
            initial = await compared(native, "GET", frequent, 200, headers=first)
            assert len(initial["items"]) == initial["limit"] == 25
            assert initial["items"][0] == "😂"
            assert await compared(native, "GET", f"{frequent}?user_id={owner_id}", 200, headers=second) == {
                "items": [], "limit": 25,
            }
            await compared(native, "GET", frequent, 401)
            await compared(native, "POST", usage, 401, json={"emoji": emoji})
            switched = await legacy.post("/api/authorize/switch-role", headers=first, json={"role_id": send_role})
            assert switched.status_code == 200
            send_headers = {"Authorization": f"Bearer {switched.json()['access_token']}"}
            await compared(native, "GET", frequent, 403, headers=send_headers)
            await compared(native, "POST", usage, 403, headers=send_headers, json={"emoji": emoji})
            for payload in ({}, {"emoji": ""}, {"emoji": "😀" * 65}, {"emoji": []},
                            {"emoji": emoji, "user_id": other_id}, {"emoji": "no-emoji"}, {"emoji": "😀 \u00a0"}):
                await compared(native, "POST", usage, 422, headers=first, json=payload)
            assert await compared(native, "GET", frequent, 200, headers=first) == initial

            writes = await asyncio.gather(*(native.post(usage, headers=first, json={"emoji": emoji}) for _ in range(4)))
            assert all(response.status_code == 200 for response in writes), [response.text for response in writes]
            updated = await compared(native, "GET", frequent, 200, headers=first)
            assert updated["items"][0] == emoji and len(updated["items"]) == updated["limit"] == 25
            assert updated in [response.json() for response in writes]
            assert (await native.post(f"{usage}?user_id={owner_id}", headers=second, json={"emoji": other_emoji})).json() == {
                "items": [other_emoji], "limit": 25,
            }

        # A fresh listener on the committed database is also a fresh picker load.
        async with _standalone(settings.POSTGRES_DB) as reopened:
            assert await compared(reopened, "GET", frequent, 200, headers=first) == updated
            assert await compared(reopened, "GET", frequent, 200, headers=second) == {"items": [other_emoji], "limit": 25}
            async with committed_database.begin() as writer:
                await writer.execute(delete(Assignment).where(Assignment.id == grant_id))
            await compared(reopened, "GET", frequent, 403, headers=first)
            await compared(reopened, "POST", usage, 403, headers=first, json={"emoji": emoji})

    async with committed_database() as reader_session:
        rows = (await reader_session.execute(select(ChatEmojiUsage.user_id, ChatEmojiUsage.emoji, ChatEmojiUsage.usage_count)
                .where(ChatEmojiUsage.emoji.in_((emoji, other_emoji))).order_by(ChatEmojiUsage.user_id))).all()
        assert rows == [(owner_id, emoji, 4), (other_id, other_emoji, 1)]
        assert await reader_session.scalar(select(func.count(Message.id))) == initial_journal_entries
