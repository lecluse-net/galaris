"""Work-owned read projections for other domains; no ORM object crosses the boundary."""

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import cast
from uuid import UUID

from sqlalchemy import Select, any_, bindparam, func, or_, select
from sqlalchemy.dialects.postgresql import ARRAY, UUID as PGUUID

from core.database import get_db
from .amendment_service import amendment_basis
from .models import Work, WorkStatus
from .operational_state import operational_snapshot
from .working_set import parse_working_set


@dataclass(frozen=True, slots=True)
class WorkWorkSnapshot:
    work_id: UUID
    state: str
    created_at: datetime
    activity_at: datetime
    fields: Mapping[str, object]


async def list_work_snapshots(
    *,
    work_ids: Sequence[UUID] | Select[tuple[UUID]] = (),
    message_group_id: str = "",
    paused_since: datetime | None = None,
    terminal_since: datetime | None = None,
    terminal_limit: int = 0,
    active_agent_id: int | None = None,
) -> tuple[WorkWorkSnapshot, ...]:
    """Read explicitly linked work and work admitted directly in a canonical room.

    This internal projection does not grant access: the caller must already own
    the room scope. ``active_agent_id`` selects only that agent's unfinished work,
    including automatic waits of any age and excluding manual holds/cancellation.
    It deliberately excludes historized WorkItems.
    """
    terminal = (WorkStatus.SUCCESS, WorkStatus.ERROR)
    if active_agent_id is not None:
        query = select(Work).where(
            Work.agent_id == active_agent_id,
            Work.status.in_((WorkStatus.CREATE, WorkStatus.DISPATCH, WorkStatus.PLAN, WorkStatus.EXEC)),
            Work.cancel_requested.is_(False),
        )
    else:
        linked = Work.id.in_(work_ids) if isinstance(work_ids, Select) else Work.id == any_(
            bindparam("linked_work_ids", list(work_ids), type_=ARRAY(PGUUID(as_uuid=True)))
        )
        scope = or_(linked, Work.message_group_id == message_group_id)
        eligible = Work.status.not_in(terminal)
        if terminal_limit > 0:
            activity = func.coalesce(Work.updated_at, Work.created_at)
            recent = select(Work.id).where(scope, Work.status.in_(terminal), Work.deleted_at.is_(None))
            if terminal_since is not None:
                recent = recent.where(activity > terminal_since)
            eligible = or_(eligible, Work.id.in_(
                recent.order_by(activity.desc(), Work.id.asc()).limit(terminal_limit).correlate(None)
            ))
        query = select(Work).where(scope, eligible)
    db = get_db()
    rows = (await db.scalars(Work.histo_filter(query.order_by(Work.created_at.desc(), Work.id.desc())))).all()
    if not rows:
        return ()
    parent_ids = bindparam("parent_ids", [row.id for row in rows], type_=ARRAY(PGUUID(as_uuid=True)))
    children = await db.scalars(Work.histo_filter(select(Work).where(
        Work.parent_id == any_(parent_ids), Work.status.not_in(terminal),
    ).order_by(Work.created_at.asc(), Work.id.asc())))
    by_parent: dict[UUID, list[Work]] = {}
    for child in children:
        if child.parent_id is not None:
            by_parent.setdefault(child.parent_id, []).append(child)
    snapshots: list[WorkWorkSnapshot] = []
    for work in rows:
        operational = operational_snapshot(work, by_parent.get(work.id, ()))
        state = operational["operational_state"]
        if active_agent_id is not None and (state == "PAUSED" or "user" in operational["pause_reasons"]):
            continue
        activity_at = work.updated_at or work.created_at
        activity_at = (
            activity_at.replace(tzinfo=timezone.utc)
            if activity_at.tzinfo is None
            else activity_at.astimezone(timezone.utc)
        )
        # Apply the caller's context window before interpreting historical results
        # or working sets. Old work must not poison an otherwise current context.
        if state == "PAUSED" and paused_since is not None and activity_at < paused_since:
            continue
        snapshots.append(
            WorkWorkSnapshot(
                work_id=work.id,
                state=state,
                created_at=work.created_at,
                activity_at=activity_at,
                fields={
                    "work_id": str(work.id),
                    "resource_uri": f"galaris://work/{work.id}",
                    "label": work.label,
                    "status": work.status.value,
                    "paused": work.paused,
                    "cancel_requested": work.cancel_requested,
                    "revision": work.revision,
                    "amendment_basis": amendment_basis(work),
                    "objective": str(work.objective or ""),
                    "result_available": work.get_execution_result() is not None,
                    "working_set": [
                        entry.model_dump(mode="json")
                        for entry in parse_working_set(work).active()[:25]
                    ],
                    **cast(Mapping[str, object], operational),
                },
            )
        )
    return tuple(snapshots)
