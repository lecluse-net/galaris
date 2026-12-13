"""Persist BPMN Parallel Multiple Start triggers until one complete set arrives."""

import hashlib
import json
from typing import TYPE_CHECKING, Literal
from uuid import uuid4

from pydantic import AwareDatetime, BaseModel
from sqlalchemy import delete, func, select

from core.database import get_db

from .bpmn import MessageEventAlternative, Node, SignalEventAlternative, TimerEventAlternative
from .bpmn_event_data import matches_payload
from .models import ProcessParallelStartGroup, ProcessRun
from .wait_events import ProcessSignal, ScopeTrigger

if TYPE_CHECKING:
    from .bpmn_collaboration import ParticipantReference
    from .message_dispatch import StoredCorrelation


class ParallelStartReceipt(BaseModel):
    key: str
    kind: Literal["message", "signal", "timer"]
    event: ProcessSignal | None = None
    at: AwareDatetime | None = None

    def matches(self, node: Node) -> bool:
        trigger = dict(node.keyed_event_triggers()).get(self.key)
        if self.kind == "timer":
            return isinstance(trigger, TimerEventAlternative) and self.at is not None and self.event is None
        event = self.event
        if event is None or self.at is not None:
            return False
        if self.kind == "signal" and isinstance(trigger, SignalEventAlternative):
            return trigger.signal.reference == event.signal_ref and matches_payload(event.payload, trigger.data)
        if self.kind == "message" and isinstance(trigger, MessageEventAlternative):
            return trigger.message.reference == event.message_ref and matches_payload(event.payload, trigger.data)
        return False


def parallel_start_receipt(node: Node, *, message: ProcessSignal | None, signal: ProcessSignal | None) -> ParallelStartReceipt:
    event = message if message is not None else signal
    if event is not None:
        if message is not None:
            trigger = node.message_start_trigger(event.message_ref)
        else:
            trigger = node.signal_start_trigger(event.signal_ref) if event.signal_ref is not None else None
        for key, registered in node.keyed_event_triggers():
            if registered is trigger:
                return ParallelStartReceipt(key=key, kind="message" if message is not None else "signal", event=event)
    raise ValueError(f"{node.id}: no matching Parallel Multiple Start trigger")


def validate_parallel_start(node: Node, receipts: list[ParallelStartReceipt]) -> list[ParallelStartReceipt]:
    expected = [key for key, _ in node.keyed_event_triggers()]
    by_key = {receipt.key: receipt for receipt in receipts}
    if (not node.parallel_multiple or len(receipts) != len(expected) or set(by_key) != set(expected)
            or any(not receipt.matches(node) for receipt in receipts)):
        raise ValueError(f"{node.id}: the saved triggers do not match this BPMN Parallel Multiple Start Event")
    return [by_key[key] for key in expected]


class ScopedParallelStart(BaseModel):
    scopes: list[str]
    receipts: dict[str, list[ParallelStartReceipt]]


def stage_scoped_parallel_start(run: ProcessRun, subscription: ScopeTrigger, node: Node,
                                receipt: ParallelStartReceipt) -> list[ParallelStartReceipt]:
    """Pair one receipt of each kind in arrival order within an active scope."""
    state = dict(run.engine_metadata["native"])
    pending = dict(state.get("scope_parallel_starts", {}))
    identity = f"{subscription.anchor}:{subscription.handler}"
    group = (ScopedParallelStart.model_validate(pending[identity]) if identity in pending
        else ScopedParallelStart(scopes=subscription.scopes, receipts={}))
    group.receipts.setdefault(receipt.key, []).append(receipt)
    required = [key for key, _ in node.keyed_event_triggers()]
    ready = []
    if all(group.receipts.get(key) for key in required):
        ready = [group.receipts[key].pop(0) for key in required]
        group.receipts = {key: queue for key, queue in group.receipts.items() if queue}
    if group.receipts:
        pending[identity] = group.model_dump(mode="json", exclude_none=True)
    else:
        pending.pop(identity, None)
    if pending:
        state["scope_parallel_starts"] = pending
    else:
        state.pop("scope_parallel_starts", None)
    run.engine_metadata = {**run.engine_metadata, "native": state}
    return ready


def drop_scoped_parallel_starts(run: ProcessRun, scopes: set[str]) -> None:
    state = dict(run.engine_metadata["native"])
    if pending := state.get("scope_parallel_starts"):
        remaining = {identity: group for identity, group in pending.items() if scopes.isdisjoint(group["scopes"])}
        if remaining:
            state["scope_parallel_starts"] = remaining
        else:
            state.pop("scope_parallel_starts")
        run.engine_metadata = {**run.engine_metadata, "native": state}


async def stage_parallel_start(process_id: int, revision: int, node: Node, agent_id: int, requester: int | None,
                               participant: "ParticipantReference | None", receipt: ParallelStartReceipt,
                               correlation: "StoredCorrelation") -> ProcessParallelStartGroup:
    if not receipt.matches(node):
        raise ValueError(f"{node.id}: invalid Parallel Multiple Start trigger")
    scope = json.dumps([agent_id, requester, participant.model_dump(mode="json") if participant is not None else None],
        sort_keys=True, separators=(",", ":"))
    scope_key = hashlib.sha256(scope.encode()).hexdigest()
    db = get_db()
    lock = json.dumps(["bpmn-parallel-start", process_id, revision, node.id, scope_key])
    await db.execute(select(func.pg_advisory_xact_lock(func.hashtextextended(lock, 0))))
    query = select(ProcessParallelStartGroup).where(
        ProcessParallelStartGroup.process_id == process_id, ProcessParallelStartGroup.revision == revision,
        ProcessParallelStartGroup.node_key == node.id, ProcessParallelStartGroup.scope_key == scope_key,
        ~ProcessParallelStartGroup.receipts.has_key(receipt.key),
    ).order_by(ProcessParallelStartGroup.received_at, ProcessParallelStartGroup.id)
    candidates = await db.stream_scalars(query)
    group = None
    try:
        async for candidate in candidates:
            if all(candidate.correlation[key] == value for key, value in correlation.items() if key in candidate.correlation):
                group = candidate
                break
    finally:
        await candidates.close()
    if group is None:
        group = ProcessParallelStartGroup(id=uuid4(), process_id=process_id, revision=revision,
            node_key=node.id, scope_key=scope_key, receipts={}, correlation={})
        db.add(group)
    group.receipts = {**group.receipts, receipt.key: receipt.model_dump(mode="json", exclude_none=True)}
    group.correlation = {**group.correlation, **correlation}
    return group


async def discard_parallel_starts(process_id: int) -> None:
    await get_db().execute(delete(ProcessParallelStartGroup).where(ProcessParallelStartGroup.process_id == process_id))
