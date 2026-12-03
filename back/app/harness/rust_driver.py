"""Rust task driver for text and governed MCP loops."""

from __future__ import annotations

import asyncio
import re
from collections.abc import AsyncGenerator, AsyncIterator, Awaitable, Callable, Mapping
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Literal
from uuid import UUID, uuid4

from pydantic import BaseModel, Field, ValidationError

from app.agent import HarnessCheckpointError, executor_service, register_driver_spec
from app.agent.contracts import (
    AIMessage,
    AIResult,
    AgentDriverSpec,
    AgentEvent,
    AgentRunCheckpoint,
    AgentRunRequest,
    CheckpointAssessment,
    DriverPipelinePolicy,
    ExecutionResult,
    HarnessCancellationReceipt,
    HarnessFailure,
    LEGACY_LOCAL_READ_TASK_ADMISSION,
    LEGACY_NATIVE_TASK_ADMISSIONS,
    LEGACY_PLAN_RELEASE_TRACE_KEY,
    LEGACY_TASK_CATALOGUE_TRACE_KEY,
    LEGACY_TASK_ATTACHMENT_TRACE_KEY,
    LEGACY_TASK_SKILL_TRACE_KEY,
    LEGACY_TASK_FALLBACK_TRACE_KEY,
    LEGACY_TEXT_TASK_ADMISSION,
    LegacyTaskSurface,
    ResolvedModel,
    ToolExposureProfile,
)
from app.llm.contracts import TextInferenceRequest
from app.llm.facade import EmbeddedTaskInference, RustReadReplay, RustTaskRead, run_rust_task_text, run_text_inference
from app.services import execute_native_mcp_tool, list_enabled_native_mcp_definitions
from app.services.contracts import ToolCallRejectedError, ToolExecutionContext, tool_execution
from app.services.facade import can_reuse_native_read
from core import settings
from core.database import get_db_session, release_db_transaction
from core.native_runtime import RuntimeFeature, runtime_binary, runtime_supports
from core.util import as_dict
from .contracts import RUST_HARNESS_CODE
from .mcp_toolset import task_mcp_dispatch_claim
from .native_checkpoint_policy import assess_native_checkpoint
from .rust_call_recovery import TaskCallRecovery
from .rust_task_admission import plan_local_read_feature, qualify_legacy_task
from .rust_task_attachments import task_has_attachments
from .rust_task_loop import loop_can_resume, loop_checkpoint, try_task_loop
from .rust_tool_turn import run_rust_deep, rust_deep_checkpoint


RUNTIME_BINARY = (
    runtime_binary() if settings.is_dev else runtime_binary(RuntimeFeature.PRODUCTION_EMBEDDED_HARNESS)
)
_SUPPORTS_STREAMING = RUNTIME_BINARY is not None and runtime_supports(RUNTIME_BINARY, RuntimeFeature.TASK_STREAM)
_SUPPORTS_DEEP = RUNTIME_BINARY is not None and runtime_supports(RUNTIME_BINARY, RuntimeFeature.INFERENCE_RECOVERY)
_SUPPORTS_CALL_RECOVERY = RUNTIME_BINARY is not None and runtime_supports(
    RUNTIME_BINARY, RuntimeFeature.TASK_CALL_RECOVERY,
)
_MAX_TEXT_BYTES = 1024 * 1024
_HANDSHAKE_TIMEOUT = 5

async def _qualify_legacy_task(
    agent_id: int, task_id: UUID, model: ResolvedModel, task_data: Mapping[str, object],
) -> LegacyTaskSurface | None:
    return await qualify_legacy_task(agent_id, task_id, model, RUNTIME_BINARY, task_data)


