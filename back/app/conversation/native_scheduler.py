"""Transport for the committed Conversation and Deep scheduler."""

import asyncio
from collections.abc import Awaitable, Callable
from pathlib import Path
from typing import Literal
from uuid import UUID

from pydantic import BaseModel, Field

from core.database import NativePostgresCommand, NativePostgresError, committed_native_write, get_db_session
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_supports
from core.util import get_encryption_service

_FEATURE = RuntimeFeature.CONVERSATION_SCHEDULER


def _startup(binary: Path) -> dict[str, object]:
    if not runtime_supports(binary, RuntimeFeature.CONVERSATION_SCHEDULER_CHECKPOINTS):
        return {}
    return {"key": get_encryption_service().native_key()}


_round_claim = NativePostgresCommand("conversation-scheduler", _FEATURE, capacity=2, startup=_startup)
_deep_claim = NativePostgresCommand("conversation-scheduler", _FEATURE, capacity=2, startup=_startup)
_round_renew = NativePostgresCommand("conversation-scheduler", _FEATURE)
_deep_renew = NativePostgresCommand("conversation-scheduler", _FEATURE)


def supported() -> bool:
    return _round_claim.supported()


def start(*, deep: bool = False) -> None:
    for lane in (_deep_claim, _deep_renew) if deep else (_round_claim, _round_renew):
        lane.start()


async def stop(*, deep: bool = False) -> None:
    lanes = (_deep_claim, _deep_renew) if deep else (_round_claim, _round_renew)
    await asyncio.gather(*(lane.stop() for lane in lanes))


class Claim(BaseModel):
    id: UUID
    lease: UUID
    room: UUID | None = None


class Recovery(BaseModel):
    id: UUID
    room: UUID
    session: UUID
    agent: int
    driver: str
    state: Literal["completed", "queued", "interrupted", "waiting_approval"]


class _Reply(BaseModel):
    state: Literal["claimed", "idle", "changed", "running", "lost", "stop"]
    claim: Claim | None = None
    recovered: list[Recovery] = Field(default_factory=list[Recovery])


async def _fact(kind: str, identifier: UUID) -> dict[str, object]:
    # These are observations only. SQLx owns the row lock and every write made
    # as a result. Opening a separate read session avoids inheriting a caller's
    # ORM identity map or uncommitted updates from an unrelated command.
    async with get_db_session():
        if kind == "deep-checkpoint":
            from .deep import read_deep_scheduler_recovery

            return {"state": await read_deep_scheduler_recovery(identifier)}
        if kind == "round-contact" or kind == "round-response" or kind == "round-checkpoint":
            from .service import read_round_scheduler_fact

            return await read_round_scheduler_fact(identifier, kind)
        raise NativePostgresError("Unexpected Conversation scheduler fact.")


async def _reply(process: NativeProcess) -> _Reply:
    while True:
        frame = await process.receive(
            "settled", "error", "round-contact", "round-response", "round-checkpoint", "deep-checkpoint", timeout=30,
        )
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        if frame["kind"] == "settled":
            return _Reply.model_validate(frame["outcome"])
        fact = await _fact(str(frame["kind"]), UUID(str(frame["id"])))
        await process.send({"kind": "scheduler-fact", **fact})


async def _claim(
    lane: NativePostgresCommand,
    request: dict[str, object],
    after_commit: Callable[[_Reply], Awaitable[None]],
    return_unstarted: Callable[[Claim], Awaitable[None]],
) -> Claim | None:
    committed: Claim | None = None
    async def write() -> None:
        nonlocal committed
        result = await lane.call(request, _reply)
        committed = result.claim
        if result.state not in {"claimed", "idle", "changed"} or (result.state == "claimed") != (committed is not None):
            raise NativePostgresError("Invalid Conversation scheduler claim acknowledgement.")
        if committed is not None and request["operation"] == "claim_deep" and committed.room is None:
            raise NativePostgresError("Deep scheduler claim omitted the room.")
        await after_commit(result)

    try:
        await committed_native_write(write)
    except BaseException as error:
        if (unstarted := committed) is not None:
            try:
                await committed_native_write(lambda: return_unstarted(unstarted))
            except Exception as cleanup:
                error.add_note(f"Could not release unstarted Conversation claim ({type(cleanup).__name__}).")
        raise
    return committed


async def claim_round(worker: str, seconds: int) -> Claim | None:
    from app.messenger import native_contact_catalog

    from . import scheduler

    async def notify(result: _Reply) -> None:
        if result.state == "changed":
            scheduler.native_round_changed()

    async def return_round(claim: Claim) -> None:
        await interrupt_round(claim.id, claim.lease)

    return await _claim(_round_claim, {
        "operation": "claim_round", "worker": worker, "seconds": seconds,
        "contact_catalog": native_contact_catalog(),
    }, notify, return_round)


async def claim_deep(seconds: int, recovery_limit: int, notify: Callable[[Recovery], Awaitable[None]],
                     release: Callable[[Claim], Awaitable[None]]) -> Claim | None:
    from app.agent import list_driver_specs
    from app.agent.facade import scoped_deep_driver

    async def recovered(result: _Reply) -> None:
        for item in result.recovered:
            await notify(item)

    return await _claim(_deep_claim, {
        "operation": "claim_deep", "seconds": seconds, "recovery_limit": recovery_limit,
        "scoped_drivers": [spec.code for spec in list_driver_specs() if scoped_deep_driver(spec.code)],
    }, recovered, release)


async def interrupt_round(identifier: UUID, lease: UUID) -> None:
    from . import scheduler

    async def write() -> None:
        result = await _round_claim.call(
            {"operation": "interrupt_round", "id": str(identifier), "lease": str(lease)}, _reply,
        )
        if result.state == "changed":
            scheduler.native_round_changed()
        elif result.state != "idle":
            raise NativePostgresError("Invalid Conversation interruption acknowledgement.")

    await committed_native_write(write)


async def return_deep(claim: Claim, notify: Callable[[Recovery], Awaitable[None]]) -> None:
    async def write() -> None:
        result = await _deep_claim.call(
            {"operation": "return_deep", "id": str(claim.id), "lease": str(claim.lease)}, _reply,
        )
        if result.state == "changed" and len(result.recovered) == 1:
            await notify(result.recovered[0])
        elif result.state != "idle":
            raise NativePostgresError("Invalid Deep interruption acknowledgement.")

    await committed_native_write(write)


async def renew(identifier: UUID, lease: UUID, seconds: int, *, deep: bool = False) -> Literal["running", "stop", "lost"]:
    lane = _deep_renew if deep else _round_renew
    request: dict[str, object] = {
        "operation": "renew_deep" if deep else "renew_round",
        "id": str(identifier), "lease": str(lease), "seconds": seconds,
    }
    result = await committed_native_write(lambda: lane.call(request, _reply))
    if result.state not in ("running", "stop", "lost"):
        raise NativePostgresError("Invalid Conversation scheduler heartbeat acknowledgement.")
    return result.state
