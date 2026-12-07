"""A causal Work tree is costed from physical calls, never summed parent rollups."""

from typing import Literal
from collections.abc import Collection
from uuid import UUID

from pydantic import BaseModel
from sqlalchemy import or_, select

from core.database import get_db
from app.llm.facade import CostSummary, costs_by_purpose, summarize_costs, work_cost_evidence
from .models import Work


class WorkCostReport(BaseModel):
    scope: Literal["recorded_calls"] = "recorded_calls"
    work_uri: str
    work_items: int
    work_items_without_calls: int
    restricted: bool
    summary: CostSummary
    by_purpose: dict[str, CostSummary]
    # Work SUCCESS is orchestration state, not an independent business verifier.
    verified_success: bool | None = None
    cost_per_success: float | None = None


async def cost_report(work_id: UUID, agent_ids: Collection[int] | None) -> WorkCostReport:
    lineage = select(Work.id).where(Work.id == work_id).cte("cost_lineage", recursive=True)
    lineage = lineage.union(select(Work.id).join(lineage, or_(
        Work.parent_id == lineage.c.id, Work.source_work_id == lineage.c.id)))
    rows = (await get_db().execute(select(Work.id, Work.agent_id)
        .where(Work.id.in_(select(lineage.c.id)))
        .execution_options(include_historized=True))).all()
    allowed = tuple(identity for identity, agent in rows if agent_ids is None or agent in agent_ids)
    evidence = await work_cost_evidence(allowed)
    calls = [call for group in evidence.values() for call in group]
    return WorkCostReport(work_uri=f"galaris://work/{work_id}", work_items=len(allowed),
        work_items_without_calls=sum(not evidence.get(identity) for identity in allowed),
        restricted=len(rows) != len(allowed), summary=summarize_costs(calls),
        by_purpose=costs_by_purpose(calls))
