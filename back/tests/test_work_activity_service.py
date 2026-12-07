from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from sqlalchemy.ext.asyncio import AsyncSession

from app.work import work_service
from app.work.models import Work, WorkStatus


def _work(
    label: str,
    status: WorkStatus,
    *,
    paused: bool = False,
    updated_at: datetime,
) -> Work:
    return Work(
        id=uuid4(),
        label=label,
        status=status,
        paused=paused,
        ai=True,
        updated_at=updated_at,
    )


@pytest.mark.asyncio
async def test_get_active_returns_only_executing_unpaused_work_items(db: AsyncSession) -> None:
    now = datetime.now(timezone.utc)
    older = _work("older", WorkStatus.DISPATCH, updated_at=now - timedelta(minutes=2))
    newer = _work("newer", WorkStatus.EXEC, updated_at=now)
    db.add_all([
        older,
        newer,
        _work("waiting", WorkStatus.PLAN, paused=True, updated_at=now),
        _work("created", WorkStatus.CREATE, updated_at=now),
        _work("done", WorkStatus.SUCCESS, updated_at=now),
    ])
    await db.commit()

    work_items = await work_service.get_active(limit=10)

    assert [work.id for work in work_items] == [newer.id, older.id]
