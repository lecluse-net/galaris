"""Transactional inference lifecycle; provider accounting remains in LLMCall."""

from datetime import datetime, timedelta
from collections.abc import Collection
from dataclasses import asdict, dataclass
from typing import Any, cast
from uuid import UUID, uuid4

from pydantic import BaseModel
from sqlalchemy import Integer, func, select
from sqlalchemy.dialects.postgresql import insert
from sqlalchemy.orm import defer

from app.agent.contracts import AIMessage, AIResult, AgentUsage
from core.database import get_db
from .admission import AdmissionContext
from .call_capture import InferenceOwner
from .contracts import (
    InferenceAction,
    InferenceAttempt,
    InferenceCommand,
    InferenceRead,
    InferenceRunEvent,
    InferenceRequest,
    InferenceRequestAdapter,
)
from .models import LLMCall, LLMCallEvent, LLMInference, LLMInferenceAttempt, LLMInferenceCommand
from .subscription_policy import LLMExecutionAuthority
from .inference_journal import call_usage
from .inference_notifications import notify_after_commit
from .inference_transcript import InferenceTranscript, decode_transcript

LEASE_SECONDS = 30
PENDING_BATCH_SIZE = 20
RECOVERY_BATCH_SIZE = 100
TERMINAL_ATTEMPTS = frozenset({"paused", "stopped", "completed", "failed", "interrupted"})


class InferenceRevisionConflict(ValueError):
    """The command was based on a state that has since changed."""


def deadline_at(operation: LLMInference) -> datetime | None:
    return operation.deadline_at


async def can_access(
    inference_id: UUID, *, requester_user_id: int | None,
    agent_ids: frozenset[int] | None,
) -> bool:
    operation = await get_db().get(LLMInference, inference_id)
    if operation is None:
        return False
    return (
        agent_ids is None
        or (requester_user_id is not None and operation.requester_user_id == requester_user_id)
        or operation.request.get("agent_id") in agent_ids
    )


class LostInferenceLease(RuntimeError):
    pass


async def now() -> datetime:
    return (await get_db().execute(select(func.clock_timestamp()))).scalar_one()


async def create(
    request: InferenceRequest,
    *,
    inference_id: UUID | None = None,
    replay_of_id: UUID | None = None,
    authority: LLMExecutionAuthority | None = None,
    prepared: bool = False,
) -> UUID:
    db = get_db()
    key = inference_id or uuid4()
    payload = request.model_dump(mode="json")
    timestamp = await now()
    added = await db.scalar(
        insert(LLMInference)
        .values(
            id=key,
            request=payload,
            replay_of_id=replay_of_id,
            status="prepared" if prepared else "queued",
            generation=1,
            event_sequence=0,
            created_at=timestamp,
            deadline_at=timestamp + timedelta(seconds=request.deadline_seconds) if request.deadline_seconds else None,
            requester_user_id=authority.requester_user_id if authority else None,
            authority=asdict(authority) if authority else {},
        )
        .on_conflict_do_nothing(index_elements=[LLMInference.id])
        .returning(LLMInference.id)
    )
    if added is not None:
        db.add(LLMInferenceAttempt(inference_id=key, number=1, status="prepared" if prepared else "queued"))
        await db.flush()
        if not prepared:
            notify_after_commit("work")
        notify_after_commit("changes", key)
    else:
        await verify_existing_request(key, request, authority=authority, replay_of_id=replay_of_id)
    return key


async def verify_existing_request(
    key: UUID, request: InferenceRequest, *, authority: LLMExecutionAuthority | None, replay_of_id: UUID | None = None,
) -> None:
    """Compare older stored requests that may omit today's schema defaults."""
    existing = await get_db().get(LLMInference, key)
    if (
        existing is None
        or InferenceRequestAdapter.validate_python(existing.request).model_dump(mode="json") != request.model_dump(mode="json")
        or existing.replay_of_id != replay_of_id
        or existing.authority != (asdict(authority) if authority else {})
    ):
        raise ValueError("An inference identity cannot be reused for another request.")


