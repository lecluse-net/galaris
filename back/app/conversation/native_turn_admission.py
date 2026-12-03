"""Transport for the SQLx round and Deep allowance transactions."""

from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from typing import Literal
from uuid import UUID

from pydantic import BaseModel

from app.agent.contracts import ResolvedModel, ScopedInferenceAdmission
from core.database import NativePostgresCommand, NativePostgresError, committed_native_write
from core.native_runtime import NativeProcess, RuntimeFeature

from .contracts import ConversationLeaseLostError


_FEATURE = RuntimeFeature.CONVERSATION_TURN_ADMISSION
_round_writer = NativePostgresCommand("conversation-turn-admission", _FEATURE)
_deep_writer = NativePostgresCommand("conversation-turn-admission", _FEATURE)


def supported() -> bool:
    return _round_writer.supported()


def start(*, deep: bool = False) -> None:
    (_deep_writer if deep else _round_writer).start()


async def stop(*, deep: bool = False) -> None:
    await (_deep_writer if deep else _round_writer).stop()


class DeepAccess(BaseModel):
    room: UUID
    requester: int
    driver: str
    target: dict[str, object]
    workspace: UUID | None
    workspace_bound: bool


class _Outcome(BaseModel):
    state: Literal["admitted", "reserved", "exhausted", "denied"]
    reason: str | None = None
    attempt: UUID | None = None
    request_limit: int | None = None
    tool_call_limit: int | None = None


@dataclass(frozen=True)
class _Owner:
    run: UUID
    lease: UUID
    source: dict[str, object]
    authorize: Callable[[DeepAccess], Awaitable[None]] | None = None

    async def call(self, operation: dict[str, object]) -> _Outcome:
        rejected: PermissionError | None = None

        async def receive(process: NativeProcess) -> _Outcome:
            nonlocal rejected
            checked_access = False
            while True:
                frame = await process.receive("access", "settled", "error", timeout=30)
                if frame["kind"] == "error":
                    raise NativePostgresError(str(frame["message"]))
                if frame["kind"] == "settled":
                    return _Outcome.model_validate(frame["outcome"])
                if self.authorize is None or checked_access:
                    raise NativePostgresError("Unexpected Deep authorization request.")
                checked_access = True
                try:
                    await self.authorize(DeepAccess.model_validate(frame))
                except PermissionError as exc:
                    rejected = exc
                await process.send({"kind": "access-proof", "allowed": rejected is None})

        writer = _deep_writer if self.authorize is not None else _round_writer
        result = await committed_native_write(lambda: writer.call({
            "run": str(self.run), "lease": str(self.lease), "source": self.source, **operation,
        }, receive))
        if rejected is not None:
            if result.state != "denied" or result.reason != "access":
                raise NativePostgresError("Unexpected acknowledgement for a denied Deep authorization.")
            raise rejected
        return result

    async def admit(self, model: ResolvedModel, requests: int, tools: int) -> ScopedInferenceAdmission:
        response = await self.call({
            "action": "admit", "model": {"id": model.id, "code": model.code, "reasoning_effort": model.reasoning_effort},
            "request_limit": requests, "tool_call_limit": tools,
        })
        if response.state == "denied":
            if self.authorize is not None:
                if response.reason == "model":
                    raise PermissionError("The Deep submission already has a different admitted model.")
                raise PermissionError("The embedded Deep submission is no longer active.")
            if response.reason == "missing":
                raise LookupError(f"Conversation round {self.run} has no canonical room.")
            if response.reason in {"lost", "attempt"}:
                raise ConversationLeaseLostError(f"Conversation round lease lost for {self.run}")
            if response.reason == "model":
                raise PermissionError("The attempt already has a different admitted model.")
            if response.reason == "voice":
                raise PermissionError("The conversation attempt belongs to another voice session.")
            raise PermissionError("The round does not authorize this inference driver or its budget.")
        attempt, request_limit, tool_call_limit = response.attempt, response.request_limit, response.tool_call_limit
        if response.state != "admitted" or attempt is None or request_limit is None or tool_call_limit is None:
            raise NativePostgresError("Missing native Conversation admission acknowledgement.")

        async def reserve_tool(previously_recorded: int) -> bool:
            reservation = await self.call({
                "action": "reserve", "attempt": str(attempt), "previously_recorded": max(0, previously_recorded),
            })
            if reservation.state == "exhausted":
                return False
            if reservation.state == "reserved":
                return True
            if reservation.reason == "budget":
                raise PermissionError("This attempt has no admitted tool budget.")
            if reservation.state == "denied":
                raise PermissionError("The conversation tool attempt is no longer active.")
            raise NativePostgresError("Missing native Conversation tool reservation acknowledgement.")

        return ScopedInferenceAdmission(attempt, request_limit, tool_call_limit, reserve_tool)


async def admit_round(
    run: UUID, lease: UUID, driver: str, voice: UUID | None, model: ResolvedModel, requests: int, tools: int,
) -> ScopedInferenceAdmission:
    return await _Owner(run, lease, {
        "kind": "round", "driver": driver, "voice": str(voice) if voice is not None else None,
    }).admit(model, requests, tools)


async def admit_deep(
    run: UUID, lease: UUID, session: UUID, agent: int, model: ResolvedModel, requests: int, tools: int,
    authorize: Callable[[DeepAccess], Awaitable[None]],
) -> ScopedInferenceAdmission:
    return await _Owner(run, lease, {
        "kind": "deep", "session": str(session), "agent": agent,
    }, authorize).admit(model, requests, tools)
