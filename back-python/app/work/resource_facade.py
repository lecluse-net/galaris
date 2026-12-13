"""Read-only Work projections for the canonical Galaris resource namespace."""

from __future__ import annotations

from collections.abc import Sequence
from typing import Any
from uuid import UUID

from sqlalchemy import String, cast, or_, select
from sqlalchemy.sql.elements import ColumnElement

from core.database import get_db

from .models import Work, WorkAmendment
from .schemas import Work as WorkSchema
from .access import agent_work_filter


async def work_index_readable(agent_id: int, *, allow_delegation: bool) -> ColumnElement[bool]:
    return await agent_work_filter(agent_id, allow_delegation=allow_delegation)


async def read_work_resource(
    work_id: UUID,
    *,
    actor_agent_id: int,
    allow_delegation: bool = True,
) -> dict[str, Any] | None:
    """Return one complete Work snapshot visible to its owner or requester."""

    work = await get_db().scalar(
        Work.histo_filter(
            select(Work).where(
                Work.id == work_id,
                await agent_work_filter(actor_agent_id, allow_delegation=allow_delegation),
            )
        )
    )
    if work is None:
        return None
    payload = WorkSchema.model_validate(work).model_dump(mode="json")
    payload["resource_uri"] = f"galaris://work/{work.id}"
    return payload


async def list_work_resources(
    *,
    actor_agent_id: int,
    query: str = "",
    offset: int = 0,
    limit: int = 100,
    allow_delegation: bool = True,
) -> list[dict[str, Any]]:
    """Return bounded Work summaries visible to one agent."""

    statement = select(
        Work.id,
        Work.revision,
        Work.label,
        Work.objective,
        Work.status,
        Work.paused,
        Work.agent_id,
        Work.requester_agent_id,
        Work.created_at,
        Work.updated_at,
    ).where(await agent_work_filter(actor_agent_id, allow_delegation=allow_delegation))
    normalized_query = query.strip()
    if normalized_query:
        pattern = f"%{normalized_query}%"
        statement = statement.where(
            or_(
                Work.label.ilike(pattern),
                Work.objective.ilike(pattern),
                Work.feedback.ilike(pattern),
                cast(Work.id, String).ilike(pattern),
            )
        )
    statement = Work.histo_filter(
        statement
        .order_by(Work.updated_at.desc(), Work.created_at.desc(), Work.id.desc())
        .offset(max(0, offset))
        # The resource provider requests one look-ahead row after its public page of 500.
        .limit(max(1, min(limit, 501)))
    )
    rows = (await get_db().execute(statement)).mappings().all()
    return [
        {
            "id": str(row["id"]),
            "revision": int(row["revision"] or 1),
            "label": str(row["label"] or ""),
            "objective": str(row["objective"] or ""),
            "status": row["status"].value,
            "paused": bool(row["paused"]),
            "agent_id": row["agent_id"],
            "requester_agent_id": row["requester_agent_id"],
            "created_at": row["created_at"].isoformat() if row["created_at"] else None,
            "updated_at": row["updated_at"].isoformat() if row["updated_at"] else None,
            "resource_uri": f"galaris://work/{row['id']}",
        }
        for row in rows
    ]


async def list_work_amendments_by_source(
    source_ids: Sequence[str],
) -> list[dict[str, Any]]:
    """Return immutable amendment lineage for exact conversation source identifiers."""

    normalized = tuple(
        dict.fromkeys(value.strip() for value in source_ids if value.strip())
    )
    if not normalized:
        return []
    rows = list(
        (
            await get_db().scalars(
                select(WorkAmendment)
                .where(WorkAmendment.source_id.in_(normalized))
                .order_by(WorkAmendment.created_at, WorkAmendment.id)
            )
        ).all()
    )
    return [
        {
            "id": str(item.id),
            "work_id": str(item.work_id),
            "work_uri": f"galaris://work/{item.work_id}",
            "source_kind": item.source_kind,
            "source_id": item.source_id,
            "disposition": item.disposition,
            "instruction": item.instruction,
            "reason": item.reason,
            "created_at": item.created_at.isoformat(),
            "applied_at": item.applied_at.isoformat() if item.applied_at else None,
        }
        for item in rows
    ]


__all__ = [
    "list_work_amendments_by_source",
    "list_work_resources",
    "read_work_resource",
]
