"""Public, bounded observations for post-terminal Work analysis."""

from __future__ import annotations

from datetime import datetime
from dataclasses import dataclass

from uuid import UUID

from pydantic import BaseModel, Field
from sqlalchemy import func, or_, select
from sqlalchemy.orm import selectinload

from app.agent import objective_blocker
from core.database import get_db

from .conversation import ConversationFollowup, get_conversation_followup
from .models import Work, WorkAttempt, WorkStatus


class WorkAttemptObservation(BaseModel):
    reference: str
    attempt_number: int = Field(ge=1)
    phase: str
    status: str
    retryable: bool = False
    error: str = ""
    duration_seconds: float | None = Field(default=None, ge=0.0)


class WorkToolObservation(BaseModel):
    reference: str
    name: str
    success: bool
    result: str = ""
    duration_seconds: float = Field(default=0.0, ge=0.0)


class WorkChildObservation(BaseModel):
    reference: str
    work_id: UUID
    label: str
    status: str
    result: str = ""
    error: str = ""


class WorkOutcomeObservation(BaseModel):
    work_id: UUID
    owner_agent_id: int | None
    label: str
    objective: str = ""
    status: str
    objective_blocker: str | None = None
    result: str = ""
    error: str = ""
    effort: str
    driver_code: str = ""
    model_code: str = ""
    route: str = ""
    created_at: datetime
    work_data: dict[str, object] = Field(default_factory=dict)
    attempts: list[WorkAttemptObservation] = Field(
        default_factory=lambda: list[WorkAttemptObservation]()
    )
    tools: list[WorkToolObservation] = Field(
        default_factory=lambda: list[WorkToolObservation]()
    )
    children: list[WorkChildObservation] = Field(
        default_factory=lambda: list[WorkChildObservation]()
    )
    followup: ConversationFollowup | None = None


@dataclass(frozen=True, slots=True)
class RetrospectiveSourceWork:
    id: UUID
    status: str


async def list_retrospective_source_work_items(
    agent_id: int, retrospective_goal_id: UUID, start: datetime, end: datetime, *,
    limit: int, source_id: UUID | None = None,
) -> list[RetrospectiveSourceWork]:
    """Select privately owned, terminal work that finished in the review window."""
    last_attempt = (
        select(func.max(WorkAttempt.finished_at)).where(WorkAttempt.work_id == Work.id)
        .correlate(Work).scalar_subquery()
    )
    finished_at = func.coalesce(last_attempt, Work.updated_at, Work.created_at)
    query = select(Work.id, Work.status).where(
        Work.agent_id == agent_id, Work.deleted_at.is_(None),
        or_(Work.goal_id.is_(None), Work.goal_id != retrospective_goal_id),
        Work.status.in_((WorkStatus.SUCCESS, WorkStatus.ERROR)), Work.lease_token.is_(None),
        finished_at >= start, finished_at < end,
    )
    if source_id is not None:
        query = query.where(Work.id == source_id)
    rows = await get_db().execute(query.order_by(finished_at.desc(), Work.id).limit(limit))
    return [RetrospectiveSourceWork(identity, status.value) for identity, status in rows]


async def is_executing_work(work_id: UUID, agent_id: int) -> bool:
    return (await get_db().scalar(select(Work.id).where(
        Work.id == work_id, Work.agent_id == agent_id,
        Work.status == WorkStatus.EXEC, Work.paused.is_(False), Work.cancel_requested.is_(False),
        Work.deleted_at.is_(None),
    ))) is not None


def _duration(attempt: WorkAttempt) -> float | None:
    if attempt.finished_at is None:
        return None
    return max(0.0, (attempt.finished_at - attempt.started_at).total_seconds())


async def get_work_outcome_observation(work_id: UUID) -> WorkOutcomeObservation | None:
    """Return only observable Work data; prompts and private reasoning are excluded."""

    work = await get_db().scalar(
        select(Work)
        .options(selectinload(Work.attempts), selectinload(Work.children))
        .where(Work.id == work_id)
    )
    if work is None:
        return None
    execution = work.get_execution_result()
    dispatch = work.get_dispatch_result()
    tools: list[WorkToolObservation] = []
    if execution is not None:
        for index, message in enumerate(execution.messages):
            name = str(message.tool_name or "").strip()
            if message.type != "tool" or not name or name in {
                "approval",
                "budget_guard",
                "load_capability",
                "messenger_reply",
                "thinking",
                "reply",
                "final_result",
            }:
                continue
            tools.append(
                WorkToolObservation(
                    reference=f"tool:{index}:{name}",
                    name=name,
                    success=message.success,
                    result=message.content,
                    duration_seconds=max(0.0, message.execution_time),
                )
            )
    attempts = [
        WorkAttemptObservation(
            reference=f"attempt:{attempt.id}",
            attempt_number=attempt.attempt_number,
            phase=attempt.phase,
            status=attempt.status,
            retryable=attempt.retryable,
            error=attempt.error or "",
            duration_seconds=_duration(attempt),
        )
        for attempt in sorted(work.attempts, key=lambda item: item.attempt_number)
    ]
    children: list[WorkChildObservation] = []
    for child in sorted(work.children, key=lambda item: (item.created_at, item.id)):
        child_execution = child.get_execution_result()
        children.append(
            WorkChildObservation(
                reference=f"galaris://work/{child.id}",
                work_id=child.id,
                label=child.label,
                status=child.status.value,
                result=child_execution.result if child_execution is not None else "",
                error=child.last_error or "",
            )
        )
    route = dispatch.decision.route if dispatch is not None else ""
    driver_code = dispatch.driver_code if dispatch is not None else ""
    model_code = (
        str(execution.metadata.get("model_code") or "")
        if execution is not None
        else ""
    )
    data = work.data if isinstance(work.data, dict) else {}
    allowed_data: dict[str, object] = {
        key: value
        for key, value in data.items()
        if key in {"action_guard_retried", "language", "plan_step"}
        and isinstance(value, (str, int, float, bool))
    }
    return WorkOutcomeObservation(
        work_id=work.id,
        owner_agent_id=work.agent_id,
        label=work.label,
        objective=work.objective or "",
        status=work.status.value,
        objective_blocker=objective_blocker(data) if work.status == WorkStatus.SUCCESS else None,
        result=execution.result if execution is not None else "",
        error=work.last_error or "",
        effort=work.effort,
        driver_code=driver_code,
        model_code=model_code,
        route=str(route),
        created_at=work.created_at,
        work_data=allowed_data,
        attempts=attempts,
        tools=tools,
        children=children,
        followup=await get_conversation_followup(work),
    )


__all__ = [
    "WorkAttemptObservation",
    "WorkChildObservation",
    "WorkOutcomeObservation",
    "WorkToolObservation",
    "get_work_outcome_observation",
]
