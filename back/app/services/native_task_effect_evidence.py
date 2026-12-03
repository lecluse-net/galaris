"""Transport for the committed tool effect facts owned by Services."""

from uuid import UUID

from core.database import NativePostgresCommand, NativePostgresError
from core.native_runtime import NativeProcess, RuntimeFeature

_reader = NativePostgresCommand("task-effect-evidence", RuntimeFeature.TASK_EFFECT_CONTROL)


async def _decode(process: NativeProcess) -> str:
    frame = await process.receive("evidence", "error", timeout=15)
    if frame["kind"] == "error":
        raise NativePostgresError(str(frame["message"]))
    state: object = frame.get("state")
    if not isinstance(state, str):
        raise NativePostgresError("Invalid Task tool evidence.")
    return state


async def read_committed_task_dispatch(agent: int, task: UUID, tool: str, operation: UUID) -> str:
    return await _reader.call({
        "fact": "dispatch", "agent": agent, "task": str(task), "tool": tool, "operation": str(operation),
    }, _decode)


async def read_committed_task_authorization(agent: int, task: UUID, request: UUID) -> str:
    return await _reader.call({
        "fact": "authorization", "agent": agent, "task": str(task), "request": str(request),
    }, _decode)


async def read_committed_conversation_authorization(agent: int, context: str, request: UUID) -> str:
    return await _reader.call({
        "fact": "conversation_authorization", "agent": agent, "context": context, "request": str(request),
    }, _decode, feature=RuntimeFeature.CONVERSATION_EFFECT_CONTROL)
