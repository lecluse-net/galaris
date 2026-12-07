"""Database aggregations backing the monthly operational dashboard."""

from __future__ import annotations

from collections.abc import Collection
from datetime import datetime

from sqlalchemy import Date, cast, func, select

from app.agent.models import Agent
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.work.models import Work, WorkStatus
from core.database import get_db
from core.util import local_timezone_name, month_bounds

from .schemas import AgentUsage, DailyLlmUsage, DashboardResponse, DashboardTotals


_call_table = LLMCall.__table__


def _previous_month(
    month: str,
    *,
    timezone_name: str,
) -> tuple[str, datetime, datetime]:
    year, month_number = (int(part) for part in month.split("-"))
    if month_number == 1:
        previous_month = f"{year - 1:04d}-12"
    else:
        previous_month = f"{year:04d}-{month_number - 1:02d}"
    return month_bounds(
        previous_month,
        timezone_name=timezone_name,
    )


async def _totals(
    previous_start: datetime,
    start: datetime,
    end: datetime,
    *,
    agent_ids: Collection[int] | None = None,
) -> tuple[DashboardTotals, DashboardTotals]:
    """Aggregate both adjacent months in one pass per source table."""
    db = get_db()
    work_period = (Work.created_at >= start).label("current_month")
    work_query = (
        select(
            work_period,
            func.count(Work.id).label("work_items"),
            func.count(Work.id).filter(Work.status == WorkStatus.SUCCESS,
                                       Work.data["objective_blocker"].as_string().is_(None)).label("successes"),
            func.count(Work.id).filter(Work.status == WorkStatus.ERROR,
                                       Work.data.contains({"plan_skipped": True}).is_not(True)).label("errors"),
        )
        .where(Work.created_at >= previous_start, Work.created_at < end)
        .group_by(work_period)
    )
    if agent_ids is not None:
        work_query = work_query.where(Work.agent_id.in_(agent_ids))
    work_result = await db.execute(work_query)
    work_rows = {row.current_month: row for row in work_result}

    call_agent_id = func.coalesce(_call_table.c.agent_id, Work.agent_id)
    call_period = (_call_table.c.started_at >= start).label("current_month")
    llm_query = (
        select(
            call_period,
            func.count(_call_table.c.id).label("calls"),
            func.count(_call_table.c.id).filter(
                (_call_table.c.status == "error") | _call_table.c.error.is_not(None)
            ).label("errors"),
            func.coalesce(func.sum(_call_table.c.total_tokens), 0).label("tokens"),
            func.coalesce(
                func.sum(_call_table.c.cost),
                0.0,
            ).label("cost"),
            func.coalesce(func.sum(_call_table.c.inference_cost), 0.0).label("inference_cost"),
            func.coalesce(
                func.avg(_call_table.c.duration).filter(_call_table.c.status != "running"),
                0.0,
            ).label("duration"),
        )
        .select_from(_call_table)
        .where(_call_table.c.started_at >= previous_start, _call_table.c.started_at < end)
        .group_by(call_period)
    )
    if agent_ids is not None:
        llm_query = llm_query.outerjoin(Work, Work.id == _call_table.c.work_id).where(
            call_agent_id.in_(agent_ids)
        )
    llm_result = await db.execute(llm_query)
    call_rows = {row.current_month: row for row in llm_result}
    totals: list[DashboardTotals] = []
    for current in (True, False):
        work_items = work_rows.get(current)
        calls = call_rows.get(current)
        work_count = int(work_items.work_items) if work_items else 0
        successful_count = int(work_items.successes) if work_items else 0
        work_error_count = int(work_items.errors) if work_items else 0
        call_count = int(calls.calls) if calls else 0
        llm_error_count = int(calls.errors) if calls else 0
        totals.append(
            DashboardTotals(
                work_items=work_count,
                successful_work_items=successful_count,
                work_errors=work_error_count,
                llm_calls=call_count,
                llm_errors=llm_error_count,
                incidents=work_error_count + llm_error_count,
                tokens=int(calls.tokens) if calls else 0,
                cost=float(calls.cost) if calls else 0.0,
                inference_cost=float(calls.inference_cost) if calls else 0.0,
                average_llm_duration=float(calls.duration) if calls else 0.0,
                work_success_rate=(successful_count / work_count * 100.0) if work_count else 0.0,
                llm_success_rate=((call_count - llm_error_count) / call_count * 100.0)
                if call_count else 0.0,
            )
        )
    return totals[0], totals[1]