async def execution_authority(owner: InferenceOwner) -> LLMExecutionAuthority:
    operation, _ = await owned(owner)
    return LLMExecutionAuthority(**operation.authority)


async def transcript(inference_id: UUID, attempt_id: UUID) -> InferenceTranscript:
    """Read the exact attempt without the Rust cursor on older images."""
    db = get_db()
    row = (await db.execute(
        select(LLMInferenceAttempt.result["metadata"]).where(
            LLMInferenceAttempt.inference_id == inference_id, LLMInferenceAttempt.id == attempt_id,
        )
    )).one_or_none()
    if row is None:
        raise LookupError("Inference attempt not found.")
    metadata = row[0]
    if isinstance(metadata, dict):
        stored_metadata = cast(dict[str, object], metadata)
        for key in ("wire_messages", "sdk_messages"):
            if key in stored_metadata:
                return decode_transcript(stored_metadata[key])

    last_call = (
        select(LLMCall.id)
        .where(LLMCall.inference_attempt_id == attempt_id)
        .order_by(LLMCall.started_at.desc(), LLMCall.id.desc())
        .limit(1)
        .execution_options(include_historized=True)
    )
    rows = await db.scalars(
        select(LLMCallEvent.payload)
        .where(LLMCallEvent.call_id == last_call.scalar_subquery(),
               LLMCallEvent.payload["kind"].astext.in_(("request", "result")))
        .order_by(LLMCallEvent.sequence)
        .execution_options(include_historized=True)
    )
    messages: InferenceTranscript = []
    for payload in rows:
        if payload["kind"] == "request":
            messages = list(decode_transcript(payload["request"].get("sdk_messages", [])))
        else:
            messages.extend(decode_transcript(payload.get("sdk_response", [])))
    return messages


async def execution_costs(inference_id: UUID) -> dict[UUID, float]:
    """Read call accounting without loading any archived SDK or wire messages."""
    rows = await get_db().execute(
        select(LLMCall.id, LLMCall.cost).join(LLMInferenceAttempt, LLMInferenceAttempt.id == LLMCall.inference_attempt_id)
        .where(LLMInferenceAttempt.inference_id == inference_id).execution_options(include_historized=True)
    )
    return {call_id: cost for call_id, cost in rows.tuples()}


async def locked(
    inference_id: UUID, *, include_request: bool = True,
) -> tuple[LLMInference, LLMInferenceAttempt]:
    db = get_db()
    statement = select(LLMInference).where(LLMInference.id == inference_id).with_for_update()
    if not include_request:
        statement = statement.options(defer(LLMInference.request, raiseload=True))
    operation = await db.scalar(statement)
    if operation is None:
        raise LookupError("Inference not found.")
    attempt = (
        await db.execute(
            select(LLMInferenceAttempt)
            .where(
                LLMInferenceAttempt.inference_id == inference_id,
                LLMInferenceAttempt.number == operation.generation,
            )
            .with_for_update()
        )
    ).scalar_one()
    return operation, attempt


async def owned(owner: InferenceOwner) -> tuple[LLMInference, LLMInferenceAttempt]:
    operation, attempt = await locked(owner.inference_id, include_request=False)
    if (
        attempt.id != owner.attempt_id
        or attempt.lease_token != owner.token
        or attempt.status != "running"
        or attempt.lease_expires_at is None
        or attempt.lease_expires_at <= await now()
    ):
        raise LostInferenceLease("This inference attempt no longer owns execution.")
    return operation, attempt