RUST_HARNESS = AgentDriverSpec(
    code=RUST_HARNESS_CODE,
    label_key="agent.harnessRust",
    factory_path="app.harness.rust_driver:create_driver",
    tool_profile=ToolExposureProfile(),
    pipeline_policy=DriverPipelinePolicy(
        use_planner=RUNTIME_BINARY is not None and runtime_supports(RUNTIME_BINARY, RuntimeFeature.STRUCTURED_OUTPUT),
        execution_efforts=frozenset({"standard", "high"}), uses_llm_calls=True,
    ),
    supports_streaming=_SUPPORTS_STREAMING,
    supports_cancellation=_SUPPORTS_STREAMING,
    supports_call_recovery=_SUPPORTS_CALL_RECOVERY,
    retains_run_limits=_SUPPORTS_CALL_RECOVERY,
    transport="embedded",
    deep_model_source="galaris" if _SUPPORTS_DEEP else None,
    scoped_inference=_SUPPORTS_DEEP,
    native_voice_turns=RUNTIME_BINARY is not None and runtime_supports(
        RUNTIME_BINARY, RuntimeFeature.PRODUCTION_EMBEDDED_HARNESS,
    ),
    replaces_legacy_voice=True,
    legacy_task_admission=_qualify_legacy_task,
    checkpoint_policy_path="app.harness.rust_driver:create_checkpoint_policy",
    execution_capabilities=frozenset({"checkpoints", "resume", "normalized_usage"})
    | frozenset(("local_interrupt",) if _SUPPORTS_STREAMING else ()),
)


class _TaskReadResult(BaseModel):
    status: Literal["completed"]
    resource_uri: str
    task_status: str = Field(min_length=1, max_length=32)


class _RecordedRead(BaseModel):
    tool_name: Literal["task_get"]
    status: Literal["completed"]
    task_uri: str
    operation_id: UUID
    provider_call_id: str = Field(min_length=1, max_length=128)
    gateway_call_id: UUID
    origin: EmbeddedTaskInference
    result: _TaskReadResult


def _recorded_read(checkpoint: AgentRunCheckpoint) -> _RecordedRead | None:
    try:
        read = _RecordedRead.model_validate(checkpoint.data.get("task_read"))
    except ValidationError:
        return None
    if (checkpoint.runtime_run_id != str(read.origin.run_id)
            or read.task_uri != f"galaris://task/{read.origin.task_id}"
            or read.result.resource_uri != read.task_uri):
        return None
    return read


class RustCheckpointPolicy:
    def assess(self, checkpoint: AgentRunCheckpoint) -> CheckpointAssessment:
        if (native := assess_native_checkpoint(checkpoint)) is not None:
            return native
        if (deep := rust_deep_checkpoint(checkpoint)) is not None:
            return deep
        if loop_checkpoint(checkpoint) and loop_can_resume(checkpoint):
            if checkpoint.status == "completed" and checkpoint.result is not None and checkpoint.result.success:
                return CheckpointAssessment(state="safe")
            if checkpoint.status in {"running", "interrupted", "waiting_for_authorization"}:
                return CheckpointAssessment(state="reconcile")
        version = checkpoint.data.get("version")
        if type(version) is int and version == 1:
            if checkpoint.status == "completed" and checkpoint.result is not None and checkpoint.result.success:
                return CheckpointAssessment(state="safe")
            if checkpoint.status in {"running", "interrupted"} and _recorded_read(checkpoint) is not None:
                return CheckpointAssessment(state="reconcile")
        return CheckpointAssessment(state="unsafe", reason="The Rust run has no durable read or final result to resume.")

    def rebase(self, checkpoint: AgentRunCheckpoint) -> AgentRunCheckpoint | None:
        return None


