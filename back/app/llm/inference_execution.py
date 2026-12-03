"""Autonomous inference execution roots and short database transactions."""

from __future__ import annotations

import asyncio
import anyio
from collections.abc import AsyncGenerator, Awaitable, Callable
from contextlib import aclosing, asynccontextmanager, suppress, nullcontext
from contextvars import Context
from dataclasses import asdict, replace
from datetime import datetime, timezone
from hashlib import sha256
import json
from typing import TypeVar
from uuid import UUID, uuid4, uuid5

from loguru import logger

from app.agent.contracts import AIMessage, AIResult
from core.database import get_db_session
from core.user import get_current_token_label, get_current_user_id
from . import call_admission, call_lifecycle, inference_lifecycle, inference_reader, inference_store, inference_notifications as notifications
from . import provider_scheduler
from .call_capture import inference_owner
from .inference_journal import attempt_journal
from .inference_transcript import decode_transcript
from .inference_transport import committed
from .subscription_policy import LLMExecutionAuthority
from .contracts import (
    InferenceAction,
    InferenceCommand,
    InferenceRead,
    InferenceRunEvent,
    TextInferenceRequest,
    InferenceRequest,
    StructuredInferenceRequest,
    StructuredInferenceResult,
    ProtocolInferenceRequest,
    DecisionInferenceRequest,
    InferenceProfileSelection,
)
from .correlation import current_llm_correlation_ref, deep_inference_scope, llm_correlation_scope
from .decision_contracts import DecisionResult
from .purposes import LLMCallPurpose

T = TypeVar("T")
_worker: asyncio.Task[None] | None = None
_executions: dict[UUID, asyncio.Task[None]] = {}
_admissions: dict[UUID, tuple[provider_scheduler.Ticket, datetime | None]] = {}
HEARTBEAT_SECONDS = inference_store.LEASE_SECONDS / 6
_TASK_PLANNING_PURPOSES = frozenset({
    LLMCallPurpose.AGENT_PLANNING, LLMCallPurpose.AGENT_PLANNING_RECOVERY, LLMCallPurpose.AGENT_SYNTHESIS,
})


async def transaction(action: Callable[[], Awaitable[T]]) -> T:
    async def writer() -> T:
        async with get_db_session():
            return await action()

    task = asyncio.create_task(writer())
    try:
        return await asyncio.shield(task)
    except asyncio.CancelledError:
        with anyio.CancelScope(shield=True):
            await asyncio.shield(task)
        raise


async def read(inference_id: UUID) -> InferenceRead:
    return await inference_reader.snapshot(inference_id)


