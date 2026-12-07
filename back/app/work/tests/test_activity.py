from __future__ import annotations

from datetime import datetime, timezone

import pytest
from sqlalchemy.ext.asyncio import AsyncSession

from app.work.activity import has_active_work
from app.work.models import Work, WorkStatus


@pytest.mark.asyncio
async def test_deleted_work_does_not_block_background_work(
    db: AsyncSession,
) -> None:
    work = Work(
        label="Deleted active work",
        objective="Must not block opportunistic background work.",
        status=WorkStatus.CREATE,
        deleted_at=datetime.now(timezone.utc),
    )
    db.add(work)
    await db.commit()

    assert await has_active_work() is False

    work.deleted_at = None
    await db.commit()

    assert await has_active_work() is True
