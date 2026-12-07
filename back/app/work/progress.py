"""Durable Work queue and lease-pressure telemetry."""

from datetime import datetime, timezone
import logfire
from sqlalchemy import func, or_, select
from core.database import get_db
from .models import Work, WorkStatus

_age = logfire.metric_gauge("work_oldest_ready_seconds", unit="s")
_expired = logfire.metric_gauge("work_expired_leases")


async def record_progress_metrics() -> None:
    now = datetime.now(timezone.utc)
    active = Work.status.not_in((WorkStatus.SUCCESS, WorkStatus.ERROR))
    oldest = await get_db().scalar(
        select(func.min(Work.updated_at)).where(
            active,
            Work.paused.is_(False),
            Work.lease_token.is_(None),
            or_(Work.next_attempt_at.is_(None), Work.next_attempt_at <= now),
        )
    )
    _age.set(max(0, (now - oldest).total_seconds()) if oldest else 0)
    count = await get_db().scalar(
        select(func.count(Work.id)).where(
            active,
            Work.lease_token.is_not(None),
            Work.lease_expires_at < now,
        )
    )
    _expired.set(int(count or 0))
