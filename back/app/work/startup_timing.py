"""Observed initial admission timings, independent from scheduling decisions."""

from __future__ import annotations

from collections.abc import Sequence
from datetime import datetime, timezone
from uuid import UUID
from typing import Literal

from pydantic import AwareDatetime, BaseModel, Field, ValidationError
from sqlalchemy import select

from core.database import get_db
from app.llm.facade import LLMExecutionTiming, LLMProcessingTiming, execution_timing, work_processing_timings
from .models import Work, WorkAttempt
from .timing_events import parse_lifecycle, phase_totals, timing_totals

STARTUP_TIMING_DATA_KEY = "_startup_timing"
CLAIMED_AT_DATA_KEY = "claimed_at"


class WorkAdmissionTiming(BaseModel):
    preparation_started_at: AwareDatetime | None = None
    preparation_finished_at: AwareDatetime | None = None
    enqueued_at: AwareDatetime | None = None


class WorkStartupTiming(WorkAdmissionTiming):
    work_id: UUID
    label: str
    first_claimed_at: AwareDatetime | None = None
    preparation_seconds: float | None = None
    preparation_source: Literal["observed", "llm_calls"] = "observed"
    preparation_to_first_call_seconds: float | None = None
    admission_seconds: float | None = None
    queue_wait_upper_bound_seconds: float | None = None
    claimed_to_output_seconds: float | None = None
    enqueued_to_output_seconds: float | None = None
    execution_timing: LLMExecutionTiming = Field(default_factory=LLMExecutionTiming)
    processing_intervals: list[LLMProcessingTiming] = Field(default_factory=list[LLMProcessingTiming])
    lifecycle_seconds: dict[str, float] = Field(default_factory=dict[str, float])
    lifecycle_observed_since: AwareDatetime | None = None
    phase_seconds: dict[str, dict[str, float]] = Field(default_factory=dict[str, dict[str, float]])


def elapsed_seconds(start: datetime | None, end: datetime | None) -> float | None:
    """Missing evidence or a reversed clock is unknown, never zero waiting."""
    if start is None or end is None:
        return None
    elapsed = (end - start).total_seconds()
    return elapsed if elapsed >= 0 else None


def startup_timing(
    work_id: UUID, label: str, admission: object, claimed_at: object,
    lifecycle: object = None,
) -> WorkStartupTiming:
    try:
        recorded = WorkAdmissionTiming.model_validate(admission)
    except ValidationError:
        recorded = WorkAdmissionTiming()
    observed = parse_lifecycle(lifecycle)
    if recorded.enqueued_at is None and observed is not None:
        recorded.enqueued_at = observed.enqueued_at
    try:
        result = WorkStartupTiming.model_validate({
            "work_id": work_id, "label": label, **recorded.model_dump(),
            "first_claimed_at": claimed_at,
        })
    except ValidationError:
        result = WorkStartupTiming(work_id=work_id, label=label, **recorded.model_dump())
    result.preparation_seconds = elapsed_seconds(result.preparation_started_at, result.preparation_finished_at)
    result.admission_seconds = elapsed_seconds(result.preparation_finished_at, result.enqueued_at)
    result.queue_wait_upper_bound_seconds = elapsed_seconds(result.enqueued_at, result.first_claimed_at)
    return result


async def work_startup_timings(
    work_ids: Sequence[UUID], *, agent_id: int | None = None,
) -> list[WorkStartupTiming]:
    """Project already-authorized WorkItems, including historical unknown measurements.

    The enqueue timestamp precedes the INSERT/commit. Its distance to the first
    claim includes persistence and any pause before that claim, so it is an upper
    bound on scheduler waiting. Neither created_at nor updated_at is a substitute.
    Only attempt 1 counts: retries and later phases cannot rewrite initial timing.
    """
    if not work_ids:
        return []
    query = (
        select(
            Work.id, Work.label, Work.data[STARTUP_TIMING_DATA_KEY],
            WorkAttempt.data[CLAIMED_AT_DATA_KEY], Work.lifecycle_timing,
        )
        .outerjoin(WorkAttempt, (WorkAttempt.work_id == Work.id) & (WorkAttempt.attempt_number == 1))
        .where(Work.id.in_(work_ids))
        .order_by(Work.created_at, Work.id)
    )
    # A conversation link survives reassignment of a work item. Its existence alone
    # must not expose that Work's current label outside the round's agent scope.
    if agent_id is not None:
        query = query.where(Work.agent_id == agent_id)
    rows = (await get_db().execute(query)).all()
    intervals = await work_processing_timings(tuple(row[0] for row in rows)) if rows else {}
    result: list[WorkStartupTiming] = []
    for work_id, label, admission, claimed_at, lifecycle in rows:
        timing = startup_timing(work_id, label, admission, claimed_at, lifecycle)
        timing.processing_intervals = intervals.get(work_id, [])
        preparation = [item for item in timing.processing_intervals
                       if item.purpose == "conversation.work_objective"]
        execution = [item for item in timing.processing_intervals
                     if item.purpose != "conversation.work_objective"]
        timing.execution_timing = execution_timing(execution)
        timing.claimed_to_output_seconds = elapsed_seconds(timing.first_claimed_at, timing.execution_timing.first_output_at)
        timing.enqueued_to_output_seconds = elapsed_seconds(timing.enqueued_at, timing.execution_timing.first_output_at)
        if timing.preparation_started_at is None and preparation:
            timing.preparation_started_at = preparation[0].started_at
            timing.preparation_source = "llm_calls"
            if all(item.completed_at is not None for item in preparation):
                timing.preparation_finished_at = max(item.completed_at for item in preparation if item.completed_at is not None)
                timing.preparation_seconds = elapsed_seconds(timing.preparation_started_at, timing.preparation_finished_at)
                if execution:
                    timing.preparation_to_first_call_seconds = elapsed_seconds(
                        timing.preparation_finished_at, execution[0].started_at)
        recorded = parse_lifecycle(lifecycle)
        if recorded is not None:
            now = datetime.now(timezone.utc)
            timing.lifecycle_seconds = timing_totals(recorded.model_dump(), now)
            timing.lifecycle_observed_since = recorded.observed_since
            timing.phase_seconds = phase_totals(recorded, now)
        result.append(timing)
    return result