async def claim(inference_id: UUID) -> InferenceOwner | None:
    operation, attempt = await locked(inference_id)
    if operation.status != "queued" or attempt.status != "queued":
        return None
    timestamp = await now()
    expiry = deadline_at(operation)
    if expiry is not None and expiry <= timestamp:
        result = AIResult(prompt=str(operation.request["prompt"]), success=False,
            metadata={"error": "Inference deadline exceeded.", "deadline_exceeded": True})
        await _finish(operation, attempt, result, "failed")
        return None
    token = uuid4()
    operation.status = attempt.status = "running"
    operation.revision += 1
    attempt.lease_token = token
    attempt.started_at = timestamp
    attempt.lease_expires_at = timestamp + timedelta(seconds=LEASE_SECONDS)
    notify_after_commit("changes", operation.id)
    return InferenceOwner(operation.id, attempt.id, token)


async def heartbeat(owner: InferenceOwner) -> str:
    operation, attempt = await owned(owner)
    timestamp = await now()
    attempt.lease_expires_at = timestamp + timedelta(seconds=LEASE_SECONDS)
    expiry = deadline_at(operation)
    if expiry is not None and expiry <= timestamp and operation.status == "running":
        return "expired"
    return operation.status


async def _finish(
    operation: LLMInference, attempt: LLMInferenceAttempt, result: AIResult, status: str
) -> None:
    if attempt.status in TERMINAL_ATTEMPTS:
        raise LostInferenceLease("The inference attempt is already terminal.")
    timestamp = await now()
    operation.event_sequence += 1
    operation.status = attempt.status = status
    operation.revision += 1
    attempt.completed_at = timestamp
    attempt.lease_expires_at = None
    attempt.final_sequence = operation.event_sequence
    result.metadata.update(
        inference_id=str(operation.id), attempt_id=str(attempt.id), inference_status=status
    )
    calls = list(
        await get_db().scalars(select(LLMCall).where(LLMCall.inference_attempt_id == attempt.id))
    )
    result.cost = sum(call.cost for call in calls)
    result.usage = AgentUsage()
    for call in calls:
        result.usage = result.usage.merged(call_usage(call))
    attempt.result = result.model_dump(mode="json")
    commands = await get_db().scalars(
        select(LLMInferenceCommand).where(
            LLMInferenceCommand.attempt_id == attempt.id,
            LLMInferenceCommand.applied_at.is_(None),
        )
    )
    for command in commands:
        command.applied_at = timestamp
    notify_after_commit("changes", operation.id)
    notify_after_commit("control", operation.id)


async def finish(owner: InferenceOwner, result: AIResult, *, interrupted: bool = False) -> None:
    operation, attempt = await owned(owner)
    status = {"pausing": "paused", "stopping": "stopped"}.get(operation.status)
    expiry = deadline_at(operation)
    if status is None and expiry is not None and expiry <= await now():
        status = "failed"
        result.metadata.update(error="Inference deadline exceeded.", deadline_exceeded=True)
    status = status or (
        "interrupted" if interrupted else "completed" if result.success else "failed"
    )
    if status != "completed":
        result.success = False
        result.structured_output = None
        result.metadata.pop("sdk_messages", None)
        result.metadata.pop("wire_messages", None)
        result.metadata["inference_status"] = status
        await _close_abandoned_calls(
            operation,
            attempt,
            error=str(result.metadata.get("error", "Inference interrupted.")),
        )
        # The last committed delta may not have reached the callback at cancellation.
        persisted = AIResult(prompt=result.prompt, system_prompt=result.system_prompt)
        rows = await get_db().scalars(
            select(LLMCallEvent)
            .join(LLMCall)
            .where(
                LLMCall.inference_attempt_id == attempt.id,
                LLMCallEvent.payload["kind"].astext == "message",
            )
            .order_by(LLMCallEvent.inference_sequence)
        )
        for row in rows:
            persisted.add_message(AIMessage.model_validate(row.payload["message"]))
        result.messages = persisted.messages
        result.result = persisted.result
        result.tools_used = persisted.tools_used
    await _finish(operation, attempt, result, status)


