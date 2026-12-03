"""Inference journal persistence beside the existing gateway trace."""

import asyncio
from collections.abc import AsyncGenerator, Collection
from contextlib import AsyncExitStack, asynccontextmanager
from contextvars import ContextVar
from pathlib import Path
from typing import Any
from uuid import UUID

import anyio
from sqlalchemy import insert, select
from sqlalchemy.orm import load_only

from app.agent.contracts import AgentUsage
from core import settings
from core.database import NativePostgresError, get_db, get_db_session, postgres_process
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_binary
from core.util import as_dict, as_list
from . import llm_call_service
from .call_capture import InferenceOwner
from .models import LLMCall, LLMCallEvent
from .inference_notifications import notify, notify_after_commit


class _AttemptJournal:
    def __init__(self, binary: Path, owner: InferenceOwner, stack: AsyncExitStack) -> None:
        self.binary = binary
        self.owner = owner
        self.stack = stack
        self.lock = asyncio.Lock()
        self.process: NativeProcess | None = None
        self.failed = False

    async def append(self, call_id: UUID, payloads: list[dict[str, Any]]) -> list[dict[str, Any]]:
        if not payloads:
            return []
        async with self.lock:
            if self.failed:
                raise NativePostgresError("The inference journal connection was lost.")
            try:
                if self.process is None:
                    self.process = await self.stack.enter_async_context(postgres_process(
                        self.binary, "inference-journal", {
                            "inference_id": str(self.owner.inference_id),
                            "attempt_id": str(self.owner.attempt_id),
                            "token": str(self.owner.token),
                        },
                    ))
                    ready = await self.process.receive("ready", "error", timeout=15)
                    if ready["kind"] == "error":
                        raise NativePostgresError(str(ready["message"]))
                await self.process.send({"call_id": str(call_id), "events": payloads})
                reply = await self.process.receive(
                    "committed", "error", timeout=15 + 3 * settings.DB_LOCK_TIMEOUT_MS / 1000,
                )
            except Exception:
                # After sending an append, a lost reply leaves its outcome
                # unknown. Never reuse that pipe or retry the write in Python.
                self.failed = True
                raise
            if reply["kind"] == "error":
                message = str(reply["message"])
                match reply["code"]:
                    case "lost_lease":
                        from .inference_store import LostInferenceLease

                        raise LostInferenceLease(message)
                    case "missing":
                        raise LookupError(message)
                    case "invalid":
                        raise ValueError(message)
                    case _:
                        self.failed = True
                        raise NativePostgresError(message)
            events = [as_dict(event) for event in as_list(reply["events"])]
            # Keep the existing in-process SSE wakeups, but only on the Rust
            # acknowledgement of PostgreSQL commit, never on a staged write.
            if any(event["kind"] != "wire" for event in events):
                notify("messages", self.owner.inference_id)
            if any(event["kind"] == "wire" for event in events):
                notify("wire", self.owner.inference_id)
            return events


_attempt_journal: ContextVar[_AttemptJournal | None] = ContextVar("attempt_journal", default=None)


@asynccontextmanager
async def attempt_journal(owner: InferenceOwner) -> AsyncGenerator[None]:
    # Older development images can continue using their contextual writer.
    # A configured Rust writer never falls back after attempting a write.
    binary = runtime_binary(RuntimeFeature.INFERENCE_JOURNAL)
    if binary is None:
        yield
        return
    async with AsyncExitStack() as stack:
        token = _attempt_journal.set(_AttemptJournal(binary, owner, stack))
        try:
            yield
        finally:
            _attempt_journal.reset(token)


class CommittedJournalCancellation(asyncio.CancelledError):
    def __init__(self, events: list[dict[str, Any]]) -> None:
        super().__init__("Inference cancelled after its journal write")
        self.events = events


async def persist_events(call_id: UUID, payloads: list[dict[str, Any]]) -> list[dict[str, Any]]:
    async def writer() -> list[dict[str, Any]]:
        journal = _attempt_journal.get()
        if journal is not None:
            return await journal.append(call_id, payloads)
        # A short-lived execution writer owns its session, never the Lab transaction.
        async with get_db_session():
            return await append_events(call_id, payloads)

    task = asyncio.create_task(writer())
    try:
        return await asyncio.shield(task)
    except asyncio.CancelledError:
        # An AnyIO cancellation scope can cancel every subsequent await.
        # Leave the journal write shielded until it has committed.
        with anyio.CancelScope(shield=True):
            await asyncio.shield(task)
        raise CommittedJournalCancellation(task.result()) from None


def call_usage(call: LLMCall) -> AgentUsage:
    """Read counters from the gateway's authoritative accounting row."""
    return AgentUsage(
        input_tokens=call.input_tokens,
        output_tokens=call.output_tokens,
        cache_read_tokens=call.cache_read_tokens,
        cache_write_tokens=call.cache_write_tokens,
        reasoning_tokens=call.reasoning_tokens,
        requests=1,
        cost=call.cost,
        token_quality="exact" if call.usage else "unknown",
        cost_quality=(
            "exact"
            if call.is_subscription or not call.cost_estimated
            else "estimated"
            if call.inference_cost
            else "unknown"
        ),
    )


