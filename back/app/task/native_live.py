"""Route each Task progress stream to one bounded Rust projection lane."""

import asyncio
import json
from typing import Literal

from pydantic import BaseModel

from app.agent import AgentLiveEvent
from core.database import NativePostgresCommand, NativePostgresError, committed_native_write
from core.native_runtime import NativeProcess, RuntimeFeature

from .activity_snapshot import LiveActivity

_lanes = tuple(
    NativePostgresCommand("task-live-projection", RuntimeFeature.TASK_LIVE_PROJECTION, capacity=1)
    for _ in range(4)
)
_MAX_EVENT_BYTES = 32 * 1024 * 1024
_active = False


def start() -> None:
    global _active
    for lane in _lanes:
        lane.start()
    _active = _lanes[0].supported()


async def stop() -> None:
    global _active
    _active = False
    await asyncio.gather(*(lane.stop() for lane in _lanes))


def supported() -> bool:
    return _active


class _Projection(BaseModel):
    state: Literal["snapshot", "buffered", "ignored", "invalid"]
    snapshot: LiveActivity | None = None
    activity: bool = False


async def _decode(process: NativeProcess) -> _Projection:
    frame = await process.receive("settled", "error", timeout=30)
    if frame["kind"] == "error":
        raise NativePostgresError(str(frame["message"]))
    return _Projection.model_validate(frame["outcome"])


def _wire_default(value: object) -> object:
    return {"binary_bytes": len(value)} if isinstance(value, bytes) else str(value)


async def project(event: AgentLiveEvent, *, tick: float, observed: bool) -> LiveActivity | None:
    def encode() -> bytes:
        # The projection does not need driver prompts, arbitrary structured
        # output, or runtime metadata to display an answer and its trace.
        payload = event.model_dump(mode="python", exclude={
            "result": {"prompt", "system_prompt", "metadata", "structured_output"},
        })
        return json.dumps(payload, ensure_ascii=False, separators=(",", ":"), allow_nan=False,
                          default=_wire_default).encode()

    message = event.message
    expensive = event.result is not None or (
        message is not None and (message.tool_arguments is not None or message.tool_result is not None
                                 or len(message.content) > 4000)
    )
    body = await asyncio.to_thread(encode) if expensive else encode()
    if len(body) > _MAX_EVENT_BYTES:
        raise ValueError("Task live event exceeds the native frame limit.")
    lane = _lanes[event.task_id.int % len(_lanes)]
    from . import scheduler

    async def write() -> LiveActivity | None:
        result = await lane.call({"size": len(body), "tick": tick, "observed": observed}, _decode, body=body)
        if result.state == "invalid":
            raise ValueError("The live Task event cannot extend its current projection.")
        if result.activity:
            scheduler.notify_task_activity(event.task_id)
        return result.snapshot

    return await committed_native_write(write)
