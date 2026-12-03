"""Transport for Task's native run journal and its post-commit projections."""

import asyncio
import json
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any, Literal
from uuid import UUID

from pydantic import BaseModel

from app.agent.contracts import (
    AgentRunEventV1, ExecutionResult, LEGACY_DISPATCH_RELEASE_TRACE_KEY, LEGACY_LOCAL_READ_TASK_ADMISSION,
    LEGACY_PLAN_RELEASE_TRACE_KEY,
    LEGACY_TEXT_TASK_ADMISSION, StaleAgentRunError,
)
from core import settings, websocket
from core.database import (
    NativePostgresCommand, NativePostgresError, committed_native_write, get_db_session,
)
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_supports
from core.user import get_current_user_id
from core.util import get_encryption_service

from . import task_service
from .models import Task

_SEAL = RuntimeFeature.TASK_PRIVATE_CHECKPOINT


def _startup(binary: Path) -> dict[str, object]:
    if settings.ENCRYPTION_MASTER_KEY and runtime_supports(binary, _SEAL):
        return {"checkpoint_key": get_encryption_service().native_key()}
    return {}


_writer = NativePostgresCommand("task-run-write", RuntimeFeature.TASK_RUN_WRITE, startup=_startup)
_MAX_SNAPSHOT_BYTES = (1 << 30) - 1


def supported() -> bool:
    return _writer.supported()

def control_supported() -> bool:
    return _writer.supported(RuntimeFeature.TASK_RUN_CONTROL)


def text_admission_cas_supported() -> bool:
    return _writer.supported(RuntimeFeature.LEGACY_TEXT_TASK_ADMISSION_CAS)


def plan_leaf_admission_supported() -> bool:
    return _writer.supported(RuntimeFeature.LEGACY_PLAN_LEAF_TASK_ADMISSION)


def direct_dispatch_admission_supported() -> bool:
    return _writer.supported(RuntimeFeature.LEGACY_DIRECT_DISPATCH_ADMISSION)


def task_admission_supported(admission: object) -> bool:
    if admission == LEGACY_LOCAL_READ_TASK_ADMISSION:
        return _writer.supported(RuntimeFeature.LEGACY_LOCAL_READ_TASK_ADMISSION_CAS)
    if admission == LEGACY_TEXT_TASK_ADMISSION:
        return text_admission_cas_supported()
    return False


def start() -> None:
    _writer.start()


async def stop() -> None:
    await _writer.stop()


class _Saved(BaseModel):
    state: Literal["saved", "lost", "missing", "amended", "delivery_started", "invalid", "unchanged"]
    revision: int | None = None
    attempt_id: UUID | None = None
    release_attempt_id: UUID | None = None


async def _decode(process: NativeProcess) -> _Saved:
    frame = await process.receive("settled", "error", timeout=30)
    if frame["kind"] == "error":
        raise NativePostgresError(str(frame["message"]))
    return _Saved.model_validate(frame["outcome"])


async def plan_leaf_release(task: UUID, lease: UUID) -> UUID | None:
    return await _read_release(task, lease, "plan_leaf_release", RuntimeFeature.LEGACY_PLAN_LEAF_TASK_ADMISSION)


async def dispatch_release(task: UUID, lease: UUID) -> UUID | None:
    return await _read_release(task, lease, "dispatch_release", RuntimeFeature.LEGACY_DIRECT_DISPATCH_ADMISSION)


async def _read_release(task: UUID, lease: UUID, operation: str, feature: RuntimeFeature) -> UUID | None:
    body = json.dumps({"lease": str(lease)}, separators=(",", ":")).encode()
    result = await _writer.call({
        "task": str(task), "attempt": None, "actor": None, "size": len(body),
        "operation": operation,
    }, _decode, body=body, feature=feature)
    if result.state == "missing":
        return None
    if result.state != "unchanged" or result.release_attempt_id is None:
        raise NativePostgresError("Native Task admission did not acknowledge a private release.")
    return result.release_attempt_id

async def _write(
    task: UUID, attempt: UUID | None, operation: Literal["snapshot", "activate", "activity", "event"],
    payload: dict[str, Any] | Callable[[], dict[str, Any]], *, wake: bool = True,
    feature: RuntimeFeature | None = None,
) -> _Saved:
    def encode() -> bytes:
        return json.dumps(payload() if callable(payload) else payload, ensure_ascii=False,
                          separators=(",", ":"), allow_nan=False).encode()

    snapshot = await asyncio.to_thread(encode)
    if len(snapshot) > _MAX_SNAPSHOT_BYTES:
        raise ValueError("Task run snapshot exceeds PostgreSQL storage bound.")
    from . import scheduler

    async def commit() -> _Saved:
        saved = await _writer.call({
            "task": str(task), "attempt": str(attempt) if attempt is not None else None,
            "actor": get_current_user_id(), "size": len(snapshot), "operation": operation,
        }, _decode, body=snapshot,
            feature=feature or (RuntimeFeature.TASK_RUN_WRITE if operation == "snapshot" else RuntimeFeature.TASK_RUN_CONTROL),
        )
        if wake and saved.state == "saved":
            scheduler.notify_task_activity(task)
        return saved

    return await committed_native_write(commit)


