"""Transport for the committed authorization writer owned by Services."""

from datetime import datetime
from pathlib import Path
from typing import Literal
from uuid import UUID
from pydantic import BaseModel

from core.database import NativePostgresCommand, NativePostgresError, committed_native_write
from core.native_runtime import NativeProcess, RuntimeFeature
from core.util import get_encryption_service

Settlement = Literal["completed", "failed", "outcome_unknown"]


def _startup(_binary: Path) -> dict[str, object]:
    return {"key": get_encryption_service().native_key()}


_writer = NativePostgresCommand("service-authorization-storage", RuntimeFeature.SERVICE_AUTHORIZATION_STORAGE,
                                startup=_startup)


def supported() -> bool:
    return _writer.supported()


def deferred_claim_supported() -> bool:
    return supported() and _writer.supported(RuntimeFeature.DEFERRED_AUTHORIZATION_CLAIM)


_OUTBOX = RuntimeFeature.SERVICE_AUTHORIZATION_OUTBOX


def outbox_supported() -> bool:
    return supported() and _writer.supported(_OUTBOX)


class OutboxLease(BaseModel):
    id: UUID
    lease: str
    agent: int
    context: str


async def _outbox(work: dict[str, object], expected: str) -> object:
    async def decode(process: NativeProcess) -> object:
        frame = await process.receive(expected, "error", timeout=30)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        return frame.get("job") if expected == "outbox_job" else frame.get("changed")

    return await committed_native_write(lambda: _writer.call({
        "operation": "outbox", "work": work,
    }, decode, feature=_OUTBOX))


async def next_outbox(now: datetime, *, wake: bool = False) -> OutboxLease | None:
    job = await _outbox({"kind": "next_wake" if wake else "next_notification", "now": now.isoformat()}, "outbox_job")
    return OutboxLease.model_validate(job) if job is not None else None


async def _outbox_ack(kind: str, lease: OutboxLease, **values: object) -> bool:
    result = await _outbox({"kind": kind, "id": str(lease.id), "lease": lease.lease, **values}, "outbox_ack")
    if not isinstance(result, bool):
        raise NativePostgresError("Invalid authorization outbox acknowledgement.")
    return result


async def notification_current(lease: OutboxLease) -> bool:
    return await _outbox_ack("notification_current", lease)


async def finish_notification(lease: OutboxLease, state: Literal["attached", "failed", "invalidated"],
                              *, interaction: UUID | None = None) -> bool:
    return await _outbox_ack("finish_notification", lease, result={
        "state": state, "interaction": str(interaction) if interaction is not None else None,
    })


async def finish_wake(lease: OutboxLease, *, acknowledged: bool) -> bool:
    return await _outbox_ack("finish_wake", lease, acknowledged=acknowledged)


def start() -> None:
    _writer.start()


async def stop() -> None:
    await _writer.stop()


async def settle(identifier: UUID, *, outcome: Settlement, deferred: bool,
                 submitted_receipt: bool, receipt: str | None) -> str | None:
    async def decode(process: NativeProcess) -> str | None:
        frame = await process.receive("settled", "error", timeout=30)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        source: object = frame["decision_source"]
        if source is not None and not isinstance(source, str):
            raise NativePostgresError("Invalid Service authorization settlement.")
        return source

    return await committed_native_write(lambda: _writer.call({
        "operation": "settle", "id": str(identifier), "outcome": outcome, "deferred": deferred,
        "submitted_receipt": submitted_receipt, "receipt": receipt,
    }, decode))


async def maintain(now: datetime) -> int:
    async def decode(process: NativeProcess) -> int:
        frame = await process.receive("maintained", "error", timeout=30)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        count: object = frame["backlog"]
        if type(count) is not int or count < 0:
            raise NativePostgresError("Invalid Service authorization backlog.")
        return count

    return await committed_native_write(lambda: _writer.call({
        "operation": "maintain", "now": now.isoformat(),
    }, decode))


async def reserve_dispatch(identifier: UUID, fingerprint: str) -> bool:
    async def decode(process: NativeProcess) -> bool:
        frame = await process.receive("reserved", "error", timeout=30)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        changed: object = frame["changed"]
        if not isinstance(changed, bool):
            raise NativePostgresError("Invalid deferred Service registration.")
        return changed

    return await committed_native_write(lambda: _writer.call({
        "operation": "reserve_dispatch", "id": str(identifier), "fingerprint": fingerprint,
    }, decode))


async def release_dispatch(identifier: UUID) -> None:
    async def decode(process: NativeProcess) -> bool:
        frame = await process.receive("released", "error", timeout=30)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        return True

    await committed_native_write(lambda: _writer.call({
        "operation": "release_dispatch", "id": str(identifier),
    }, decode))


async def claim_dispatch(identifier: UUID, agent: int, payload: str, *, continuation: bool,
                         proof: dict[str, object] | None) -> str:
    async def decode(process: NativeProcess) -> str:
        frame = await process.receive("claimed", "error", timeout=30)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        state: object = frame["state"]
        if not isinstance(state, str) or state not in {"current", "unavailable", "suspended", "retry", "invalidated", "closed"}:
            raise NativePostgresError("Invalid deferred Service claim.")
        return state

    return await committed_native_write(lambda: _writer.call({
        "operation": "claim_dispatch", "id": str(identifier), "agent": agent, "payload": payload,
        "continuation": continuation, "proof": proof,
    }, decode, feature=RuntimeFeature.DEFERRED_AUTHORIZATION_CLAIM))
