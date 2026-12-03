"""Provider capacity wakeups through the real SQLx LISTEN session."""

import asyncio

import pytest
from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.capacity_notifications import CHANNEL, subscribe
from core.native_runtime import RuntimeFeature, runtime_binary


async def _listener_pids(db: AsyncSession) -> set[int]:
    await db.execute(text("SELECT pg_stat_clear_snapshot()"))
    return set((await db.scalars(text(
        "SELECT pid FROM pg_stat_activity WHERE datname = current_database() "
        "AND application_name = 'galaris-postgres-listen'",
    ))).all())


async def _notify(db: AsyncSession, payload: str) -> None:
    await db.execute(text("SELECT pg_notify(:channel, :payload)"), {"channel": CHANNEL, "payload": payload})


@pytest.mark.asyncio
async def test_native_capacity_listener_commit_routing_reconnect_and_cleanup(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    assert runtime_binary(RuntimeFeature.POSTGRES_NOTIFICATIONS) is not None
    async with committed_database() as db:
        engine = db.get_bind().engine
        assert engine.url.database and engine.url.database.startswith("test_concurrency_")
        with subscribe(engine, 31) as first, subscribe(engine, 31) as second, subscribe(engine, 45) as other:
            events = (first, second, other)
            await asyncio.wait_for(asyncio.gather(*(event.wait() for event in events)), 5)
            initial_pids = await _listener_pids(db)
            assert len(initial_pids) == 1
            for event in events:
                event.clear()

            await _notify(db, "31")
            await db.rollback()
            await _notify(db, "45")
            assert not other.is_set()
            await db.commit()
            await asyncio.wait_for(other.wait(), 5)
            assert not first.is_set() and not second.is_set()
            other.clear()

            await _notify(db, "31")
            await db.commit()
            await asyncio.wait_for(asyncio.gather(first.wait(), second.wait()), 5)
            assert not other.is_set()
            first.clear()
            second.clear()

            # Reconnection must signal every current waiter again. A release
            # during the gap is not replayed by PostgreSQL's advisory channel.
            terminated = await db.scalar(text("SELECT pg_terminate_backend(:pid)"), {"pid": next(iter(initial_pids))})
            assert terminated is True
            await db.commit()
            await asyncio.wait_for(asyncio.gather(*(event.wait() for event in events)), 8)
            reconnected = await _listener_pids(db)
            assert len(reconnected) == 1 and reconnected.isdisjoint(initial_pids)
            for event in events:
                event.clear()
            await _notify(db, "31")
            await db.commit()
            await asyncio.wait_for(asyncio.gather(first.wait(), second.wait()), 5)
            assert not other.is_set()

        # Releasing the last subscription also cancels the bridge when idle.
        async with asyncio.timeout(5):
            while await _listener_pids(db):
                await asyncio.sleep(0.03)
