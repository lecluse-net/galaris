"""Read compatibility evidence left by DbAdmin."""

from __future__ import annotations

from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from .models import DbAdminActionRecord


async def action_previously_completed(session: AsyncSession, key: str) -> bool:
    """Historical success survives staging and retries of the same obligation.

    This proves an earlier import ran or was already satisfied, rather than
    asserting that its old source still describes mutable business state.
    """
    return await session.scalar(select(DbAdminActionRecord.finished_at).where(
        DbAdminActionRecord.key == key,
    )) is not None