async def _planning_identity(
    request: InferenceRequest, authority: LLMExecutionAuthority | None, operation: str,
) -> tuple[UUID, bool]:
    if (not isinstance(request, StructuredInferenceRequest) or request.purpose not in _TASK_PLANNING_PURPOSES
            or request.task_id is None or request.agent_id is None):
        raise ValueError("Only a live Task planning request can reuse a planning inference.")
    # Bind the actual prompt and current model, profile fallback, validated
    # output contract and trusted requester, not the ephemeral Task lease.
    # The identifier is a digest, so this adds no copy of private prompt data.
    fingerprint = sha256(json.dumps({
        "operation": operation,
        "request": request.model_dump(mode="json"),
        "authority": asdict(authority) if authority is not None else None,
    }, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()).hexdigest()
    key = uuid5(request.task_id, f"galaris:task-planning:v1:{fingerprint}")
    while True:
        try:
            existing = await read(key)
        except LookupError:
            return key, False
        if existing.request != request:
            raise ValueError("The durable planning inference belongs to a different request.")
        if existing.status not in {"failed", "stopped", "interrupted"}:
            return key, True
        # A committed failure remains immutable. A subsequent scheduler entry
        # may retry, and can itself recover a committed result without rebilling.
        key = uuid5(key, "galaris:task-planning:retry")


async def submit(
    request: InferenceRequest, *, inference_id: UUID | None = None, prepared: bool = False,
    profile_selection: InferenceProfileSelection | None = None,
    planning_resume: tuple[str, Callable[[UUID], None]] | None = None,
) -> UUID:
    # Resolve before admission; subsequent attempts use the frozen explicit effort.
    from .llm_service import get_agent_fallback_model, get_llm, get_profile_fallback_model
    from .profile_route import ProfileFallbackRoute
    from .structured_service import resolve_reasoning_effort
    from .subscription_policy import (
        current_execution_authority,
        allows_automatic_subscription_fallback,
        enforce_subscription_access,
        SubscriptionAccessError,
    )

    async def check_budget() -> None:
        from .budget import check_context_budget
        from .models import LLMCall

        await check_context_budget(LLMCall(
            task_id=request.task_id, conversation_round_id=request.conversation_round_id,
            process_run_id=request.process_run_id,
            deep_session_id=request.deep_session_id if isinstance(request, ProtocolInferenceRequest) else None,
        ), get_current_user_id())

    async def resolve_parameters() -> tuple[InferenceRequest, LLMExecutionAuthority | None]:
        if not prepared and planning_resume is None:
            await check_budget()
        if isinstance(request, StructuredInferenceRequest):
            from .output_registry import resolve

            resolve(request.output)
        llm = await get_llm(request.llm_id)
        if llm is None:
            raise LookupError("LLM not found.")
        resolved = request.model_copy(deep=True)
        fallback = None
        if isinstance(resolved, (TextInferenceRequest, StructuredInferenceRequest)):
            # Callers cannot supply their own fallback route.
            resolved.profile_fallback = None
            resolved.profile_fallback_llm_id = None
            resolved.profile_fallback_reasoning_effort = None
            if resolved.allow_profile_fallback and profile_selection is not None:
                fallback = await get_profile_fallback_model(
                    profile_selection.profile_id, llm.id, model_field=profile_selection.model_field,
                    fallback_profile_id=profile_selection.fallback_profile_id,
                )
            elif resolved.allow_profile_fallback:
                fallback = await get_agent_fallback_model(
                    resolved.agent_id, llm.id, model_field=resolved.model_field, purpose=resolved.purpose,
                )
            resolved.profile_fallback_resolved = True
        try:
            requester = await enforce_subscription_access(
                llm.provider, task_id=request.task_id,
                conversation_round_id=request.conversation_round_id, process_run_id=request.process_run_id,
            )
        except SubscriptionAccessError as exc:
            if fallback is None or not allows_automatic_subscription_fallback(fallback[1]):
                raise
            profile_id, secondary, effort = fallback
            requester = await enforce_subscription_access(
                secondary.provider, task_id=request.task_id,
                conversation_round_id=request.conversation_round_id, process_run_id=request.process_run_id,
            )
            resolved.llm_id = secondary.id
            resolved.reasoning_effort = effort
            resolved.profile_fallback = ProfileFallbackRoute(
                profile_id=profile_id, from_llm_id=llm.id, reason=f"{type(exc).__name__}: {exc}",
            )
        else:
            if fallback is not None:
                profile_id, secondary, effort = fallback
                resolved.profile_fallback = ProfileFallbackRoute(profile_id=profile_id)
                resolved.profile_fallback_llm_id = secondary.id
                resolved.profile_fallback_reasoning_effort = effort
        if isinstance(resolved, TextInferenceRequest):
            from .rust_text import openai_text_truncation, text_wire_available

            resolved.rust_text_wire = text_wire_available(resolved.parameters)
            # Keep the SDK spelling and don't opt an older worker into the
            # generic text renderer, which would drop this Responses option.
            resolved.rust_text_truncation = openai_text_truncation(resolved, llm) is not None
        if isinstance(resolved, StructuredInferenceRequest):
            # Select the physical transport for each admitted model, including fallback.
            resolved.rust_transport_llm_ids = ()
            resolved.rust_dispatch = False
            resolved.rust_planner = False
            resolved.rust_structured_wire = False
            resolved.rust_responses_truncation = False
            from .rust_structured import PLANNER_PURPOSES, dispatch_available, planner_available
            from .rust_structured_provider import (
                anthropic_chat_stop_sequences, generic_output_available, groq_serial_output,
                openai_serial_output, responses_truncation, structured_wire_available,
            )

            if (
                resolved.purpose == LLMCallPurpose.AGENT_DISPATCH
                and (resolved.task_id is not None or resolved.conversation_round_id is not None)
            ) or (resolved.purpose in PLANNER_PURPOSES and resolved.task_id is not None):
                from .rust_chat import rust_protocol_transport_available

                candidates = (llm, fallback[1]) if fallback is not None else (llm,)
                admitted_models = {resolved.llm_id, resolved.profile_fallback_llm_id}
                resolved.rust_transport_llm_ids = tuple(
                    model.id for model in candidates
                    if model.id in admitted_models and rust_protocol_transport_available(model)
                )
                resolved.rust_dispatch = dispatch_available(resolved)
                resolved.rust_planner = planner_available(resolved)
                resolved.rust_structured_wire = structured_wire_available(resolved, candidates)
            resolved.rust_generic_output = not resolved.rust_structured_wire and generic_output_available(resolved)
            # Keep the original SDK spelling and don't opt older workers into
            # generic output if they cannot project the stop option to Chat.
            resolved.rust_anthropic_chat_stop = anthropic_chat_stop_sequences(resolved, llm) is not None
            resolved.rust_groq_serial_output = groq_serial_output(
                resolved, llm, secondary=fallback[1] if fallback is not None else None,
            )
            if openai_serial_output(resolved, llm):
                # The generic renderer already has serial-tool semantics. Natively
                # transport the same frozen request without inventing a new flag.
                resolved.rust_generic_output = True
                resolved.rust_transport_llm_ids = (llm.id,)
            if responses_truncation(resolved, llm) is not None:
                # Persist separately. An older worker can retain the legacy
                # parameter spelling, rather than silently dropping the option.
                resolved.rust_responses_truncation = True
                resolved.rust_transport_llm_ids = (llm.id,)
        authority = current_execution_authority()
        requester = (
            requester
            or get_current_user_id()
            or (authority.requester_user_id if authority else None)
        )
        if authority is not None:
            authority = replace(authority, requester_user_id=requester)
        elif requester is not None:
            authority = LLMExecutionAuthority(requester_user_id=requester)
        api_token_label = await get_current_token_label()
        if api_token_label is not None and authority is not None:
            authority = replace(authority, api_token_label=api_token_label)
        if isinstance(resolved, DecisionInferenceRequest):
            from .decision_binding import model_binding

            resolved.model_bindings = {str(llm.id): model_binding(llm)}
            resolved.fallback_decision_llm_id = None
            if profile_selection is not None and resolved.allow_profile_fallback:
                decision_fallback = await get_profile_fallback_model(
                    profile_selection.profile_id, llm.id, model_field=profile_selection.model_field,
                    fallback_profile_id=profile_selection.fallback_profile_id,
                )
                if decision_fallback is not None:
                    _, secondary, _ = decision_fallback
                    resolved.fallback_decision_llm_id = secondary.id
                    resolved.model_bindings[str(secondary.id)] = model_binding(secondary)
            if resolved.allow_text_fallback and resolved.fallback_llm_id is not None:
                fallback = await get_llm(resolved.fallback_llm_id)
                if fallback is None:
                    raise LookupError("Decision fallback model not found.")
                resolved.model_bindings[str(fallback.id)] = model_binding(fallback)
        resolved.correlation_ref = request.correlation_ref or current_llm_correlation_ref()
        if (profile_selection is None and request.model_field is not None and request.reasoning_effort is None
                and resolved.llm_id == request.llm_id):
            resolved.reasoning_effort = await resolve_reasoning_effort(
                request.model_field, request.agent_id
            )
        return resolved, authority

    async def admit() -> UUID:
        async with get_db_session():
            resolved, authority = await resolve_parameters()
        key = inference_id
        if planning_resume is not None:
            if key is not None or prepared:
                raise ValueError("A resumed planning inference owns its own identity and admission.")
            operation, remember_identity = planning_resume
            key, existing = await _planning_identity(resolved, authority, operation)
            remember_identity(key)
            if existing:
                return key
            # Re-reading an already completed plan must not require new funds.
            async with get_db_session():
                await check_budget()
        return await inference_lifecycle.create(
            resolved, inference_id=key, authority=authority, prepared=prepared,
        )

    key = await committed(admit)
    if not prepared:
        await start()
    return key


async def run_text(request: TextInferenceRequest) -> StructuredInferenceResult[str]:
    return await _run(request, lambda result: result.result)


async def run_decision(request: DecisionInferenceRequest) -> StructuredInferenceResult[DecisionResult]:
    return await _run(request, lambda result: DecisionResult.model_validate(result.structured_output))


async def run_structured(
    request: StructuredInferenceRequest, output_type: type[T], *, task_planning_operation: str | None = None,
) -> StructuredInferenceResult[T]:
    from pydantic import TypeAdapter

    adapter = TypeAdapter(output_type)
    return await _run(
        request, lambda result: adapter.validate_python(result.structured_output),
        task_planning_operation=task_planning_operation,
    )


async def _run(
    request: InferenceRequest, decode: Callable[[AIResult], T], *, task_planning_operation: str | None = None,
) -> StructuredInferenceResult[T]:
    """Compatibility adapter for the Lab pilot's existing synchronous contract."""
    from core.util import as_dict
    from .budget import BudgetUnavailable

    async with completed_inference(request, task_planning_operation=task_planning_operation) as (key, result):
        if not result.success:
            budget_error = result.metadata.get("inference_budget")
            if isinstance(budget_error, dict):
                raise BudgetUnavailable([], detail=as_dict(budget_error))
            raise RuntimeError(str(result.metadata.get("error", "Inference did not complete.")))
        snapshot = await read(key)
        for field in ("wire_messages", "sdk_messages"):
            if field in result.metadata:
                transcript = decode_transcript(result.metadata[field])
                break
        else:
            transcript = await inference_reader.transcript(key, snapshot.attempts[-1].id)
        return StructuredInferenceResult(output=decode(result), cost=snapshot.cost, messages=transcript)


@asynccontextmanager
async def completed_inference(
    request: InferenceRequest, *, on_message: Callable[[AIMessage], None] | None = None,
    task_planning_operation: str | None = None,
) -> AsyncGenerator[tuple[UUID, AIResult]]:
    """Wait for the admitted operation and acknowledge cancellation before returning."""
    from .accounting_scope import record_persisted_call_cost

    key = None if task_planning_operation is not None else uuid4()

    def remember(identity: UUID) -> None:
        nonlocal key
        key = identity

    try:
        key = await submit(
            request, inference_id=key,
            planning_resume=(task_planning_operation, remember) if task_planning_operation is not None else None,
        )
        while True:
            with notifications.subscribe("changes", key) as changed:
                snapshot = await read(key)
                if snapshot.status == "paused":
                    await notifications.wait(changed)
                    continue
            paused = False
            async with aclosing(events(key, attempt_id=snapshot.attempts[-1].id)) as stream:
                async for event in stream:
                    if on_message is not None and event.message is not None:
                        on_message(event.message)
                    if event.result is None:
                        continue
                    if (not event.result.success and event.result.metadata.get("inference_status") == "paused"
                            and (await read(key)).status != "stopped"):
                        paused = True
                        break
                    yield key, event.result
                    return
            if not paused:
                raise RuntimeError("The inference journal has no terminal result.")
    except asyncio.CancelledError:
        if key is not None:
            with anyio.CancelScope(shield=True):
                with suppress(LookupError, ValueError):
                    await command(key, "stop", uuid4())
                    async for _ in events(key):
                        pass
        raise
    finally:
        if key is not None:
            with anyio.CancelScope(shield=True):
                with suppress(LookupError):
                    # Preserve the attribution even if the caller was cancelled
                    # while the original operation was still being admitted.
                    admitted_key = key
                    costs = await transaction(lambda: inference_store.execution_costs(admitted_key))
                    for call_id, cost in costs.items():
                        record_persisted_call_cost(call_id, cost)


async def command(
    inference_id: UUID, action: InferenceAction, command_id: UUID, *, expected_revision: int | None = None,
) -> InferenceCommand:
    result = await inference_lifecycle.command(inference_id, action, command_id, expected_revision=expected_revision)
    if action in {"start", "resume", "replay"}:
        await start()
    return result


async def events(
    inference_id: UUID, *, attempt_id: UUID | None = None, after_sequence: int = 0
) -> AsyncGenerator[InferenceRunEvent]:
    cursor = after_sequence
    with notifications.subscribe("messages", inference_id) as changed:
        while True:
            changed.clear()
            attempt_id, status, batch = await inference_reader.messages(inference_id, attempt_id, cursor)
            for event in batch:
                cursor = event.sequence
                yield event
                if event.kind == "result":
                    return
            if status in inference_store.TERMINAL_ATTEMPTS and not batch:
                return
            if not batch:
                await notifications.wait(changed)


async def execute(inference_id: UUID, permit: provider_scheduler.Permit | None = None) -> None:
    try:
        with provider_scheduler.reserved(permit):
            await _execute_admitted(inference_id)
    finally:
        if permit is not None:
            permit.release()


async def _execute_admitted(inference_id: UUID) -> None:
    claimed = await inference_lifecycle.claim(inference_id)
    if claimed is None:
        return
    owner, authority = claimed
    snapshot = await read(inference_id)
    partial = AIResult(prompt=snapshot.request.prompt, system_prompt=snapshot.request.system_prompt)

    async def invoke() -> AIResult:
        from .inference_facade import run_inference
        from .inference_compatibility import worker_execution_request
        from .structured_service import reasoning_effort_scope
        from .reasoning import normalize_reasoning_effort
        from .subscription_policy import llm_execution_scope
        from .profile_route import fallback_route_scope

        token = inference_owner.set(owner)
        try:
            async with get_db_session(), attempt_journal(owner):
                with (
                    fallback_route_scope(snapshot.request.profile_fallback),
                    reasoning_effort_scope(
                        normalize_reasoning_effort(snapshot.request.reasoning_effort, strict=True)
                    ),
                    llm_correlation_scope(snapshot.request.correlation_ref)
                    if snapshot.request.correlation_ref
                    else nullcontext(),
                    deep_inference_scope(snapshot.request.deep_session_id)
                    if isinstance(snapshot.request, ProtocolInferenceRequest) and snapshot.request.deep_session_id is not None
                    else nullcontext(),
                    llm_execution_scope(
                        requester_user_id=authority.requester_user_id,
                        source_kind=authority.source_kind,
                        source_id=authority.source_id,
                        messenger_origin=authority.messenger_origin,
                        api_token_label=authority.api_token_label,
                    ),
                ):

                    async def receive(event: object) -> None:
                        from .contracts import InferenceEvent

                        if isinstance(event, InferenceEvent) and event.message is not None:
                            partial.add_message(event.message.model_copy(deep=True))

                    if isinstance(snapshot.request, ProtocolInferenceRequest):
                        from .protocol_inference import run_protocol

                        return await run_protocol(snapshot.request, on_event=receive)
                    if isinstance(snapshot.request, DecisionInferenceRequest):
                        from .decision_service import execute_decision

                        return await execute_decision(snapshot.request, on_event=receive)
                    return await run_inference(await worker_execution_request(snapshot, owner.attempt_id), on_event=receive)
        finally:
            inference_owner.reset(token)

    task = asyncio.create_task(invoke(), name=f"inference-attempt:{owner.attempt_id}")
    result = partial
    interrupted = False
    lost = False
    try:
        with notifications.subscribe("control", inference_id) as control:
            while True:
                # Register/clear before checking durable state: a command may
                # commit during that check, before we start waiting.
                control.clear()
                status = await inference_lifecycle.heartbeat(owner)
                if status in {"pausing", "stopping", "expired"}:
                    if status == "expired":
                        partial.metadata.update(error="Inference deadline exceeded.", deadline_exceeded=True)
                    task.cancel()
                    break
                if task.done():
                    break
                command_wait = asyncio.create_task(control.wait())
                try:
                    remaining = (snapshot.deadline_at - datetime.now(timezone.utc)).total_seconds() if snapshot.deadline_at else HEARTBEAT_SECONDS
                    await asyncio.wait(
                        {task, command_wait}, timeout=max(0, min(HEARTBEAT_SECONDS, remaining)),
                        return_when=asyncio.FIRST_COMPLETED,
                    )
                finally:
                    command_wait.cancel()
                    await asyncio.gather(command_wait, return_exceptions=True)
        result = await task
    except inference_store.LostInferenceLease:
        lost = True
    except asyncio.CancelledError:
        interrupted = True
        result.success = False
        result.metadata.setdefault("error", "Inference execution interrupted.")
        interrupted = not bool(result.metadata.get("deadline_exceeded"))
    except Exception as exc:
        result.success = False
        result.metadata["error"] = str(exc)
        from .budget import BudgetUnavailable
        if isinstance(exc, BudgetUnavailable):
            result.metadata["inference_budget"] = exc.detail()
    finally:
        if not task.done():
            task.cancel()
        with suppress(asyncio.CancelledError, Exception):
            await task
        if not lost:
            with suppress(inference_store.LostInferenceLease):
                await inference_lifecycle.finish(owner, result, interrupted=interrupted)


async def _loop() -> None:
    try:
        with notifications.subscribe("work") as work:
            loop = asyncio.get_running_loop()
            recover_at = 0.0
            while True:
                work.clear()
                if loop.time() >= recover_at:
                    recovered = await inference_lifecycle.recover_expired()
                    # A restart can leave more than one recovery page. Drain it
                    # without adding a reconciliation delay between every page.
                    recover_at = loop.time() + (
                        0.0 if recovered == inference_store.RECOVERY_BATCH_SIZE
                        else notifications.RECONCILE_SECONDS
                    )
                for key, task in list(_executions.items()):
                    if task.done():
                        try:
                            task.result()
                        except asyncio.CancelledError:
                            pass
                        except Exception:
                            logger.exception("Inference execution root failed for {}", key)
                        del _executions[key]
                # Drain bounded pages without waiting for the reconciliation
                # timer; exclude roots whose claim has not committed yet.
                queued = await inference_lifecycle.queued_admissions(tuple(_admissions))
                for key, (ticket, _) in list(_admissions.items()):
                    if key not in queued:
                        provider_scheduler.get_scheduler().cancel(ticket)
                        del _admissions[key]
                    elif ticket.future.done():
                        permit = ticket.future.result()
                        task = asyncio.create_task(execute(key, permit), name=f"inference:{key}")
                        _executions[key] = task
                        del _admissions[key]
                        def admitted_done(done: asyncio.Task[None], held: provider_scheduler.Permit = permit) -> None:
                            held.release()
                            _execution_done(done)
                        task.add_done_callback(admitted_done)
                pending = await inference_reader.pending((*_executions, *_admissions))
                for admission in pending:
                    key = admission.id
                    if admission.provider_id is not None:
                        ticket = provider_scheduler.get_scheduler().enqueue(
                            admission.provider_id, admission.limit, admission.context.priority,
                            owner=admission.context.owner, requester=admission.context.requester,
                            mission=admission.context.mission,
                        )
                        ticket.future.add_done_callback(lambda _: notifications.notify("work"))
                        _admissions[key] = ticket, admission.deadline_at
                        continue
                    task = asyncio.create_task(
                        execute(key), name=f"inference:{key}"
                    )
                    _executions[key] = task
                    task.add_done_callback(_execution_done)
                if len(pending) == inference_store.PENDING_BATCH_SIZE:
                    continue
                delays = [max(0.0, recover_at - loop.time())]
                now = datetime.now(timezone.utc)
                delays.extend(max(0.0, (expiry - now).total_seconds()) for _, expiry in _admissions.values() if expiry)
                await notifications.wait(work, timeout=min(delays))
    finally:
        for ticket, _ in _admissions.values():
            provider_scheduler.get_scheduler().cancel(ticket)
        _admissions.clear()
        tasks = list(_executions.values())
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        _executions.clear()


def _execution_done(task: asyncio.Task[None]) -> None:
    # A failed claim must not create an immediate, unbounded retry loop. The
    # periodic reconciliation will retry it. Successful roots free their slot
    # immediately, including a resume racing with the old root's finalization.
    if not task.cancelled() and task.exception() is None:
        notifications.notify("work")


async def start() -> None:
    global _worker
    if _worker is None or _worker.done():
        call_admission.start()
        call_lifecycle.start()
        inference_lifecycle.start()
        inference_reader.start()
        _worker = asyncio.create_task(_loop(), name="llm-inference-worker", context=Context())


async def stop() -> None:
    global _worker
    worker, _worker = _worker, None
    try:
        if worker is not None:
            worker.cancel()
            with suppress(asyncio.CancelledError):
                await worker
    finally:
        try:
            await inference_lifecycle.stop()
        finally:
            try:
                await inference_reader.stop()
            finally:
                try:
                    await call_admission.stop()
                finally:
                    await call_lifecycle.stop()


def is_running() -> bool:
    return _worker is not None and not _worker.done()
