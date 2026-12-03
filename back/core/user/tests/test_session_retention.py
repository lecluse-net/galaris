import asyncio
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
import pytest_asyncio
from sqlalchemy import select

from core import settings
from core.database import get_db_session
from core.user import refresh_session_service as sessions
from core.user.models import User, UserRefreshSession


@pytest_asyncio.fixture
async def retention_database(committed_database, monkeypatch):
    monkeypatch.setattr(settings, "POSTGRES_DB", committed_database.kw["bind"].url.database)
    return committed_database


@pytest.mark.asyncio
async def test_expired_rotation_can_be_pruned_without_losing_live_family_replay_evidence(retention_database):
    async with get_db_session() as db:
        user = User(email=f"retention-{uuid4()}@example.test", hashed_password="unused", is_active=True)
        db.add(user)
        await db.flush()
        user_id = user.id
        initial = await sessions.create_refresh_session(user_id)
        rotated = await sessions.rotate_refresh_token(initial)
        first = await db.scalar(select(UserRefreshSession).where(
            UserRefreshSession.token_hash == sessions._hash_token(initial),
        ))
        assert first is not None
        first.expires_at = datetime.now(timezone.utc) - timedelta(days=8)

    assert await sessions.purge_expired_sessions() == 1
    assert await sessions.purge_expired_sessions() == 0
    async with get_db_session():
        assert await sessions.is_family_active(user_id, rotated.family)
        assert (await sessions.rotate_refresh_token(rotated.token)).family == rotated.family


@pytest.mark.asyncio
async def test_retention_preview_and_purge_skip_locked_rows_and_preserve_the_cutoff(retention_database, monkeypatch):
    now = datetime(2026, 12, 1, tzinfo=timezone.utc)
    monkeypatch.setattr(sessions, "_utcnow", lambda: now)
    async with retention_database.begin() as writer:
        user = User(email="retention-lock@example.test", hashed_password="unused", is_active=True)
        writer.add(user)
        await writer.flush()
        candidates = [
            UserRefreshSession(
                user_id=user.id,
                family_id=str(uuid4()),
                token_hash=f"{age:064x}",
                expires_at=now - timedelta(days=age),
            )
            for age in (10, 9, 8, 7, 0)
        ]
        writer.add_all(candidates)
        await writer.flush()
        locked, first, second, cutoff, current = [session.id for session in candidates]

    identifiers = select(UserRefreshSession.id).where(UserRefreshSession.user_id == user.id).order_by(UserRefreshSession.id)
    async with retention_database.begin() as locker, retention_database() as observer:
        await locker.execute(identifiers.where(UserRefreshSession.id == locked).with_for_update())
        async with asyncio.timeout(10):
            assert await sessions.purge_expired_sessions(preview=True) == 2
            assert list(await observer.scalars(identifiers)) == [locked, first, second, cutoff, current]
            assert await sessions.purge_expired_sessions(batch_size=0) == 1
            assert list(await observer.scalars(identifiers)) == [locked, second, cutoff, current]

    assert await sessions.purge_expired_sessions() == 2
    assert await sessions.purge_expired_sessions(preview=True) == 0
    async with retention_database() as observer:
        assert list(await observer.scalars(identifiers)) == [cutoff, current]


@pytest.mark.asyncio
async def test_security_change_can_preserve_current_family_only(db):
    user = User(email=f"security-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(user); await db.commit()
    current = await sessions.create_refresh_session(user.id)
    other = await sessions.create_refresh_session(user.id)
    family = await sessions.family_for_token(current)
    await sessions.revoke_all_user_sessions(user.id, preserve_family=family)
    assert await sessions.is_family_active(user.id, family)
    assert not await sessions.is_family_active(user.id, await sessions.family_for_token(other))
