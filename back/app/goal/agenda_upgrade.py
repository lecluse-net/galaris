"""Append-only snapshots of cycles that predate the Goal agenda contract."""

from uuid import UUID

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession


async def snapshot_legacy_cycles(session: AsyncSession, goal_id: UUID) -> None:
    # Raw SQL deliberately includes retired Goals: restoring one must not rewrite its past.
    # Keep the same identity as the old read projection, and never refresh an existing snapshot.
    await session.execute(text("""INSERT INTO goal_occurrences
        (id, goal_id, cycle_id, scheduled_at, title, timezone, state)
        SELECT c.id, c.goal_id, c.id, c.created_at, g.title, 'UTC', 'linked'
        FROM goal_cycles c JOIN goals g ON g.id = c.goal_id
        WHERE c.goal_id = :goal
          AND NOT EXISTS (SELECT 1 FROM goal_occurrences o WHERE o.cycle_id = c.id)
        ON CONFLICT DO NOTHING"""), {"goal": goal_id})