async def _daily_usage(
    start: datetime,
    end: datetime,
    *,
    timezone_name: str,
    agent_ids: Collection[int] | None = None,
) -> list[DailyLlmUsage]:
    db = get_db()
    day = cast(func.timezone(timezone_name, _call_table.c.started_at), Date).label("usage_day")
    label = func.coalesce(
        func.nullif(LLM.label, ""),
        func.nullif(_call_table.c.effective_model, ""),
        func.nullif(_call_table.c.requested_model, ""),
        "Unknown model",
    ).label("llm_label")
    provider = func.coalesce(
        func.nullif(LLMProvider.name, ""),
        func.nullif(_call_table.c.provider_name, ""),
        "",
    ).label("provider_name")
    query = (
        select(
            day,
            _call_table.c.llm_id,
            label,
            provider,
            func.count(_call_table.c.id).label("calls"),
            func.count(_call_table.c.id)
            .filter((_call_table.c.status == "error") | _call_table.c.error.is_not(None))
            .label("errors"),
            func.coalesce(func.sum(_call_table.c.input_tokens), 0).label("input_tokens"),
            func.coalesce(func.sum(_call_table.c.output_tokens), 0).label("output_tokens"),
            func.coalesce(func.sum(_call_table.c.total_tokens), 0).label("tokens"),
            func.coalesce(
                func.sum(_call_table.c.cost),
                0.0,
            ).label("cost"),
            func.coalesce(func.sum(_call_table.c.inference_cost), 0.0).label(
                "inference_cost"
            ),
        )
        .select_from(_call_table)
        .outerjoin(LLM, LLM.id == _call_table.c.llm_id)
        .outerjoin(LLMProvider, LLMProvider.id == LLM.llm_provider_id)
        .where(_call_table.c.started_at >= start, _call_table.c.started_at < end)
        .group_by(day, _call_table.c.llm_id, label, provider)
        .order_by(day, label)
    )
    if agent_ids is not None:
        query = query.outerjoin(Work, Work.id == _call_table.c.work_id).where(
            func.coalesce(_call_table.c.agent_id, Work.agent_id).in_(agent_ids)
        )
    result = await db.execute(query)

    points: list[DailyLlmUsage] = []
    for row in result:
        llm_label = str(row.llm_label)
        provider_name = str(row.provider_name or "")
        llm_key = (
            f"llm:{row.llm_id}"
            if row.llm_id is not None
            else f"model:{provider_name}:{llm_label}"
        )
        points.append(
            DailyLlmUsage(
                date=row.usage_day,
                llm_key=llm_key,
                llm_label=llm_label,
                provider_name=provider_name,
                calls=int(row.calls or 0),
                errors=int(row.errors or 0),
                input_tokens=int(row.input_tokens or 0),
                output_tokens=int(row.output_tokens or 0),
                tokens=int(row.tokens or 0),
                cost=float(row.cost or 0.0),
                inference_cost=float(row.inference_cost or 0.0),
            )
        )
    return points