async def command(
    inference_id: UUID, action: InferenceAction, command_id: UUID, *, expected_revision: int | None = None,
) -> InferenceCommand:
    db = get_db()
    operation, attempt = await locked(inference_id)
    previous = await db.get(LLMInferenceCommand, command_id)
    if previous is not None:
        if previous.inference_id != inference_id or previous.action != action or previous.expected_revision != expected_revision:
            raise ValueError("A command identity cannot be reused for another action.")
        return InferenceCommand.model_validate(previous, from_attributes=True)
    if expected_revision is not None and operation.revision != expected_revision:
        raise InferenceRevisionConflict("Inference revision changed; read the current state before retrying.")
    receipt = LLMInferenceCommand(
        id=command_id, inference_id=inference_id, attempt_id=attempt.id, action=action,
        expected_revision=expected_revision,
    )
    if action == "replay":
        receipt.replay_id = await create(
            InferenceRequestAdapter.validate_python(operation.request),
            replay_of_id=inference_id,
            authority=LLMExecutionAuthority(**operation.authority) if operation.authority else None,
        )
    elif action == "start":
        if operation.status != "prepared":
            raise ValueError("Only a prepared inference can start.")
        operation.status = attempt.status = "queued"
    elif action == "resume":
        if operation.status not in {"paused", "interrupted"}:
            raise ValueError("Only a paused or interrupted inference can resume.")
        expiry = deadline_at(operation)
        if expiry is not None and expiry <= await now():
            raise ValueError("The inference deadline expired; resume cannot renew its budget.")
        operation.generation += 1
        operation.status = "queued"
        db.add(
            LLMInferenceAttempt(
                inference_id=inference_id, number=operation.generation, status="queued"
            )
        )
    elif operation.status in {"completed", "failed", "stopped"}:
        raise ValueError("A completed inference is immutable; use replay.")
    elif attempt.status == "running":
        if action == "pause" and operation.status == "stopping":
            raise ValueError("A stop already requested cannot become a pause.")
        operation.status = "pausing" if action == "pause" else "stopping"
    elif attempt.status in {"prepared", "queued"}:
        partial = AIResult(
            prompt=str(operation.request["prompt"]),
            system_prompt=str(operation.request.get("system_prompt", "")),
            success=False,
        )
        await _finish(operation, attempt, partial, "paused" if action == "pause" else "stopped")
    elif action == "stop":
        operation.status = "stopped"  # Preserve the previous attempt's immutable terminal result.
    if operation.status not in {"pausing", "stopping"} or action == "replay":
        receipt.applied_at = await now()
    db.add(receipt)
    if action != "replay":
        operation.revision += 1
    await db.flush()
    notify_after_commit("changes", inference_id)
    notify_after_commit("control", inference_id)
    notify_after_commit("work")
    return InferenceCommand.model_validate(receipt, from_attributes=True)


async def read(inference_id: UUID) -> InferenceRead:
    db = get_db()
    operation = await db.get(LLMInference, inference_id)
    if operation is None:
        raise LookupError("Inference not found.")
    attempts = list(
        await db.scalars(
            select(LLMInferenceAttempt)
            .where(
                LLMInferenceAttempt.inference_id == inference_id,
            )
            .order_by(LLMInferenceAttempt.number)
        )
    )
    calls = list(
        await db.scalars(
            select(LLMCall)
            .where(
                LLMCall.inference_attempt_id.in_([attempt.id for attempt in attempts]),
            )
            .order_by(LLMCall.started_at, LLMCall.id)
            .execution_options(include_historized=True)
        )
    )
    return InferenceRead.model_validate(
        {
            "id": operation.id,
            "replay_of_id": operation.replay_of_id,
            "status": operation.status,
            "request": operation.request,
            "cost": sum(call.cost for call in calls),
            "revision": operation.revision,
            "deadline_at": deadline_at(operation),
            "attempts": [
                InferenceAttempt.model_validate(
                    {
                        "id": row.id,
                        "number": row.number,
                        "status": row.status,
                        "started_at": row.started_at,
                        "completed_at": row.completed_at,
                        "result": row.result,
                        "call_ids": [
                            call.id for call in calls if call.inference_attempt_id == row.id
                        ],
                    }
                )
                for row in attempts
            ],
        }
    )


