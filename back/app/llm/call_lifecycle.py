"""Transport for the native physical-call transaction."""

import json
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any
from uuid import UUID

from loguru import logger

from core.database import NativePostgresError
from core.failure_journal import FailureEvent, notify_native_failure, prepare_native_failure
from core.native_runtime import NativeProcess, RuntimeFeature
from core.util import as_dict
from .inference_transport import NativeInferenceCommand, committed

_command = NativeInferenceCommand("llm-call-lifecycle", RuntimeFeature.PHYSICAL_CALL_LIFECYCLE)


@dataclass(frozen=True)
class _Committed:
    value: dict[str, Any] | None


def supported() -> bool:
    return _command.supported()


def supports_incidents() -> bool:
    return _command.supported(RuntimeFeature.PHYSICAL_CALL_INCIDENTS)


def start() -> None:
    _command.start()


async def stop() -> None:
    await _command.stop()


async def write(
    operation: str, call_id: UUID, *, trace: dict[str, Any] | None = None,
    controls: dict[str, object] | None = None,
    accounting: Callable[[str | None], dict[str, Any]] | None = None,
    failure: Callable[[dict[str, Any]], FailureEvent] | None = None,
) -> dict[str, Any] | None:
    body = json.dumps(trace, ensure_ascii=False).encode() if trace is not None else b""

    async def decode(process: NativeProcess) -> _Committed:
        event: FailureEvent | None = None
        while (kind := (frame := await process.receive(
            "accounting", "failure", "failure_merge", "committed", "error", timeout=30,
        ))["kind"]) not in {"committed", "error"}:
            if kind == "accounting":
                if accounting is None:
                    raise NativePostgresError("Call accounting was not configured.")
                await _send_payload(process, accounting(frame["provider_code"]))
                continue
            snapshot = as_dict(await _read_payload(process, frame))
            prepared = None
            try:
                if kind == "failure":
                    if failure is None:
                        raise RuntimeError("Failure capture was not configured.")
                    event = failure(snapshot)
                    prepared = prepare_native_failure(event)
                elif event is not None:
                    prepared = prepare_native_failure(event, snapshot)
            except Exception:
                logger.exception("Could not prepare LLM failure incident for call {}", call_id)
            await _send_payload(process, prepared)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        value = await _read_payload(process, frame)
        if warning := frame.get("incident_warning"):
            logger.error("Could not persist LLM failure incident for call {}: {}", call_id, warning)
        incident = as_dict(frame.get("incident"))
        if event is not None and incident.get("inserted") is True:
            notify_native_failure(event, str(incident["id"]))
        # Wrap even an empty ACK so transport never mistakes a committed no-op
        # for a closing pool and resends it.
        return _Committed(as_dict(value) if value is not None else None)

    request: dict[str, object] = {
        "operation": operation, "call_id": str(call_id), "size": len(body), **(controls or {}),
    }
    feature = RuntimeFeature.PHYSICAL_CALL_INCIDENTS if failure is not None else None
    return (await committed(lambda: _command.call(request, decode, body=body, feature=feature))).value


async def _read_payload(process: NativeProcess, frame: dict[str, Any]) -> Any:
    size = frame["size"]
    if type(size) is not int or size < 1:
        raise NativePostgresError("The native call attachment length is invalid.")
    return json.loads(await process.reader.readexactly(size))


async def _send_payload(process: NativeProcess, payload: dict[str, Any] | None) -> None:
    raw = json.dumps(payload, ensure_ascii=False).encode()
    await process.send({"size": len(raw)})
    process.writer.write(raw)
    await process.writer.drain()