async def _agent_usage(
    start: datetime,
    end: datetime,
    *,
    agent_ids: Collection[int] | None = None,
) -> list[AgentUsage]:
    db = get_db()
    work_stats = (
        select(
            Work.agent_id.label("agent_id"),
            func.count(Work.id).label("work_items"),
            func.count(Work.id)
            .filter(Work.status == WorkStatus.SUCCESS, Work.data["objective_blocker"].as_string().is_(None))
            .label("successful_work_items"),
            func.count(Work.id).filter(Work.status == WorkStatus.ERROR,
                                       Work.data.contains({"plan_skipped": True}).is_not(True)).label("work_errors"),
        )
        .where(
            Work.agent_id.is_not(None),
            Work.created_at >= start,
            Work.created_at < end,
        )
        .group_by(Work.agent_id)
    )
    if agent_ids is not None:
        work_stats = work_stats.where(Work.agent_id.in_(agent_ids))
    work_stats = work_stats.subquery()

    call_agent_id = func.coalesce(_call_table.c.agent_id, Work.agent_id).label("agent_id")
    call_stats = (
        select(
            call_agent_id,
            func.count(_call_table.c.id).label("llm_calls"),
            func.count(_call_table.c.id)
            .filter((_call_table.c.status == "error") | _call_table.c.error.is_not(None))
            .label("llm_errors"),
            func.coalesce(func.sum(_call_table.c.total_tokens), 0).label("tokens"),
            func.coalesce(
                func.sum(_call_table.c.cost),
                0.0,
            ).label("cost"),
            func.coalesce(
                func.avg(_call_table.c.duration).filter(_call_table.c.status != "running"),
                0.0,
            ).label("average_llm_duration"),
        )
        .select_from(_call_table)
        .outerjoin(Work, Work.id == _call_table.c.work_id)
        .where(
            call_agent_id.is_not(None),
            _call_table.c.started_at >= start,
            _call_table.c.started_at < end,
        )
        .group_by(call_agent_id)
    )
    if agent_ids is not None:
        call_stats = call_stats.where(call_agent_id.in_(agent_ids))
    call_stats = call_stats.subquery()

    query = (
        select(
            Agent.id,
            Agent.first_name,
            Agent.last_name,
            Agent.job_title,
            Agent.avatar.is_not(None).label("has_avatar"),
            func.coalesce(work_stats.c.work_items, 0).label("work_items"),
            func.coalesce(work_stats.c.successful_work_items, 0).label("successful_work_items"),
            func.coalesce(work_stats.c.work_errors, 0).label("work_errors"),
            func.coalesce(call_stats.c.llm_calls, 0).label("llm_calls"),
            func.coalesce(call_stats.c.llm_errors, 0).label("llm_errors"),
            func.coalesce(call_stats.c.tokens, 0).label("tokens"),
            func.coalesce(call_stats.c.cost, 0.0).label("cost"),
            func.coalesce(call_stats.c.average_llm_duration, 0.0).label(
                "average_llm_duration"
            ),
        )
        .outerjoin(work_stats, work_stats.c.agent_id == Agent.id)
        .outerjoin(call_stats, call_stats.c.agent_id == Agent.id)
        .order_by(
            func.coalesce(work_stats.c.work_items, 0).desc(),
            func.coalesce(call_stats.c.llm_calls, 0).desc(),
            Agent.first_name,
            Agent.last_name,
        )
    )
    if agent_ids is not None:
        query = query.where(Agent.id.in_(agent_ids))
    result = await db.execute(query)

    agents: list[AgentUsage] = []
    for row in result:
        work_items = int(row.work_items or 0)
        successful_work_items = int(row.successful_work_items or 0)
        work_errors = int(row.work_errors or 0)
        llm_errors = int(row.llm_errors or 0)
        agents.append(
            AgentUsage(
                agent_id=row.id,
                agent_name=f"{row.first_name} {row.last_name}".strip(),
                job_title=row.job_title,
                has_avatar=bool(row.has_avatar),
                work_items=work_items,
                successful_work_items=successful_work_items,
                work_errors=work_errors,
                llm_calls=int(row.llm_calls or 0),
                llm_errors=llm_errors,
                incidents=work_errors + llm_errors,
                tokens=int(row.tokens or 0),
                cost=float(row.cost or 0.0),
                average_llm_duration=float(row.average_llm_duration or 0.0),
                work_success_rate=(successful_work_items / work_items * 100.0) if work_items else 0.0,
            )
        )
    return agents


async def _available_months(
    selected_month: str,
    *,
    timezone_name: str,
    agent_ids: Collection[int] | None = None,
) -> list[str]:
    db = get_db()
    work_month = cast(
        func.date_trunc("month", func.timezone(timezone_name, Work.created_at)),
        Date,
    ).label("month")
    work_month_query = select(work_month)
    if agent_ids is not None:
        work_month_query = work_month_query.where(Work.agent_id.in_(agent_ids))
    call_month = cast(
        func.date_trunc("month", func.timezone(timezone_name, _call_table.c.started_at)),
        Date,
    ).label("month")
    call_month_query = (
        select(call_month)
        .select_from(_call_table)
    )
    if agent_ids is not None:
        call_month_query = call_month_query.outerjoin(Work, Work.id == _call_table.c.work_id).where(
            func.coalesce(_call_table.c.agent_id, Work.agent_id).in_(agent_ids)
        )
    month_rows = await db.execute(work_month_query.union(call_month_query))
    months = {
        f"{value.year:04d}-{value.month:02d}"
        for value in month_rows.scalars()
    }
    months.add(selected_month)
    current_month, _, _ = month_bounds(None, timezone_name=timezone_name)
    months.add(current_month)
    return sorted(months, reverse=True)


async def get_dashboard(
    month: str | None = None,
    *,
    agent_ids: Collection[int] | None = None,
) -> DashboardResponse:
    """Build the complete monthly dashboard response."""

    timezone_name = local_timezone_name()
    normalized, start, end = month_bounds(month, timezone_name=timezone_name)
    _, previous_start, _ = _previous_month(
        normalized,
        timezone_name=timezone_name,
    )
    totals, previous_totals = await _totals(
        previous_start,
        start,
        end,
        agent_ids=agent_ids,
    )
    daily_usage = await _daily_usage(
        start,
        end,
        timezone_name=timezone_name,
        agent_ids=agent_ids,
    )
    agents = await _agent_usage(start, end, agent_ids=agent_ids)
    available_months = await _available_months(
        normalized,
        timezone_name=timezone_name,
        agent_ids=agent_ids,
    )
    return DashboardResponse(
        month=normalized,
        available_months=available_months,
        totals=totals,
        previous_totals=previous_totals,
        daily_usage=daily_usage,
        agents=agents,
    )
