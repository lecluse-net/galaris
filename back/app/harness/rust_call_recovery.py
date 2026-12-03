"""Interrupt only a live provider generation, never a Task or a tool dispatch."""

import asyncio
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from uuid import UUID, uuid4

from pydantic import BaseModel, Field

from app.agent import HarnessCheckpointError
from app.agent.contracts import AIResult
from app.llm.contracts import InferenceRead, ProtocolInferenceRequest
from app.llm.facade import EmbeddedTaskInference, control_inference, read_inference
from core.database import NativePostgresError, get_db_session


class RecoveryIntent(BaseModel):
    """The stop identity is saved in the Task checkpoint before sending it."""

    command_id: UUID
    revision: int = Field(ge=1)
    instruction: str = Field(min_length=1, max_length=4_000)


@dataclass(frozen=True)
class RecoveredCall:
    call_id: UUID
    result: AIResult


@dataclass
class _Generation:
    inference_id: UUID
    origin: EmbeddedTaskInference
    physical_model_id: int | None = None
    requested: asyncio.Event = field(default_factory=asyncio.Event)
    task: asyncio.Task[AIResult] | None = None


class TaskCallRecovery:
    """One local generation at a time. The durable Task lease remains authoritative."""

    def __init__(self) -> None:
        self._active: _Generation | None = None

    async def request(self) -> bool:
        generation = self._active
        if generation is None or generation.task is None or generation.task.done():
            return False
        if generation.requested.is_set():
            return True
        try:
            # The scheduler holds the Task lease lock during delivery. Bound
            # the read so a busy inference reader cannot stall that heartbeat.
            async with asyncio.timeout(2):
                snapshot = await read_inference(generation.inference_id)
            _validate_binding(snapshot, generation.origin, physical_model_id=generation.physical_model_id)
        except (LookupError, ValueError, TimeoutError, NativePostgresError, HarnessCheckpointError):
            return False
        if (self._active is not generation or generation.task.done()
                or snapshot.status != "running" or len(snapshot.attempts[0].call_ids) != 1):
            return False
        generation.requested.set()
        return True

    async def watch(
        self,
        inference_id: UUID,
        origin: EmbeddedTaskInference,
        relay: Callable[[], Awaitable[AIResult]],
        stop: Callable[[], Awaitable[None]],
        *, physical_model_id: int | None = None,
    ) -> AIResult:
        generation = _Generation(inference_id, origin, physical_model_id)

        async def run_relay() -> AIResult:
            async with get_db_session():
                return await relay()

        async def wait_for_recovery() -> None:
            await generation.requested.wait()
            async with get_db_session():
                await stop()

        stream = asyncio.create_task(run_relay())
        interrupt = asyncio.create_task(wait_for_recovery())
        generation.task = stream
        self._active = generation
        try:
            await asyncio.wait((stream, interrupt), return_when=asyncio.FIRST_COMPLETED)
            if generation.requested.is_set():
                # If finalization wins the race, stop() leaves the completed
                # inference immutable and the relay still has its original result.
                await interrupt
            return await stream
        finally:
            self._active = None
            for task in (interrupt, stream):
                if not task.done():
                    task.cancel()
            await asyncio.gather(interrupt, stream, return_exceptions=True)


def _validate_binding(
    snapshot: InferenceRead, origin: EmbeddedTaskInference, *, physical_model_id: int | None = None,
) -> None:
    request = snapshot.request
    expected_model = physical_model_id if physical_model_id is not None else origin.model_id
    if (snapshot.replay_of_id is not None or len(snapshot.attempts) != 1
            or not isinstance(request, ProtocolInferenceRequest)
            or request.embedded_origin != origin
            or request.task_id != origin.task_id or request.task_attempt_id != origin.attempt_id
            or request.agent_run_id != origin.run_id or request.agent_id != origin.agent_id
            or request.llm_id != expected_model or request.body.get("stream") is not True
            or (expected_model != origin.model_id and (
                request.profile_fallback is None or request.profile_fallback.from_llm_id != origin.model_id
                or not request.profile_fallback.reason
            ))):
        raise HarnessCheckpointError("The interrupted inference does not belong to this Task slot.")


async def stop_generation(
    inference_id: UUID,
    origin: EmbeddedTaskInference,
    instruction: str,
    save_intent: Callable[[RecoveryIntent], Awaitable[None]],
    *, physical_model_id: int | None = None,
) -> None:
    snapshot = await read_inference(inference_id)
    _validate_binding(snapshot, origin, physical_model_id=physical_model_id)
    # An opening notification alone is not enough. There must be one physical
    # call underway, and its status revision must still match when stopped.
    if snapshot.status != "running" or len(snapshot.attempts[0].call_ids) != 1:
        return
    intent = RecoveryIntent(command_id=uuid4(), revision=snapshot.revision, instruction=instruction)
    await save_intent(intent)
    try:
        await control_inference(inference_id, "stop", command_id=intent.command_id, expected_revision=intent.revision)
    except ValueError:
        # A concurrent terminal write outran the stop. The caller verifies the
        # actual terminal state and either consumes it or fails closed.
        return


async def read_recovered_call(
    inference_id: UUID, origin: EmbeddedTaskInference, intent: RecoveryIntent,
    *, physical_model_id: int | None = None,
) -> RecoveredCall | None:
    snapshot = await read_inference(inference_id)
    _validate_binding(snapshot, origin, physical_model_id=physical_model_id)
    attempt = snapshot.attempts[0]
    if snapshot.status == "completed" and attempt.status == "completed" and attempt.result and attempt.result.success:
        return None
    if (snapshot.status != "stopped" or attempt.status != "stopped" or attempt.completed_at is None
            or attempt.result is None or attempt.result.success or len(attempt.call_ids) != 1):
        raise HarnessCheckpointError("The interrupted provider call has no confirmed stop.")
    try:
        receipt = await control_inference(
            inference_id, "stop", command_id=intent.command_id, expected_revision=intent.revision,
        )
    except ValueError as exc:
        raise HarnessCheckpointError("The interrupted provider call has no matching stop receipt.") from exc
    if receipt.applied_at is None or receipt.attempt_id != attempt.id:
        raise HarnessCheckpointError("The interrupted provider call has no matching stop receipt.")
    return RecoveredCall(call_id=attempt.call_ids[0], result=attempt.result)