async def read_wire_batch(
    inference_id: UUID, attempt_id: UUID, cursor: int,
) -> tuple[str, list[tuple[int, dict[str, Any]]], AIResult | None]:
    """Compatibility reader for development images predating the Rust cursor."""
    db = get_db()
    status = await db.scalar(
        select(LLMInferenceAttempt.status).where(
            LLMInferenceAttempt.id == attempt_id,
            LLMInferenceAttempt.inference_id == inference_id,
        )
    )
    if status is None:
        raise LookupError("Inference attempt not found.")
    rows = await db.scalars(select(LLMCallEvent).join(LLMCall).where(
        LLMCall.inference_attempt_id == attempt_id,
        LLMCallEvent.inference_sequence > cursor,
        LLMCallEvent.payload["kind"].astext == "wire",
    ).order_by(LLMCallEvent.inference_sequence).limit(500).execution_options(include_historized=True))
    events = [(row.inference_sequence or 0, row.payload["wire"]) for row in rows]
    result = None
    if not events and status in TERMINAL_ATTEMPTS:
        payload = await db.scalar(select(LLMInferenceAttempt.result).where(LLMInferenceAttempt.id == attempt_id))
        if payload is not None:
            result = AIResult.model_validate(payload)
    return status, events, result


async def read_events(
    inference_id: UUID, attempt_id: UUID, after_sequence: int = 0, limit: int = 500
) -> list[InferenceRunEvent]:
    return (await read_event_batch(inference_id, attempt_id, after_sequence, limit))[1]


async def read_event_batch(
    inference_id: UUID, attempt_id: UUID, after_sequence: int = 0, limit: int = 500
) -> tuple[str, list[InferenceRunEvent]]:
    """Read the cursor and its status together, in one short transaction."""
    if after_sequence < 0 or not 1 <= limit <= 500:
        raise ValueError("Invalid inference cursor or page size.")
    db = get_db()
    attempt = await db.get(LLMInferenceAttempt, attempt_id)
    if attempt is None or attempt.inference_id != inference_id:
        raise LookupError("Inference attempt not found.")
    rows = await db.scalars(
        select(LLMCallEvent)
        .join(LLMCall)
        .where(
            LLMCall.inference_attempt_id == attempt_id,
            LLMCallEvent.inference_sequence > after_sequence,
            LLMCallEvent.payload["kind"].astext == "message",
        )
        .order_by(LLMCallEvent.inference_sequence)
        .limit(limit)
        .execution_options(include_historized=True)
    )
    events = [
        InferenceRunEvent(
            inference_id=inference_id,
            attempt_id=attempt_id,
            sequence=row.inference_sequence or 0,
            kind="message",
            call_id=row.call_id,
            message=row.payload["message"],
        )
        for row in rows
    ]
    if (
        len(events) < limit
        and attempt.final_sequence is not None
        and attempt.final_sequence > after_sequence
        and attempt.result is not None
    ):
        events.append(
            InferenceRunEvent(
                inference_id=inference_id,
                attempt_id=attempt_id,
                sequence=attempt.final_sequence,
                kind="result",
                result=AIResult.model_validate(attempt.result),
            )
        )
    return attempt.status, events


async def pending(*, exclude: Collection[UUID] = ()) -> list[UUID]:
    return list(
        await get_db().scalars(
            select(LLMInference.id)
            .where(
                LLMInference.status == "queued",
                LLMInference.id.not_in(exclude),
            )
            .order_by(LLMInference.created_at)
            .limit(PENDING_BATCH_SIZE)
        )
    )


@dataclass(frozen=True)
class PendingAdmission:
    id: UUID
    provider_id: int | None
    limit: int
    context: AdmissionContext
    deadline_at: datetime | None


