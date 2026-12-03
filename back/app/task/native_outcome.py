"""Transport for Task settlement and checkpoint policy callbacks."""

from pathlib import Path
from types import SimpleNamespace
from typing import Literal
from uuid import UUID

from pydantic import BaseModel
from sqlalchemy import select

from app.agent import HarnessExecutionError, classify_execution_error
from app.agent.contracts import HarnessFailure, ReasoningDegenerationError
from core import settings, websocket
from core.database import (
    NativePostgresCommand, NativePostgresError, committed_native_write, get_db_session, notify_committed_update,
)
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_supports
from core.params import runtime_settings
from core.user import get_current_user_id
from core.util import get_encryption_service

from . import task_service
from .models import Task, TaskStatus


def _startup(binary: Path) -> dict[str, object]:
    if settings.ENCRYPTION_MASTER_KEY and runtime_supports(binary, RuntimeFeature.HARNESS_CHECKPOINT_POLICY):
        return {"checkpoint_key": get_encryption_service().native_key()}
    return {}


_lane = NativePostgresCommand("task-scheduler", RuntimeFeature.TASK_SCHEDULER_OUTCOME, startup=_startup)
_CHECKPOINT = "_agent_run_checkpoint"


def start() -> None:
    _lane.start()


async def stop() -> None:
    await _lane.stop()


def supported() -> bool:
    return _lane.supported()


def workflow_supported() -> bool:
    return _lane.supported(RuntimeFeature.TASK_WORKFLOW_OPERATION)


class Closed(BaseModel):
    task_id: UUID
    fields: tuple[str, ...]
    terminal: bool
    publish: bool
    wake: bool
    retry_delay: float | None = None


class _Response(BaseModel):
    closed: Closed | None = None
    cursor: UUID | None = None
    problem: Literal["missing_workflow", "invalid_workflow", "invalid_phase"] | None = None
    phase: TaskStatus | None = None


def _failure(exc: BaseException) -> dict[str, object]:
    return {
        "error": f"{type(exc).__name__}: {exc}".strip()[:4000],
        "detail": classify_execution_error(exc).model_dump(mode="json"),
        "harness": isinstance(exc, HarnessExecutionError),
        "degeneration": isinstance(exc, ReasoningDegenerationError),
    }


def _policy() -> dict[str, object]:
    limits = runtime_settings
    return {
        "max_attempts": limits.TASK_ACTION_MAX_ATTEMPTS, "base": limits.TASK_ACTION_RETRY_BASE_SECONDS,
        "network_max_attempts": limits.TASK_NETWORK_MAX_ATTEMPTS, "network_base": limits.TASK_NETWORK_RETRY_BASE_SECONDS,
        "network_cap": limits.TASK_NETWORK_RETRY_MAX_SECONDS,
    }


async def _reply(process: NativeProcess) -> _Response:
    from .scheduler import scheduler_message

    while True:
        frame = await process.receive(
            "checkpoint_policy", "scheduler_message", "failure_from_outcome", "settled", "error", timeout=30,
        )
        kind = frame["kind"]
        if kind == "error":
            raise NativePostgresError(str(frame["message"]))
        if kind == "settled":
            outcome = frame["outcome"]
            if outcome["state"] != "closing":
                raise NativePostgresError("Invalid native Task settlement acknowledgement.")
            return _Response.model_validate(outcome)
        if kind == "checkpoint_policy":
            from app.agent import has_resumable_run_checkpoint

            # Rust already owns the row lock. Read the committed checkpoint
            # without a conflicting lock and apply only the driver's policy.
            async with get_db_session() as db:
                task_id = UUID(str(frame["task_id"]))
                checkpoint = await db.scalar(select(Task.data[_CHECKPOINT]).where(Task.id == task_id))
            await process.send({"resumable": has_resumable_run_checkpoint(SimpleNamespace(data={_CHECKPOINT: checkpoint}))})
        elif kind == "scheduler_message":
            message = scheduler_message(frame.get("language"), str(frame["key"]), **frame["values"])
            await process.send({"message": message})
        else:
            error = (
                HarnessExecutionError(HarnessFailure.model_validate(frame["failure"])) if frame.get("failure") is not None
                else RuntimeError(frame.get("feedback") or scheduler_message(frame.get("language"), "action_failed"))
            )
            await process.send(_failure(error))


async def _transition(request: dict[str, object], *, feature: RuntimeFeature | None = None) -> _Response:
    from . import scheduler

    async def write() -> _Response:
        response = await _lane.call({
            **request, "actor": get_current_user_id(), "policy": _policy(),
        }, _reply, feature=feature)
        if (closed := response.closed) is not None:
            notify_committed_update(Task, closed.fields)
            if closed.retry_delay is not None:
                scheduler.wake(closed.task_id, delay=closed.retry_delay)
            elif closed.wake:
                scheduler.wake(closed.task_id)
        return response

    response = await committed_native_write(write)
    if (closed := response.closed) is not None:
        if closed.publish and websocket.has_event_interest("task", "update"):
            async with get_db_session() as db:
                task = await db.get(Task, closed.task_id)
                if task is not None:
                    await task_service.publish_updated(task)
        if closed.terminal:
            await scheduler.resume_after_terminal_failure(closed.task_id)
    return response


async def complete(task: UUID, phase: TaskStatus, lease: UUID) -> None:
    await _transition({"operation": "settle", "action": "complete", "task": str(task),
                       "phase": phase.value, "lease": str(lease)})


async def fail(task: UUID, phase: TaskStatus, lease: UUID, error: BaseException) -> None:
    await _transition({"operation": "settle", "action": "fail", "task": str(task),
                       "phase": phase.value, "lease": str(lease), "failure": _failure(error)})


async def cancel(task: UUID, lease: UUID) -> None:
    await _transition({"operation": "settle", "action": "cancel", "task": str(task), "lease": str(lease)})


async def finish_inline(task: UUID, lease: UUID, error: str | None, cancelled: bool) -> None:
    await _transition({"operation": "settle", "action": "inline", "task": str(task),
                       "lease": str(lease), "error": error, "cancelled": cancelled})


async def workflow(task: UUID, *, result: dict[str, object] | None = None, error: str | None = None) -> None:
    from .workflow import InvalidTaskTransition, TaskEvent

    suspend = result is None
    outcome = await _transition({
        "operation": "workflow", "task": str(task), "action": "suspend" if suspend else "complete",
        "result": result, "error": error or None,
    }, feature=RuntimeFeature.TASK_WORKFLOW_OPERATION)
    if outcome.problem == "missing_workflow" and not suspend:
        raise LookupError("Workflow operation Task not found")
    if outcome.problem in ("missing_workflow", "invalid_workflow"):
        raise ValueError("This Task is not a workflow operation context")
    if outcome.problem == "invalid_phase" and outcome.phase is not None:
        raise InvalidTaskTransition(outcome.phase, TaskEvent.INTERRUPT_EXECUTION if suspend else
                                    TaskEvent.EXECUTION_FAILED if error else TaskEvent.EXECUTION_SUCCEEDED)


async def recover() -> None:
    failure = _failure(TimeoutError("Scheduler lease expired before the action completed."))
    after: UUID | None = None
    while True:
        response = await _transition({"operation": "recover", "after": str(after) if after is not None else None,
                                      "failure": failure})
        if response.cursor is None:
            return
        after = response.cursor
