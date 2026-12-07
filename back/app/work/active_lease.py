"""Durable active-Work lookup for stateless runtime callbacks."""

from __future__ import annotations

from datetime import datetime, timezone
from uuid import UUID

from sqlalchemy import or_, select

from core.database import get_db

from .models import Work


async def unique_leased_work_for_agent(agent_id: int) -> UUID | None:
    """Return the sole unexpired leased Work, failing closed when ambiguous."""

    now = datetime.now(timezone.utc)
    query = (
        select(Work.id)
        .where(
            Work.agent_id == agent_id,
            Work.lease_token.is_not(None),
            or_(Work.lease_expires_at.is_(None), Work.lease_expires_at > now),
        )
        .order_by(Work.updated_at.desc(), Work.created_at.desc())
        .limit(2)
    )
    work_ids = list((await get_db().scalars(Work.histo_filter(query))).all())
    return work_ids[0] if len(work_ids) == 1 else None


__all__ = ["unique_leased_work_for_agent"]