class PendingProjection(BaseModel):
    id: UUID
    purpose: str | None
    task_id: UUID | None
    round_id: UUID | None
    run_id: UUID | None
    process_run_id: UUID | None
    agent_id: int | None
    requester_user_id: int | None
    authority: dict[str, Any]
    deadline_at: datetime | None
    provider_id: int | None
    limit: int


async def project_pending(rows: list[PendingProjection]) -> list[PendingAdmission]:
    from app.conversation import ConversationRound
    from app.task.facade import task_admission_roots
    from .admission import admission_context

    roots = await task_admission_roots({row.task_id for row in rows if row.task_id is not None})
    round_ids = {row.round_id for row in rows if row.round_id is not None}
    voice: set[UUID] = set(await get_db().scalars(select(ConversationRound.id).where(
        ConversationRound.id.in_(round_ids), ConversationRound.voice_session_id.is_not(None),
    ))) if round_ids else set()
    return [PendingAdmission(
        id=row.id, provider_id=row.provider_id, limit=row.limit, deadline_at=row.deadline_at,
        context=admission_context(
            row.purpose, task_id=row.task_id, task_root=roots.get(row.task_id) if row.task_id else None,
            conversation_round_id=row.round_id, agent_run_id=row.run_id, process_run_id=row.process_run_id,
            authority=LLMExecutionAuthority(**row.authority) if row.authority else None,
            agent_id=row.agent_id, requester_user_id=row.requester_user_id, round_is_voice=row.round_id in voice,
        ),
    ) for row in rows]


async def pending_admissions(*, exclude: Collection[UUID] = ()) -> list[PendingAdmission]:
    from .provider_models import LLM, LLMProvider
    from .admission import admission_context
    from app.conversation import ConversationRound
    from sqlalchemy.dialects.postgresql import UUID as PGUUID

    rows = await get_db().execute(
        select(
            LLMInference.id, LLMInference.request["purpose"].astext,
            LLMInference.request["conversation_round_id"].astext,
            LLMInference.request["task_id"].astext,
            LLMInference.request["agent_run_id"].astext, LLMInference.deadline_at,
            LLMProvider, ConversationRound.voice_session_id,
            LLMInference.request["process_run_id"].astext,
            LLMInference.request["agent_id"].astext, LLMInference.requester_user_id, LLMInference.authority,
        ).select_from(LLMInference)
        .outerjoin(LLM, LLM.id == LLMInference.request["llm_id"].astext.cast(Integer))
        .outerjoin(LLMProvider, LLMProvider.id == LLM.llm_provider_id)
        .outerjoin(ConversationRound, ConversationRound.id == LLMInference.request["conversation_round_id"].astext.cast(PGUUID(as_uuid=True)))
        .where(LLMInference.status == "queued", LLMInference.id.not_in(exclude))
        .order_by(LLMInference.created_at).limit(PENDING_BATCH_SIZE)
    )
    from app.task.facade import task_admission_roots
    pending_rows = rows.all()
    roots = await task_admission_roots({UUID(row[3]) for row in pending_rows if row[3]})
    result: list[PendingAdmission] = []
    for (key, purpose, round_id, task_id, run_id, expiry, raw_provider, voice_session_id,
         process_run_id, agent_id, requester_user_id, authority) in pending_rows:
        # SQLAlchemy's selected entity type does not encode outer-join nulls.
        provider = cast(LLMProvider | None, raw_provider)
        result.append(PendingAdmission(
            id=key, provider_id=provider.id if provider is not None else None,
            limit=provider.effective_max_concurrent_calls if provider is not None else 0,
            context=admission_context(
                purpose, task_id=UUID(task_id) if task_id else None,
                task_root=roots.get(UUID(task_id)) if task_id else None,
                conversation_round_id=UUID(round_id) if round_id else None,
                agent_run_id=UUID(run_id) if run_id else None,
                process_run_id=UUID(process_run_id) if process_run_id else None,
                authority=LLMExecutionAuthority(**authority) if authority else None,
                agent_id=int(agent_id) if agent_id else None,
                requester_user_id=requester_user_id,
                round_is_voice=voice_session_id is not None,
            ),
            deadline_at=expiry,
        ))
    return result


