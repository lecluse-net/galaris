"""Public causal scope whose execution evidence may still be consumed."""

from uuid import UUID

from sqlalchemy import Select, or_, select
from .models import Work, WorkStatus


def protected_work_ids() -> Select[tuple[UUID]]:
    """Include active work items and their whole parent/source component, cycle safely."""
    live = (
        select(Work.id, Work.parent_id, Work.source_work_id)
        .where(
            Work.deleted_at.is_(None),
            Work.status.not_in((WorkStatus.SUCCESS, WorkStatus.ERROR)),
        )
        .cte(recursive=True)
    )
    live = live.union(
        select(Work.id, Work.parent_id, Work.source_work_id).join(
            live,
            or_(
                Work.id == live.c.parent_id,
                Work.id == live.c.source_work_id,
                Work.parent_id == live.c.id,
                Work.source_work_id == live.c.id,
            ),
        )
    )
    return select(live.c.id)
