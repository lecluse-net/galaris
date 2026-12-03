"""Adapter for independent SQLx incident transactions."""

import asyncio
import json
from collections.abc import Callable
from typing import Any
from uuid import UUID

from core.database import NativePostgresError, postgres_process
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_binary
from core.util import as_dict
from .contracts import FailureEvent

_FEATURE = RuntimeFeature.PHYSICAL_CALL_INCIDENTS


def supported() -> bool:
    return runtime_binary(_FEATURE) is not None


async def record(
    event: FailureEvent,
    prepare: Callable[[FailureEvent, dict[str, Any] | None], dict[str, Any] | None],
) -> tuple[UUID, bool]:
    binary = runtime_binary(_FEATURE)
    if binary is None:
        raise RuntimeError("The native failure journal is unavailable.")
    prepared = prepare(event, None)
    async with postgres_process(binary, "incident-capture", {}) as process:
        async with asyncio.timeout(30):
            await _send(process, prepared)
            while (frame := await process.receive(
                "failure_merge", "committed", "error", timeout=30,
            ))["kind"] == "failure_merge":
                size = frame["size"]
                if type(size) is not int or size < 1:
                    raise NativePostgresError("The native incident trace length is invalid.")
                previous = as_dict(json.loads(await process.reader.readexactly(size)))
                await _send(process, prepare(event, previous))
            if frame["kind"] == "error":
                raise NativePostgresError(str(frame["message"]))
            receipt = as_dict(frame["incident"])
            return UUID(receipt["id"]), receipt["inserted"] is True


async def _send(process: NativeProcess, payload: dict[str, Any] | None) -> None:
    raw = json.dumps(payload, ensure_ascii=False).encode()
    await process.send({"size": len(raw)})
    process.writer.write(raw)
    await process.writer.drain()