async def queued_admissions(ids: Collection[UUID]) -> set[UUID]:
    if not ids:
        return set()
    timestamp = await now()
    expired = list(await get_db().scalars(select(LLMInference.id).where(
        LLMInference.id.in_(ids), LLMInference.status == "queued",
        LLMInference.deadline_at <= timestamp,
    )))
    for key in expired:
        await claim(key)  # The existing deadline guard closes it without a provider call.
    return set(await get_db().scalars(select(LLMInference.id).where(
        LLMInference.id.in_(ids), LLMInference.status == "queued",
    )))


async def recover_expired() -> int:
    db = get_db()
    expired = list(
        await db.scalars(
            select(LLMInferenceAttempt.inference_id)
            .where(
                LLMInferenceAttempt.status == "running",
                LLMInferenceAttempt.lease_expires_at <= await now(),
            )
            .limit(RECOVERY_BATCH_SIZE)
        )
    )
    recovered = 0
    for key in expired:
        operation, attempt = await locked(key)
        if (
            attempt.status != "running"
            or attempt.lease_expires_at is None
            or attempt.lease_expires_at > await now()
        ):
            continue
        partial = AIResult(
            prompt=str(operation.request["prompt"]),
            system_prompt=str(operation.request.get("system_prompt", "")),
            success=False,
        )
        rows = await db.scalars(
            select(LLMCallEvent)
            .join(LLMCall)
            .where(
                LLMCall.inference_attempt_id == attempt.id,
                LLMCallEvent.payload["kind"].astext == "message",
            )
            .order_by(LLMCallEvent.inference_sequence)
        )
        for row in rows:
            partial.add_message(AIMessage.model_validate(row.payload["message"]))
        partial.metadata["error"] = "The execution lease expired. Explicit resume is required."
        await _close_abandoned_calls(operation, attempt)
        state = {"pausing": "paused", "stopping": "stopped"}.get(operation.status, "interrupted")
        await _finish(operation, attempt, partial, state)
        recovered += 1
    return recovered


async def _close_abandoned_calls(
    operation: LLMInference,
    attempt: LLMInferenceAttempt,
    *,
    error: str = "Inference execution lease expired.",
) -> None:
    db = get_db()
    calls = await db.scalars(
        select(LLMCall).where(LLMCall.inference_attempt_id == attempt.id).with_for_update()
    )
    for call in calls:
        rows = list(
            await db.scalars(
                select(LLMCallEvent)
                .where(LLMCallEvent.call_id == call.id)
                .order_by(LLMCallEvent.sequence)
            )
        )
        # Cancellation can happen after the gateway commits admission but before
        # its transport/cleanup has even started. Closing the logical attempt must
        # also close that physical trace, even if its journal is already terminal.
        if call.status == "running":
            call.status = "cancelled"
            completed_at = await now()
            call.completed_at = completed_at
            call.duration = max(0, (completed_at - call.started_at).total_seconds())
            call.error = error
        if not rows or rows[-1].payload["kind"] == "result":
            continue
        result = AIResult(
            prompt=call.prompt,
            system_prompt=call.system_prompt,
            success=False,
            cost=call.cost,
            usage=call_usage(call),
        )
        for row in rows:
            if row.payload["kind"] == "message":
                result.add_message(AIMessage.model_validate(row.payload["message"]))
        result.metadata.update(llm_call_id=str(call.id), error=error)
        sequence = rows[-1].sequence + 1
        operation.event_sequence += 1
        db.add(
            LLMCallEvent(
                call_id=call.id,
                sequence=sequence,
                inference_id=operation.id,
                inference_sequence=operation.event_sequence,
                payload={
                    "schema_version": "galaris.inference-event/v1",
                    "call_id": str(call.id),
                    "sequence": sequence,
                    "kind": "result",
                    "result": result.model_dump(mode="json"),
                },
            )
        )
