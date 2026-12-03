"""Transport for Task-owned controls on committed trees and leases."""

from typing import Any, Literal, cast
from uuid import UUID

from pydantic import BaseModel, Field
from sqlalchemy import select

from app.agent import AgentManagementScope
from core import websocket
from core.database import (
    NativePostgresCommand, NativePostgresError, committed_native_write, get_db, get_db_session, notify_committed_update,
)
from core.i18n import render_prompt, tr
from core.native_runtime import NativeProcess, RuntimeFeature
from core.user import get_current_user_id

from .models import Task, TaskStatus
from .schemas import Task as TaskSchema

_lane = NativePostgresCommand("task-scheduler", RuntimeFeature.TASK_TREE_CONTROL, capacity=2)
type TreeIntent = Literal["pause", "resume", "continue"]
type TreeState = Literal["applied", "not_found", "resumed", "terminal", "unchanged", "retried"]
type RetryProblem = Literal[
    "revision", "action_running", "terminal_required", "delivery_identity", "delivery_unavailable",
    "delivery_contract", "invalid_plan", "invalid_checkpoint",
]
_CHECKPOINT = "_agent_run_checkpoint"


class _Owner(BaseModel):
    task: UUID
    lease: UUID


class _Control(BaseModel):
    state: TreeState | Literal["retry_conflict"]
    changed: list[UUID] = Field(default_factory=list[UUID])
    stops: list[_Owner] = Field(default_factory=list[_Owner])
    problem: RetryProblem | None = None
    phase: TaskStatus | None = None
    current: int | None = None


def supported() -> bool:
    return _lane.supported()


def retry_supported() -> bool:
    return _lane.supported(RuntimeFeature.TASK_MANUAL_RETRY)


def start() -> None:
    _lane.start()


async def stop() -> None:
    await _lane.stop()


async def _reply(process: NativeProcess) -> _Control:
    while True:
        frame = await process.receive("settled", "retry_checkpoint", "error", timeout=30)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        if frame["kind"] == "settled":
            return _Control.model_validate(frame["outcome"])
        await process.send(await _prepare_checkpoint(UUID(str(frame["task_id"]))))


async def _prepare_checkpoint(task_id: UUID) -> dict[str, object]:
    from app.agent import HarnessCheckpointError, prepare_run_retry

    # Rust owns and locks this row. Only the driver understands the opaque
    # envelope, and only its decision or changed fields need to cross the pipe.
    async with get_db_session() as reader:
        raw: object = await reader.scalar(select(Task.data[_CHECKPOINT]).where(Task.id == task_id))
    if not isinstance(raw, dict):
        return {"decision": "invalid"}
    checkpoint = cast(dict[str, Any], raw)
    try:
        prepared = prepare_run_retry({_CHECKPOINT: checkpoint})
    except (HarnessCheckpointError, TypeError, ValueError):
        return {"decision": "invalid"}
    if _CHECKPOINT not in prepared:
        return {"decision": "archive"}
    candidate = cast(dict[str, Any], prepared[_CHECKPOINT])
    fields = {key: value for key, value in candidate.items() if key not in checkpoint or checkpoint[key] != value}
    return {"decision": "replace", "fields": fields} if fields else {"decision": "keep"}


async def _apply(command: dict[str, object], *, feature: RuntimeFeature | None = None) -> _Control:
    from . import scheduler

    async def write() -> _Control:
        result = await _lane.call({**command, "actor": get_current_user_id()}, _reply, feature=feature)
        # Stop only the owner reported by the committed transaction. A lost
        # local signal is also fenced by the durable cancellation flag.
        for owner in result.stops:
            scheduler.cancel_owned(owner.task, owner.lease)
        if result.changed:
            notify_committed_update(Task, ("status", "paused", "cancel_requested", "next_attempt_at"))
        return result

    return await committed_native_write(write)


async def _refresh_and_publish(command: _Control, *, root: UUID | None = None) -> Task | None:
    publish = bool(command.changed) and websocket.has_event_interest("task", "update")
    ids: set[UUID] = set(command.changed) if publish or command.state == "retried" else set()
    if root is not None:
        ids.add(root)
    if not ids:
        return None
    rows = {task.id: task for task in await get_db().scalars(
        select(Task).where(Task.id.in_(ids)).execution_options(populate_existing=True),
    )}
    if publish:
        for task_id in command.changed:
            if (task := rows.get(task_id)) is not None:
                await websocket.emit("task", "update", TaskSchema.model_validate(task).model_dump(mode="json"), None)
    return rows.get(root) if root is not None else None


