"""Commit lifecycle operations at the autonomous worker boundary."""

from collections.abc import Awaitable, Callable, Collection
from dataclasses import asdict
from typing import Any
from uuid import UUID, uuid4

from app.agent.contracts import AIResult
from core.database import NativePostgresError, get_db_session
from core.native_runtime import NativeProcess, RuntimeFeature
from core.util import as_dict
from . import inference_store
from .call_capture import InferenceOwner
from .contracts import InferenceAction, InferenceCommand, InferenceRequest
from .inference_notifications import notify
from .inference_transport import NativeInferenceCommand, committed
from .subscription_policy import LLMExecutionAuthority

_command = NativeInferenceCommand("inference-lifecycle", RuntimeFeature.INFERENCE_LIFECYCLE)


def start() -> None:
    _command.start()


async def stop() -> None:
    await _command.stop()


def _owner(owner: InferenceOwner) -> dict[str, str]:
    return {
        "inference_id": str(owner.inference_id),
        "attempt_id": str(owner.attempt_id),
        "token": str(owner.token),
    }


async def _decode(process: NativeProcess) -> dict[str, Any]:
    reply = await process.receive("committed", "error", timeout=30)
    if reply["kind"] == "error":
        message = str(reply["message"])
        match reply["code"]:
            case "lost_lease":
                raise inference_store.LostInferenceLease(message)
            case "revision_conflict":
                raise inference_store.InferenceRevisionConflict(message)
            case "invalid":
                raise ValueError(message)
            case "missing":
                raise LookupError(message)
            case _:
                raise NativePostgresError(message)
    return reply


async def _call(
    operation: str, payload: dict[str, object], *, body: bytes = b"", feature: RuntimeFeature | None = None,
) -> Any:
    async def writer() -> Any:
        reply = await _command.call({"operation": operation, **payload}, _decode, body=body, feature=feature)
        for key in reply["changes"]:
            notify("changes", UUID(key))
        for key in reply["control"]:
            notify("control", UUID(key))
        if reply["work"]:
            notify("work")
        return reply["value"]

    return await committed(writer)


async def create(
    request: InferenceRequest, *, inference_id: UUID | None,
    authority: LLMExecutionAuthority | None, prepared: bool,
) -> UUID:
    feature = RuntimeFeature.INFERENCE_ADMISSION
    if not _command.supported(feature):
        return await _legacy(lambda: inference_store.create(
            request, inference_id=inference_id, authority=authority, prepared=prepared,
        ))
    key = inference_id or uuid4()
    body = request.model_dump_json().encode()
    same = await _call("create", {
        "inference_id": str(key), "prepared": prepared, "request_size": len(body),
        "requester_user_id": authority.requester_user_id if authority else None,
        "authority": asdict(authority) if authority else {},
    }, body=body, feature=feature)
    if same is not True:
        # A legacy representation can omit default fields. This is a read-only
        # normalization, never a second attempt to insert the same identity.
        await _legacy(lambda: inference_store.verify_existing_request(key, request, authority=authority))
    return key


async def renew_provider_permits(ids: Collection[UUID]) -> bool:
    feature = RuntimeFeature.INFERENCE_ADMISSION
    if not _command.supported(feature):
        return False
    await _call("renew_permits", {"ids": [str(key) for key in ids]}, feature=feature)
    return True


async def _legacy[T](operation: Callable[[], Awaitable[T]]) -> T:
    # Older development images still own their contextual transactions.
    async def writer() -> T:
        async with get_db_session():
            return await operation()

    return await committed(writer)


async def claim(inference_id: UUID) -> tuple[InferenceOwner, LLMExecutionAuthority] | None:
    if not _command.supported():
        owner = await _legacy(lambda: inference_store.claim(inference_id))
        return (owner, await _legacy(lambda: inference_store.execution_authority(owner))) if owner is not None else None
    result = await _call("claim", {"inference_id": str(inference_id)})
    if result is None:
        return None
    owner = result["owner"]
    return (
        InferenceOwner(UUID(owner["inference_id"]), UUID(owner["attempt_id"]), UUID(owner["token"])),
        LLMExecutionAuthority(**as_dict(result["authority"])),
    )


async def heartbeat(owner: InferenceOwner) -> str:
    if not _command.supported():
        return await _legacy(lambda: inference_store.heartbeat(owner))
    return str(await _call("heartbeat", {"owner": _owner(owner)}))


async def finish(owner: InferenceOwner, result: AIResult, *, interrupted: bool) -> None:
    if not _command.supported():
        await _legacy(lambda: inference_store.finish(owner, result, interrupted=interrupted))
        return
    body = result.model_dump_json().encode()
    await _call("finish", {
        "owner": _owner(owner), "interrupted": interrupted, "result_size": len(body),
    }, body=body)


async def command(
    inference_id: UUID, action: InferenceAction, command_id: UUID, *, expected_revision: int | None,
) -> InferenceCommand:
    if not _command.supported():
        return await _legacy(lambda: inference_store.command(
            inference_id, action, command_id, expected_revision=expected_revision,
        ))
    # PostgreSQL revisions are int4. Use an out-of-range wire value for a
    # larger client integer so Rust can still check receipt identity first.
    if expected_revision is not None:
        expected_revision = min(max(expected_revision, -(2**63)), 2**63 - 1)
    return InferenceCommand.model_validate(await _call("command", {
        "inference_id": str(inference_id), "action": action, "command_id": str(command_id),
        "expected_revision": expected_revision,
    }))


async def recover_expired() -> int:
    if not _command.supported():
        return await _legacy(inference_store.recover_expired)
    return int(await _call("recover", {}))


async def queued_admissions(ids: Collection[UUID]) -> set[UUID]:
    if not ids:
        return set()
    if not _command.supported():
        return await _legacy(lambda: inference_store.queued_admissions(ids))
    return {UUID(key) for key in await _call("queued", {"ids": [str(key) for key in ids]})}