async def append_events(
    call_id: UUID,
    payloads: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    """Commit before delivery, using the execution writer’s contextual session."""
    if not payloads:
        return []
    for index, payload in enumerate(payloads):
        if payload.get("kind") not in {"message", "result", "wire"}:
            raise ValueError("Invalid inference event kind.")
        if payload["kind"] == "result" and index != len(payloads) - 1:
            raise ValueError("The terminal result must be the last event.")
    db = get_db()
    from .call_capture import inference_owner
    from .inference_store import owned, LostInferenceLease

    operation = None
    owner = inference_owner.get()
    if owner is not None:
        operation, _ = await owned(owner)
    # Keep lifecycle -> call lock order. The last-event read must remain a
    # separate statement AFTER the lock (a waiting writer needs a fresh snapshot).
    call = await db.scalar(
        select(LLMCall).where(LLMCall.id == call_id).options(load_only(
            LLMCall.id, LLMCall.inference_attempt_id, LLMCall.cost, LLMCall.input_tokens, LLMCall.output_tokens,
            LLMCall.cache_read_tokens, LLMCall.cache_write_tokens, LLMCall.reasoning_tokens,
            LLMCall.usage, LLMCall.is_subscription, LLMCall.cost_estimated, LLMCall.inference_cost,
            raiseload=True,
        )).with_for_update().execution_options(include_historized=True)
    )
    if call is None:
        raise LookupError("The inference call no longer exists.")
    if call.inference_attempt_id != (owner.attempt_id if owner is not None else None):
        raise LostInferenceLease("This writer does not own the inference attempt.")
    last = (await db.execute(
        select(LLMCallEvent.sequence, LLMCallEvent.payload["kind"].astext.label("kind"))
        .where(LLMCallEvent.call_id == call_id)
        .order_by(LLMCallEvent.sequence.desc())
        .limit(1)
    )).one_or_none()
    if last is None:
        raise LookupError("This call has no inference journal.")
    if last.kind == "result":
        raise ValueError("An inference journal is already terminal.")
    sequence = last.sequence
    events: list[dict[str, Any]] = []
    rows: list[dict[str, Any]] = []
    for payload in payloads:
        sequence += 1
        if payload["kind"] == "result":
            result = payload["result"]
            result["cost"] = call.cost
            result["usage"] = call_usage(call).model_dump(mode="json")
        event = {
            **payload,
            "call_id": str(call_id),
            "sequence": sequence,
            "schema_version": "galaris.inference-event/v1",
        }
        if operation is not None:
            operation.event_sequence += 1
        rows.append(dict(
            call_id=call_id, sequence=sequence, payload=event,
            inference_id=operation.id if operation is not None else None,
            inference_sequence=operation.event_sequence if operation is not None else None,
        ))
        events.append(event)
    if rows:
        await db.execute(insert(LLMCallEvent), rows)
    if operation is not None and events:
        if any(event["kind"] != "wire" for event in events):
            notify_after_commit("messages", operation.id)
        if any(event["kind"] == "wire" for event in events):
            notify_after_commit("wire", operation.id)
    await db.commit()
    return events


async def read_events(
    call_id: UUID,
    *,
    after_sequence: int = 0,
    limit: int = 500,
    agent_ids: Collection[int] | None = None,
) -> list[dict[str, Any]]:
    """Read a bounded page, with the same ownership scope as the existing call reader."""
    if after_sequence < 0 or not 1 <= limit <= 500:
        raise ValueError("Invalid inference journal cursor or page size.")
    if await llm_call_service.get_call(call_id, agent_ids=agent_ids) is None:
        raise LookupError("Inference call not found.")
    rows = await get_db().scalars(
        select(LLMCallEvent)
        .where(
            LLMCallEvent.call_id == call_id,
            LLMCallEvent.sequence > after_sequence,
            LLMCallEvent.payload["kind"].astext.in_(["message", "result"]),
        )
        .order_by(LLMCallEvent.sequence)
        .limit(limit)
    )
    return [row.payload for row in rows]


async def read_result(
    call_id: UUID,
    *,
    agent_ids: Collection[int] | None = None,
) -> dict[str, Any] | None:
    if await llm_call_service.get_call(call_id, agent_ids=agent_ids) is None:
        raise LookupError("Inference call not found.")
    row = await get_db().scalar(
        select(LLMCallEvent)
        .where(
            LLMCallEvent.call_id == call_id,
        )
        .order_by(LLMCallEvent.sequence.desc())
        .limit(1)
    )
    return row.payload["result"] if row is not None and row.payload["kind"] == "result" else None