async def persist(
    task_id: UUID, objective: str, attempt_id: UUID | None, patch: Mapping[str, Any] | None,
    result: ExecutionResult | None, base: tuple[int, dict[str, int]] | None,
    *, private_journal: Mapping[str, Any] | None = None,
) -> int | None:
    def payload() -> dict[str, Any]:
        snapshot = {
            "objective": objective,
            "patch": dict(patch) if patch is not None else {},
            "result": result.model_dump(mode="json") if result is not None else None,
            "base": {"revision": base[0], "prefixes": base[1]} if base is not None else None,
        }
        if private_journal is not None:
            snapshot["private_journal"] = dict(private_journal)
        return snapshot

    saved = await _write(task_id, attempt_id, "snapshot", payload, feature=_SEAL if private_journal is not None else None)
    match saved.state:
        case "saved" | "unchanged":
            pass
        case "missing":
            raise LookupError(f"Task {task_id} no longer exists.")
        case "lost":
            raise StaleAgentRunError("The task attempt no longer owns this execution checkpoint.")
        case "amended":
            raise StaleAgentRunError(
                "The Task objective changed while this agent run was active; "
                "discarding the stale run so the amended objective can execute."
            )
        case "delivery_started":
            raise StaleAgentRunError("A prior delivery receipt already exists; the send was not dispatched again.")
        case "invalid":
            raise ValueError("Invalid Task run snapshot.")
    # The durable ACK and local watchdog are shielded, but advisory WebSocket
    # delivery must not keep a cancelled worker alive.
    if websocket.has_event_interest("task", "update"):
        async with get_db_session() as db:
            task = await db.get(Task, task_id)
            if task is not None:
                await task_service.publish_updated(task)
    return saved.revision


async def activate(
    task: UUID, lease: UUID, objective: str, patch: dict[str, Any],
    removed: set[str], trace: Mapping[str, Any],
) -> UUID:
    admission = trace.get("task_admission")
    if LEGACY_DISPATCH_RELEASE_TRACE_KEY in trace:
        guarded = RuntimeFeature.LEGACY_DIRECT_DISPATCH_ADMISSION
    elif LEGACY_PLAN_RELEASE_TRACE_KEY in trace:
        guarded = RuntimeFeature.LEGACY_PLAN_LEAF_TASK_ADMISSION
    elif admission == LEGACY_LOCAL_READ_TASK_ADMISSION or task_admission_supported(LEGACY_LOCAL_READ_TASK_ADMISSION):
        guarded = RuntimeFeature.LEGACY_LOCAL_READ_TASK_ADMISSION_CAS
    elif admission == LEGACY_TEXT_TASK_ADMISSION or text_admission_cas_supported():
        guarded = RuntimeFeature.LEGACY_TEXT_TASK_ADMISSION_CAS
    else:
        guarded = None
    saved = await _write(task, None, "activate", {
        "lease": str(lease), "objective": objective, "patch": patch, "removed": sorted(removed), "trace": dict(trace),
    }, wake=False, feature=guarded)
    if saved.state == "amended":
        raise StaleAgentRunError("The Task objective changed while preparing this run.")
    if saved.state == "lost":
        raise StaleAgentRunError("The task lease or attempt no longer belongs to this worker.")
    if saved.state != "saved" or saved.attempt_id is None:
        raise NativePostgresError("Native Task activation did not acknowledge an attempt.")
    return saved.attempt_id


async def record_activity(task: UUID, attempt: UUID, run: UUID) -> None:
    saved = await _write(task, attempt, "activity", {"run": str(run)})
    if saved.state == "lost":
        raise StaleAgentRunError("The task attempt no longer owns this run activity.")
    if saved.state != "saved":
        raise NativePostgresError("Native Task activity was not acknowledged.")


async def append_event(task: UUID, attempt: UUID, event: AgentRunEventV1) -> None:
    # Do not serialize prompts, materials, tool arguments, or full histories from
    # the event's driver models. Rust filters size and projects the public journal.
    payload = event.model_dump(mode="json", include={
        "schema_version": True, "identity": True, "sequence": True, "kind": True, "usage": True,
        "message": {"type", "tool_name", "success", "content", "execution_time", "cost"},
        "result": {"success", "result", "execution_time", "cost", "tools_used", "usage"},
    })
    payload["occurred_at"] = event.occurred_at.isoformat()
    payload["payload"] = {key: value for key, value in event.payload.items()
                          if isinstance(value, (str, int, float, bool, type(None)))}
    saved = await _write(task, attempt, "event", payload)
    if saved.state not in {"saved", "lost", "unchanged"}:
        raise NativePostgresError("Native Task event was not acknowledged.")
