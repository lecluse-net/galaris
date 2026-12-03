"""Scheduler policy callbacks for the native queue and lease transactions."""

import asyncio
from typing import Any, Literal
from uuid import UUID

from pydantic import AwareDatetime, BaseModel, Field

from core.database import NativePostgresCommand, NativePostgresError, committed_native_write, get_db_session
from core.native_runtime import NativeProcess, RuntimeFeature
from core.params import runtime_settings
from core.user import get_current_user_id

from .budget import admission_message
from .models import TaskStatus

# The queue must not overwrite an expired lease before the recovery writer checks its effects.
_claim_lane = NativePostgresCommand("task-scheduler", RuntimeFeature.TASK_SCHEDULER_OUTCOME, capacity=2)
# A slow policy lookup must not occupy the lanes used to renew active work.
_renew_lane = NativePostgresCommand("task-scheduler", RuntimeFeature.TASK_SCHEDULER)
_REASONS = ("user_capacity", "cycle", "time", "tokens", "cost")

type ClaimedTask = tuple[UUID, TaskStatus, int, int, UUID]


def supported() -> bool:
    return _claim_lane.supported()


def renewal_supported() -> bool:
    return _renew_lane.supported()


def inline_supported() -> bool:
    return _claim_lane.supported(RuntimeFeature.TASK_WORKFLOW_OPERATION)


def start() -> None:
    _claim_lane.start()
    _renew_lane.start()


async def stop() -> None:
    await asyncio.gather(_claim_lane.stop(), _renew_lane.stop())


class FirstTiming(BaseModel):
    label: str
    admission: object = None
    claimed_at: AwareDatetime
    lifecycle: object = None


class Claim(BaseModel):
    task_id: UUID
    phase: TaskStatus
    priority: int
    agent_id: int
    lease: UUID
    first_timing: FirstTiming | None = None

    def as_claim(self) -> ClaimedTask:
        return self.task_id, self.phase, self.priority, self.agent_id, self.lease


class _Reply(BaseModel):
    state: Literal["claimed", "idle", "continue", "renewed", "invalid_workflow"]
    claim: Claim | None = None
    requeue: bool = False
    deferred: bool = False
    blocked_agents: list[int] = Field(default_factory=list[int])
    owned: bool = False


async def _reply(process: NativeProcess) -> _Reply:
    from app.agent import max_parallel_tasks_for_agent
    from app.llm import automatic_budget_blocked

    while True:
        frame = await process.receive("policy", "automatic_budget", "settled", "error", timeout=30)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        if frame["kind"] == "settled":
            return _Reply.model_validate(frame["outcome"])
        # Native locks and budgets do not rely on an ORM write made here. The
        # host contributes its existing Harness and inference policy facades.
        async with get_db_session():
            if frame["kind"] == "policy":
                max_parallel = await max_parallel_tasks_for_agent(int(frame["agent_id"]))
                language = frame.get("language")
                messages = {reason: admission_message(language, reason) for reason in _REASONS}
                answer: dict[str, Any] = {"max_parallel": max_parallel, "messages": messages}
            else:
                blocked = await automatic_budget_blocked(task_id=UUID(str(frame["task_id"])))
                answer = {"allowed": not blocked}
        await process.send(answer)


async def claim(
    worker: str, *, specific: UUID | None = None, priority: int = 0, fast: bool = False,
    fairness: int = 0, interactive_only: bool = False, running: set[UUID] | None = None,
    inline: Literal["interactive", "workflow"] | None = None,
) -> tuple[Claim | None, bool]:
    from . import scheduler

    limits = runtime_settings
    request: dict[str, object] = {
        "operation": "claim", "worker": worker, "actor": get_current_user_id(),
        "seconds": limits.TASK_SCHEDULER_LEASE_SECONDS,
        "specific": str(specific) if specific is not None else None,
        "priority": priority, "fast": fast, "fairness": fairness,
        "interactive_only": interactive_only, "running": sorted(str(task) for task in running or ()),
        "blocked_agents": [],
        "limits": {
            "owner_capacity": limits.TASK_SCHEDULER_MAX_CONCURRENCY_PER_USER,
            "max_tokens": limits.TASK_ROOT_MAX_TOKENS, "max_cost": limits.TASK_ROOT_MAX_COST,
            "max_seconds": limits.TASK_ROOT_MAX_SECONDS, "reserve_tokens": limits.TASK_ROOT_RESERVE_TOKENS,
            "reserve_cost": limits.TASK_ROOT_RESERVE_COST, "share_goal": limits.TASK_BUDGET_SHARE_GOAL,
        },
    }
    if inline is not None:
        request["inline"] = inline
    feature = RuntimeFeature.TASK_WORKFLOW_OPERATION if inline is not None else None
    committed: Claim | None = None

    async def write() -> _Reply:
        nonlocal committed
        result = await _claim_lane.call(request, _reply, feature=feature)
        committed = result.claim
        if result.claim is not None or result.deferred:
            scheduler.notify_native_claim(result.claim, inline=inline is not None)
        return result

    while True:
        try:
            outcome = await committed_native_write(write)
        except asyncio.CancelledError:
            # The scheduler will not launch the action of a claim whose ACK
            # arrived during shutdown. Close that attempt under its own token.
            if (acknowledged := committed) is not None:
                await committed_native_write(lambda: scheduler.return_unstarted_native_claim(acknowledged))
            raise
        if outcome.state == "claimed" and outcome.claim is not None:
            return outcome.claim, False
        if outcome.state == "idle":
            return None, outcome.requeue
        if outcome.state == "invalid_workflow":
            raise ValueError("This Task is not a workflow operation context")
        if outcome.state != "continue":
            raise NativePostgresError("Invalid native Task claim acknowledgement.")
        request["blocked_agents"] = outcome.blocked_agents


async def renew(task: UUID, lease: UUID) -> bool:
    async def write() -> _Reply:
        return await _renew_lane.call({
            "operation": "renew", "task": str(task), "lease": str(lease),
            "seconds": runtime_settings.TASK_SCHEDULER_LEASE_SECONDS,
        }, _reply)

    result = await committed_native_write(write)
    if result.state != "renewed":
        raise NativePostgresError("Invalid native Task renewal acknowledgement.")
    return result.owned