class RustHarness:
    spec = RUST_HARNESS

    def __init__(self) -> None:
        self._active: tuple[UUID, asyncio.Task[ExecutionResult]] | None = None
        self._call_recovery = TaskCallRecovery()

    async def run(self, request: AgentRunRequest) -> ExecutionResult:
        if not self.spec.supports_cancellation:
            return await self._run(request)
        async with self._start(request) as producer:
            return await asyncio.shield(producer)

    async def _run(
        self, request: AgentRunRequest, *, on_message: Callable[[AIMessage], Awaitable[None]] | None = None,
    ) -> ExecutionResult:
        if request.deep_session_id is not None:
            return await run_rust_deep(request, RUNTIME_BINARY, on_message=on_message)
        if request.task_data.get("conversation_only") is True:
            from .conversation import run_native_voice_conversation

            return await run_native_voice_conversation(request, on_message=on_message)
        task_id, attempt_id, save = request.task_id, request.attempt_id, request.save_checkpoint
        if task_id is None or attempt_id is None or save is None:
            raise ValueError("The Rust harness requires an admitted Task attempt.")
        previous = request.resume_checkpoint
        admission = request.metadata.get("task_admission")
        guarded_admission = admission in LEGACY_NATIVE_TASK_ADMISSIONS
        surface = LegacyTaskSurface.model_validate({
            "reads": request.metadata.get(LEGACY_TASK_CATALOGUE_TRACE_KEY),
            "fallback_sha256": request.metadata.get(LEGACY_TASK_FALLBACK_TRACE_KEY),
            "attachment_sha256": request.metadata.get(LEGACY_TASK_ATTACHMENT_TRACE_KEY),
            "skill_sha256": request.metadata.get(LEGACY_TASK_SKILL_TRACE_KEY),
        }) if guarded_admission else LegacyTaskSurface()
        if guarded_admission and (surface.reads is not None or surface.skill_sha256 is not None) != (
            admission == LEGACY_LOCAL_READ_TASK_ADMISSION
        ):
            raise HarnessCheckpointError("The admitted Task tool catalogue does not match its saved route.")
        if previous is not None:
            if (previous.driver_code != self.spec.code or previous.runtime_run_id != str(request.run_id)
                    or not (await asyncio.to_thread(RustCheckpointPolicy().assess, previous)).resumable):
                raise HarnessCheckpointError("The Rust harness cannot resume this checkpoint.")
            if guarded_admission and not loop_checkpoint(previous):
                raise HarnessCheckpointError("The admitted native Task requires its original journal.")
            if previous.status == "completed" and previous.result is not None and not loop_checkpoint(previous):
                return previous.result.model_copy(deep=True)
        binary = RUNTIME_BINARY
        if binary is None:
            raise RuntimeError("The Rust runtime is unavailable.")
        if guarded_admission:
            if surface.skill_sha256 is not None and surface.reads is not None:
                required = (
                    plan_local_read_feature(surface.reads.names)
                    if request.metadata.get(LEGACY_PLAN_RELEASE_TRACE_KEY)
                    else RuntimeFeature.LEGACY_GALARIS_SKILL_LOCAL_READ_TASK_ADMISSION
                )
            elif surface.skill_sha256 is not None:
                required = RuntimeFeature.LEGACY_GALARIS_SKILL_TASK_ADMISSION
            else:
                required = (RuntimeFeature.LEGACY_LOCAL_READ_TASK_ADMISSION_CAS if surface.reads is not None
                            else RuntimeFeature.LEGACY_TEXT_TASK_ADMISSION_CAS)
            if not runtime_supports(binary, required):
                raise HarnessCheckpointError("The admitted native Task surface needs the current run writer.")
            if (request.conversation_history or request.attachments
                    or task_has_attachments(request) != (surface.attachment_sha256 is not None)):
                raise HarnessCheckpointError("The admitted native Task manifest or history changed.")
            if previous is None:
                live = await qualify_legacy_task(request.agent_id, task_id, request.model, binary, request.task_data)
                if live != surface:
                    raise HarnessCheckpointError("The admitted native Task catalogue changed before execution.")

        origin = EmbeddedTaskInference(
            agent_id=request.agent_id, task_id=task_id, attempt_id=attempt_id, run_id=request.run_id,
            model_id=request.model.id, model_code=request.model.code,
            executor_profile_effort=request.model.executor_profile_effort,
            reasoning_effort=request.model.reasoning_effort,
        )
        native_loop = await try_task_loop(
            request, origin, binary, on_message=on_message,
            call_recovery=self._call_recovery if self.spec.supports_call_recovery and not guarded_admission else None,
            text_admission=admission == LEGACY_TEXT_TASK_ADMISSION, read_admission=surface.reads,
            fallback_admission=surface.fallback_sha256,
            attachment_admission=surface.attachment_sha256,
            skill_admission=surface.skill_sha256,
        )
        if native_loop is not None:
            return native_loop
        if guarded_admission:
            raise HarnessCheckpointError("The admitted native Task loop is unavailable.")
        if task_has_attachments(request):
            return ExecutionResult(prompt=request.objective, success=False, failure=HarnessFailure(
                code="configuration", retry="never", effects="none",
                message="The admitted native Task route does not support attachments.",
            ))
        replay = None
        if previous is not None:
            read = _recorded_read(previous)
            if (read is None or not runtime_supports(binary, RuntimeFeature.TASK_READ)
                    or read.origin.model_copy(update={"attempt_id": origin.attempt_id}) != origin):
                raise HarnessCheckpointError("The recorded Rust read belongs to a different Task run or model.")
            await origin.authorize()
            if not await can_reuse_native_read(
                origin.agent_id, task_id, "task_get", {"task_id": read.task_uri}, read.operation_id,
            ):
                raise HarnessCheckpointError("Galaris cannot reuse the recorded Task read under its current permissions.")
            replay = RustReadReplay(read.gateway_call_id, read.provider_call_id, read.result.model_dump())
        prompt = await executor_service.build_task_prompt(request) if replay is None else ""
        system_prompt = (
            request.executor_system_prompt
            + "\n\nThis task has text output only. If an external action or resource is required, state that limitation. "
              "Never claim to have performed an external action."
        )
        checkpoint_data: dict[str, object] = {"version": 1} if previous is None else dict(previous.data)

        async def invoke_read(gateway_call_id: UUID, provider_call_id: str, task_uri: str) -> dict[str, object]:
            operation_id = uuid4()
            effect = {"operation_id": str(operation_id), "provider_call_id": provider_call_id,
                      "gateway_call_id": str(gateway_call_id), "origin": origin.model_dump(mode="json"),
                      "tool_name": "task_get", "task_uri": task_uri, "status": "started"}
            checkpoint_data["task_read"] = dict(effect)
            await save(AgentRunCheckpoint(self.spec.code, str(request.run_id), "running", data=dict(checkpoint_data)))
            receipt = await _read_current_task(origin, task_uri, operation_id)
            checkpoint_data["task_read"] = {**effect, "status": receipt["status"], "result": receipt}
            await save(AgentRunCheckpoint(self.spec.code, str(request.run_id), "running", data=dict(checkpoint_data)))
            return receipt

        if previous is None:
            await save(AgentRunCheckpoint(self.spec.code, str(request.run_id), "running", data=dict(checkpoint_data)))
        answer = None
        if runtime_supports(binary, RuntimeFeature.CHAT):
            from .task_tool_scope import task_tool_scope

            read_tool = None
            scope = task_tool_scope(request)
            if (runtime_supports(binary, RuntimeFeature.TASK_READ) and re.search(r"\btask_get\b", request.objective)
                    and "task_get" not in scope.excluded_names
                    and (scope.eager_names is None or "task_get" in scope.eager_names)):
                definitions = await list_enabled_native_mcp_definitions(
                    origin.agent_id, runtime="internal", task_id=task_id, allowed_tool_names={"task_get"},
                )
                if any(tool.effect_policy == "read" for tool in definitions):
                    task_uri = f"galaris://task/{task_id}"
                    read_tool = RustTaskRead(task_uri, {
                        "type": "function",
                        "function": {
                            "name": "task_get", "description": "Read the operational status of your current Task.",
                            "parameters": {
                                "type": "object", "properties": {"task_id": {"type": "string", "enum": [task_uri]}},
                                "required": ["task_id"], "additionalProperties": False,
                            },
                        },
                    }, invoke_read)
            answer = await run_rust_task_text(
                origin, prompt=prompt, system_prompt=system_prompt, binary=binary, read_tool=read_tool,
                replay=replay, on_message=on_message if _SUPPORTS_STREAMING else None,
            )
        if answer is None:
            if replay is not None:
                raise HarnessCheckpointError("The recorded Rust read requires its original inference route.")
            system_prompt += "\nNo tools are available."
            if runtime_supports(binary, RuntimeFeature.TEXT_WIRE):
                answer, _ = await _infer_standalone_text(
                    origin, prompt=prompt, system_prompt=system_prompt, native_wire=True,
                )
            else:
                answer = await self._run_legacy_text_confirmation(
                    binary, origin, prompt=prompt, system_prompt=system_prompt,
                )
                answer.metadata.setdefault("inference_backend", "pydantic_ai")
        result = ExecutionResult.model_validate(answer.model_dump())
        if not result.success:
            result.failure = HarnessFailure(
                code="protocol", retry="never", effects="none", message="The provider did not return a complete text answer.",
            )
            return result
        await save(AgentRunCheckpoint(self.spec.code, str(request.run_id), "completed", result, dict(checkpoint_data)))
        return result

    async def _run_legacy_text_confirmation(
        self, binary: Path, origin: EmbeddedTaskInference, *, prompt: str, system_prompt: str,
    ) -> AIResult:
        """Keep the old binary handshake only for images without the text wire codec."""
        await release_db_transaction()
        process = await asyncio.create_subprocess_exec(
            str(binary), stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, env={},
        )
        assert process.stdin is not None and process.stdout is not None
        try:
            async with asyncio.timeout(_HANDSHAKE_TIMEOUT):
                if await process.stdout.readline() != b"infer\n":
                    raise RuntimeError("The Rust harness did not request inference.")
            answer, payload = await _infer_standalone_text(origin, prompt=prompt, system_prompt=system_prompt)
            async with asyncio.timeout(_HANDSHAKE_TIMEOUT):
                process.stdin.write(payload)
                await process.stdin.drain()
                process.stdin.close()
                if await process.stdout.readline() != b"complete\n":
                    raise RuntimeError("The Rust harness rejected the inference result.")
                if await process.stdout.readexactly(len(payload)) != payload or await process.stdout.read(1):
                    raise RuntimeError("The Rust harness returned an invalid completion.")
                if await process.wait() != 0:
                    raise RuntimeError("The Rust harness failed after inference.")
            return answer
        finally:
            if process.returncode is None:
                try:
                    process.kill()
                except ProcessLookupError:
                    pass
                await process.wait()

    @asynccontextmanager
    async def _start(
        self, request: AgentRunRequest, *, on_message: Callable[[AIMessage], Awaitable[None]] | None = None,
    ) -> AsyncGenerator[asyncio.Task[ExecutionResult]]:
        async def produce() -> ExecutionResult:
            # The consuming facade may access its database session between events.
            async with get_db_session():
                return await self._run(request, on_message=on_message)

        await release_db_transaction()
        if self._active is not None:
            raise RuntimeError("The Rust driver already owns an active run.")
        producer = asyncio.create_task(produce())
        self._active = (request.run_id, producer)
        try:
            yield producer
        finally:
            if not producer.done() and not producer.cancelling():
                producer.cancel()
            try:
                await asyncio.shield(asyncio.gather(producer, return_exceptions=True))
            finally:
                self._active = None

    async def stream(self, request: AgentRunRequest) -> AsyncIterator[AgentEvent]:
        queue: asyncio.Queue[AIMessage | None] = asyncio.Queue(maxsize=1)

        def wake_consumer(_: asyncio.Task[ExecutionResult]) -> None:
            # A waiting reader must wake on cancellation too. A full queue
            # already has an event for the reader, which it should keep.
            if queue.empty():
                queue.put_nowait(None)

        async with self._start(request, on_message=queue.put) as producer:
            producer.add_done_callback(wake_consumer)
            while not producer.done() or not queue.empty():
                message = await queue.get()
                if message is None:
                    break
                yield AgentEvent.from_message(message)
            result = await producer
        yield AgentEvent.from_result(result)

    async def cancel(self, run_id: UUID) -> None:
        await self.request_cancellation(run_id)

    async def request_call_recovery(self, run_id: UUID) -> bool:
        active = self._active
        if active is None or active[0] != run_id or active[1].cancelling() or active[1].done():
            return False
        return await self._call_recovery.request()

    async def request_cancellation(self, run_id: UUID) -> HarnessCancellationReceipt:
        active = self._active
        if active is None or active[0] != run_id or active[1].done():
            return HarnessCancellationReceipt(run_id=run_id, scope="local", state="unknown")
        _, producer = active
        if not producer.cancelling():
            producer.cancel()
        await asyncio.shield(asyncio.gather(producer, return_exceptions=True))
        return HarnessCancellationReceipt(
            run_id=run_id, scope="local", state="confirmed" if producer.cancelled() else "unknown",
        )