def _scope_proof(
    task_id: UUID, scope: AgentManagementScope | None, observed: Task | None,
) -> dict[str, object]:
    proof: dict[str, object] = {"kind": "internal"}
    if scope is not None:
        proof = {"kind": "management", "agents": sorted(scope.agent_ids) if scope.agent_ids is not None else None}
    elif observed is not None:
        if task_id != observed.id:
            raise ValueError("Task control requires the authorized root")
        proof = {"kind": "observed", "agent": observed.agent_id}
    return proof


async def _project(
    task_id: UUID, outcome: _Control, scope: AgentManagementScope | None, proof: dict[str, object],
    *, expected_revision: int | None = None,
) -> tuple[Task | None, TreeState]:
    if outcome.state == "retry_conflict":
        from .task_service import TaskEditConflict, TaskRevisionConflict

        if outcome.problem == "revision":
            if expected_revision is None or outcome.current is None:
                raise NativePostgresError("Invalid Task retry revision verdict")
            raise TaskRevisionConflict(render_prompt(await tr("task_api.errors.revision_conflict"),
                expected=expected_revision, current=outcome.current))
        if outcome.problem == "action_running":
            raise TaskEditConflict(await tr("task_api.errors.action_running"))
        if outcome.problem == "terminal_required" and outcome.phase is not None:
            raise TaskEditConflict(render_prompt(await tr("task_api.errors.cannot_restart"), status=outcome.phase.value))
        problems = {
            "delivery_identity": "Invalid delivery-recovery child reference.",
            "delivery_unavailable": "The delivery-only retry is no longer applicable to this Task.",
            "delivery_contract": "The delivery-only retry contract is incomplete.",
            "invalid_plan": "Cannot retry from an invalid saved plan.",
            "invalid_checkpoint": "Cannot retry from an invalid or unsupported execution checkpoint.",
        }
        if outcome.problem not in problems:
            raise NativePostgresError("Invalid Task retry verdict")
        raise TaskEditConflict(problems[outcome.problem])
    if outcome.state in ("not_found", "terminal"):
        return None, outcome.state
    task = await _refresh_and_publish(outcome, root=task_id)
    if task is None or (scope is not None and not scope.allows(task.agent_id)) or (
        proof["kind"] == "observed" and task.agent_id != proof["agent"]
    ):
        return None, "not_found"
    return task, outcome.state


async def tree(
    task_id: UUID, intent: TreeIntent, *,
    scope: AgentManagementScope | None = None, observed: Task | None = None,
) -> tuple[Task | None, TreeState]:
    proof = _scope_proof(task_id, scope, observed)
    retry_terminal = intent == "continue" and retry_supported()
    outcome = await _apply({"operation": "tree_control", "root": str(task_id), "intent": intent,
                            "scope": proof, "retry_terminal": retry_terminal},
                           feature=RuntimeFeature.TASK_MANUAL_RETRY if retry_terminal else None)
    return await _project(task_id, outcome, scope, proof)


async def retry(task_id: UUID, expected_revision: int, *, scope: AgentManagementScope | None) -> Task | None:
    proof = _scope_proof(task_id, scope, None)
    # PostgreSQL revisions are positive int32 values. An out-of-range client
    # revision can only mismatch, but still goes through the authorized lock.
    revision = expected_revision if 1 <= expected_revision <= 2_147_483_647 else 0
    outcome = await _apply({"operation": "retry", "root": str(task_id), "scope": proof,
                            "expected_revision": revision}, feature=RuntimeFeature.TASK_MANUAL_RETRY)
    task, _ = await _project(task_id, outcome, scope, proof, expected_revision=expected_revision)
    return task

async def preempt(agent_id: int, *, exclude: UUID | None) -> list[UUID]:
    outcome = await _apply({"operation": "preempt", "agent": agent_id,
                            "exclude": str(exclude) if exclude is not None else None})
    await _refresh_and_publish(outcome)
    return outcome.changed
