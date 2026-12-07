"""Work selection and configuration services for the AI analysis Lab."""

from __future__ import annotations

from app.llm import model_usages

from collections.abc import Collection
from datetime import datetime
from typing import cast
from uuid import UUID

from sqlalchemy import Select, String, cast as sa_cast, exists, or_, select
from sqlalchemy.dialects.postgresql import insert as pg_insert
from sqlalchemy.orm import joinedload, load_only, selectinload

from app.agent import Agent
from app.llm import llm_service
from app.work import Work
from core.database import get_db
from .transactions import publish
from core.i18n import tr

from .models import LabWork
from .schemas import LabConfig, LabLlmOption, LabWorkReference, LabWorkSummary


def work_summary(work: Work) -> LabWorkSummary:
    """Expose current work item facts without persisting a Lab-owned snapshot."""

    agent = work.agent
    return LabWorkSummary(
        work_id=work.id,
        revision=int(work.revision or 1),
        label=work.label,
        objective=work.objective,
        status=work.status.value,
        paused=bool(work.paused),
        effort=work.effort,
        forced_route=work.forced_route,
        forced_effort=work.forced_effort,
        feedback=work.feedback,
        last_error=work.last_error,
        cost=float(work.cost or 0.0),
        attempt_count=int(work.attempt_count or 0),
        agent_id=work.agent_id,
        agent_name=(
            f"{agent.first_name} {agent.last_name}".strip()
            if agent is not None
            else None
        ),
        agent_code=agent.code if agent is not None else None,
        driver=agent.agent_driver if agent is not None else None,
        created_at=cast(datetime | None, work.created_at),
        updated_at=work.updated_at,
    )


async def get_work(
    work_id: UUID,
    *,
    agent_ids: Collection[int] | None = None,
) -> Work | None:
    query = (
        select(Work)
        .options(selectinload(Work.agent))
        .where(Work.id == work_id)
    )
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    return await get_db().scalar(Work.histo_filter(query))


def _work_summary_query() -> Select[tuple[Work]]:
    return select(Work).options(
        load_only(
            Work.id, Work.revision, Work.label, Work.objective, Work.status, Work.paused,
            Work.effort, Work.forced_route, Work.forced_effort, Work.feedback, Work.last_error,
            Work.cost, Work.attempt_count, Work.agent_id, Work.created_at, Work.updated_at,
            raiseload=True,
        ),
        joinedload(Work.agent).load_only(
            Agent.id, Agent.first_name, Agent.last_name, Agent.code, Agent.agent_driver,
            raiseload=True,
        ),
    )


async def list_candidates(
    *,
    limit: int = 50,
    search: str | None = None,
    agent_ids: Collection[int] | None = None,
) -> list[LabWorkSummary]:
    """Return recent canonical work_items that are not already referenced by the Lab."""

    query = _work_summary_query().where(
        ~exists(select(LabWork.work_id).where(LabWork.work_id == Work.id))
    )
    normalized = (search or "").strip()
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    if normalized:
        pattern = f"%{normalized}%"
        query = query.where(
            or_(
                Work.label.ilike(pattern),
                Work.objective.ilike(pattern),
                sa_cast(Work.id, String).ilike(pattern),
            )
        )
    query = query.order_by(Work.updated_at.desc(), Work.id.desc()).limit(limit)
    rows = (await get_db().scalars(Work.histo_filter(query))).all()
    return [work_summary(work) for work in rows]


async def list_work_items(
    *, agent_ids: Collection[int] | None = None
) -> list[LabWorkReference]:
    """List Lab references enriched with the latest canonical work values."""

    db = get_db()
    work_ids = list((await db.scalars(select(LabWork.work_id))).all())
    if not work_ids:
        return []
    query = (
        _work_summary_query()
        .where(Work.id.in_(work_ids))
    )
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    rows = list((await db.scalars(Work.histo_filter(query))).all())
    work_items = {work.id: work for work in rows}

    def sort_key(work_id: UUID) -> float:
        work = work_items.get(work_id)
        value = (work.updated_at or work.created_at) if work is not None else None
        return value.timestamp() if value is not None else 0.0

    return [
        LabWorkReference(
            work_id=work_id,
            work=work_summary(work_items[work_id]) if work_id in work_items else None,
        )
        for work_id in sorted(work_ids, key=sort_key, reverse=True)
    ]


async def add_work(
    work_id: UUID,
    *,
    agent_ids: Collection[int] | None = None,
) -> LabWorkReference:
    """Idempotently retain only the canonical work UUID."""

    work = await get_work(work_id, agent_ids=agent_ids)
    if work is None:
        raise LookupError(await tr("evaluation_api.errors.work_not_found"))
    db = get_db()
    await db.execute(
        pg_insert(LabWork)
        .values(work_id=work_id)
        .on_conflict_do_nothing(index_elements=[LabWork.work_id])
    )
    await publish()
    return LabWorkReference(work_id=work_id, work=work_summary(work))


async def remove_work(
    work_id: UUID,
    *,
    agent_ids: Collection[int] | None = None,
) -> bool:
    db = get_db()
    if await get_work(work_id, agent_ids=agent_ids) is None:
        return False
    row = await db.get(LabWork, work_id)
    if row is None:
        return False
    await db.delete(row)
    await publish()
    return True


async def is_registered(work_id: UUID) -> bool:
    return await get_db().get(LabWork, work_id) is not None


async def config() -> LabConfig:
    llms = await llm_service.list_llms(capability="chat")
    lab_llm = await llm_service.get_profile_llm(model_usages.LAB)
    decision_llms = await llm_service.list_llms(capability="decision")
    dispatcher_llm = (await llm_service.get_profile_llm(model_usages.DECISION)
                      or await llm_service.get_profile_llm(model_usages.DISPATCHER))
    return LabConfig(
        lab_llm_id=lab_llm.id if lab_llm is not None else None,
        dispatcher_llm_id=dispatcher_llm.id if dispatcher_llm is not None else None,
        decision_llms=[LabLlmOption(id=llm.id, code=llm.code, label=llm.label, model=llm.llm_name)
                       for llm in decision_llms],
        llms=[
            LabLlmOption(
                id=llm.id,
                code=llm.code,
                label=llm.label,
                model=llm.llm_name,
            )
            for llm in llms
        ],
    )
