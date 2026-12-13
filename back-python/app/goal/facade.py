"""Public Goal operations used by other application domains."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime, timedelta
from uuid import UUID

from sqlalchemy import select

from core.database import get_db
from core.params import Params, params_service, prompt_default

from .models import (
    Goal,
    GoalCycle,
    GoalCycleStatus,
    GoalCycleTriggerKind,
    GoalStatus,
    GoalVerdict,
)


def goal_tracking_system_prompt() -> str:
    """Return the packaged Goal judgement default without accessing runtime state."""
    value = prompt_default(Params.AI_GOAL_TRACKING_SYSTEM_PROMPT)
    if not value or not value.strip():
        raise RuntimeError("Missing built-in Goal tracking system prompt.")
    return value


async def resolve_goal_tracking_system_prompt() -> str:
    """Resolve the editable prompt for a new judgement or Lab dataset."""
    value = await params_service.get_or_default(Params.AI_GOAL_TRACKING_SYSTEM_PROMPT)
    return value.strip() if value and value.strip() else goal_tracking_system_prompt()


@dataclass(frozen=True, slots=True)
class GoalOutcomeObservation:
    cycle_id: UUID
    verdict: str
    reason: str
    progress_changed: bool | None
    progress_summary: str
    evidence: tuple[str, ...]
    updated_at: datetime


async def get_goal_outcome_for_work(work_id: UUID) -> GoalOutcomeObservation | None:
    """Expose one terminal Goal judgement without leaking Goal persistence internals."""

    cycle = await get_db().scalar(
        select(GoalCycle).where(
            GoalCycle.work_id == work_id,
            GoalCycle.status == GoalCycleStatus.DECIDED,
        )
    )
    if cycle is None or cycle.verdict is None:
        return None
    return GoalOutcomeObservation(
        cycle_id=cycle.id,
        verdict=cycle.verdict.value,
        reason=cycle.reason or "",
        progress_changed=cycle.progress_changed,
        progress_summary=cycle.progress_summary or "",
        evidence=tuple(cycle.evidence),
        updated_at=cycle.updated_at,
    )


@dataclass(frozen=True)
class ForcedWorkCycle:
    """Opaque locked Goal context for one force-terminated Work."""

    goal: Goal
    cycle: GoalCycle


async def lock_cycle_for_forced_work(work_id: UUID) -> ForcedWorkCycle | None:
    """Lock an unfinished cycle and its Goal before the owning Work is locked.

    Goal judgement normally locks Goal → cycle → Work. Keeping that order here avoids
    deadlocks with a judgement that is finishing while an administrator intervenes.
    """

    db = get_db()
    row = (
        await db.execute(
            select(GoalCycle.id, GoalCycle.goal_id).where(
                GoalCycle.work_id == work_id,
                GoalCycle.verdict.is_(None),
                GoalCycle.status != GoalCycleStatus.DECIDED,
            )
        )
    ).one_or_none()
    if row is None:
        return None

    cycle_id, goal_id = row
    goal = await db.scalar(select(Goal).where(Goal.id == goal_id).with_for_update())
    if goal is None:
        return None
    cycle = await db.scalar(
        select(GoalCycle)
        .where(
            GoalCycle.id == cycle_id,
            GoalCycle.work_id == work_id,
            GoalCycle.verdict.is_(None),
            GoalCycle.status != GoalCycleStatus.DECIDED,
        )
        .with_for_update()
        .execution_options(populate_existing=True)
    )
    if cycle is None:
        return None
    return ForcedWorkCycle(goal=goal, cycle=cycle)


def close_cycle_for_forced_work(
    context: ForcedWorkCycle,
    *,
    work_cost: float,
    finished_at: datetime,
) -> UUID:
    """Close a blocked Goal cycle and preserve future Goal supervision."""

    goal = context.goal
    cycle = context.cycle
    completed_goal = goal.status == GoalStatus.COMPLETED

    cycle.status = GoalCycleStatus.DECIDED
    cycle.verdict = GoalVerdict.STOP if completed_goal else GoalVerdict.CONTINUE
    cycle.reason = (
        "The Goal was already completed when its work item was force-terminated."
        if completed_goal
        else "The cycle was skipped because its work item was force-terminated by a user."
    )
    cycle.progress_changed = False
    cycle.progress_summary = (
        "No progress was inferred from the force-terminated Work."
    )
    cycle.evidence = []
    cycle.continuation_context = None
    cycle.work_finished_at = finished_at
    cycle.work_cost = max(0.0, float(work_cost))
    cycle.judge_finished_at = finished_at
    cycle.error = None
    cycle.clear_lease()

    if not completed_goal:
        if goal.status == GoalStatus.ERROR:
            goal.status = GoalStatus.ACTIVE
            goal.pause_reason = None
        goal.completed_at = None
        goal.last_error = None
        goal.manual_run_requested_at = None
        if cycle.trigger_kind != GoalCycleTriggerKind.RELATIONAL:
            goal.next_cycle_at = (
                finished_at + timedelta(seconds=max(0, goal.cycle_delay_seconds))
                if goal.cycle_delay_seconds is not None
                else None
            )
    return goal.id


async def enqueue_children_for_forced_work(context: ForcedWorkCycle) -> None:
    """Fan out the relational trigger of a force-terminated Goal cycle."""

    from .goal_service import enqueue_child_triggers
    await enqueue_child_triggers(context.cycle)


__all__ = [
    "ForcedWorkCycle",
    "GoalOutcomeObservation",
    "close_cycle_for_forced_work",
    "enqueue_children_for_forced_work",
    "get_goal_outcome_for_work",
    "lock_cycle_for_forced_work",
]


async def refresh_runtime_settings() -> None:
    """Publish the latest committed Goal settings after a native writer's notice."""
    from . import settings_service

    await settings_service.emit_settings(await settings_service.get_settings())


async def resume_referrer_wait(goal_id: UUID, revision: int) -> None:
    """Ignore a delayed native resume if a newer command already superseded it."""
    from . import goal_service, referrer_wait

    goal = await goal_service.get_by_id(goal_id, for_update=True)
    if goal is not None and goal.revision == revision and goal.status == GoalStatus.ACTIVE:
        await referrer_wait.resume_wait_for_goal(goal)