async def _infer_standalone_text(
    origin: EmbeddedTaskInference, *, prompt: str, system_prompt: str, native_wire: bool = False,
) -> tuple[AIResult, bytes]:
    await origin.authorize(model_loop=True)
    await release_db_transaction()
    answer = await run_text_inference(TextInferenceRequest(
        llm_id=origin.model_id, agent_id=origin.agent_id, task_id=origin.task_id, agent_run_id=origin.run_id,
        prompt=prompt, system_prompt=system_prompt, request_limit=1, purpose=origin.purpose,
        reasoning_effort=origin.reasoning_effort, correlation_ref=origin.correlation_ref,
        allow_profile_fallback=False, profile_fallback_resolved=True, rust_text_wire=native_wire,
    ))
    payload = answer.result.encode("utf-8")
    if not answer.success or not payload or len(payload) > _MAX_TEXT_BYTES or (native_wire and not answer.result.strip()):
        raise RuntimeError("The Rust harness received an invalid inference result.")
    return answer, payload


async def _read_current_task(origin: EmbeddedTaskInference, task_uri: str, operation_id: UUID) -> dict[str, object]:
    if task_uri != f"galaris://task/{origin.task_id}":
        return {"status": "rejected", "error": "Only the current Task can be read."}
    execution = ToolExecutionContext(
        operation_id, "task_get", track_mcp_dispatch=True, durable_mcp_receipt=True, require_read_only=True,
    )
    await release_db_transaction()
    try:
        with tool_execution(execution):
            value: object = await execute_native_mcp_tool(
                origin.agent_id, runtime="internal", task_id=origin.task_id,
                tool_name="task_get", arguments={"task_id": task_uri}, enabled_read_only=True,
                resources={"claim_mcp_dispatch": task_mcp_dispatch_claim(origin)},
            )
    except (PermissionError, ToolCallRejectedError):
        return {"status": "rejected", "error": "Galaris did not authorize the Task read."}
    payload = as_dict(value)
    if payload.get("resource_uri") != task_uri or not isinstance(task_status := payload.get("status"), str):
        return {"status": "rejected", "error": "Galaris could not confirm the Task read."}
    return {"status": "completed", "resource_uri": task_uri, "task_status": task_status}


def create_driver() -> RustHarness:
    return RustHarness()


def create_checkpoint_policy() -> RustCheckpointPolicy:
    return RustCheckpointPolicy()


if RUNTIME_BINARY is not None:
    register_driver_spec(RUST_HARNESS)
