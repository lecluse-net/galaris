"""Public foreground-activity query consumed by opportunistic workers."""

from __future__ import annotations

from datetime import datetime, timezone

from sqlalchemy import and_, exists, or_, select

from core.database import get_db, get_db_session

from .models import Work, WorkStatus


async def has_active_work() -> bool:
    """Return whether runnable or currently leased agentic work takes priority."""

    now = datetime.now(timezone.utc)
    active_phases = (
        WorkStatus.CREATE,
        WorkStatus.DISPATCH,
        WorkStatus.EXEC,
        WorkStatus.PLAN,
    )
    async with get_db_session():
        return bool(
            await get_db().scalar(
                select(
                    exists().where(
                        Work.deleted_at.is_(None),
                        Work.status.in_(active_phases),
                        Work.paused.is_(False),
                        or_(
                            and_(
                                Work.lease_token.is_not(None),
                                Work.lease_expires_at > now,
                            ),
                            Work.next_attempt_at.is_(None),
                            Work.next_attempt_at <= now,
                        ),
                    )
                )
            )
        )


__all__ = ["has_active_work"]
