"""Durable intermediate waits and reception of correlated Process events."""

from calendar import monthrange
from collections.abc import Collection
from datetime import datetime, timedelta, timezone
from typing import Annotated, Any, Literal, TYPE_CHECKING
from uuid import UUID

from pydantic import AwareDatetime, BaseModel, ConfigDict, Field, StringConstraints, model_validator
from sqlalchemy import String, select

from app.agent import AgentManagementScope
from core.database import get_db

from .bpmn_timers import TimerCycleCursor, parse_cycle, parse_duration, parse_timer_date
from .bpmn_event_data import EventItem, matches_payload
from .bpmn_xpath import evaluate_timer_expression
from .models import ProcessNodeRun, ProcessRun, ProcessRunEvent
from .values import TypedValue, ValueType, unwrap

if TYPE_CHECKING:
    from .bpmn import Flow, Node, Workflow

EventName = Annotated[str, StringConstraints(pattern=r"^[A-Za-z][A-Za-z0-9_.-]{0,99}$")]
Correlation = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=500)]
WAIT_KINDS = frozenset({"timer", "event_wait", "receive_task", "signal_catch"})


class TimerExpression(BaseModel):
    model_config = ConfigDict(extra="forbid")
    mode: Literal["timeDate", "timeDuration", "timeCycle"]
    expression: Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=4096)]


class TimerSettings(BaseModel):
    delay_seconds: Annotated[int, Field(strict=True, ge=1, le=31_536_000)] | None = None
    time_duration: Annotated[str, Field(max_length=120)] | None = None
    time_cycle: Annotated[str, Field(max_length=256)] | None = None
    at: AwareDatetime | None = None
    date_variable: str | None = None
    timer_expression: TimerExpression | None = None


class LoopReturn(BaseModel):
    model_config = ConfigDict(extra="forbid")
    amount: Annotated[int, Field(strict=True, ge=0)] = 0
    unit: Literal["seconds", "minutes", "hours", "days", "weeks", "months"] = "seconds"

    def deadline(self, started: datetime) -> datetime:
        try:
            if self.unit != "months":
                return started + timedelta(**{self.unit: self.amount})
            year, month_index = divmod(started.year * 12 + started.month - 1 + self.amount, 12)
            month = month_index + 1
            return started.replace(year=year, month=month, day=min(started.day, monthrange(year, month)[1]))
        except (OverflowError, ValueError) as error:
            raise ValueError("The loop pause exceeds the supported calendar range") from error


class EventSettings(BaseModel):
    event_name: EventName
    correlation_variable: str


class BpmnEventReference(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)
    namespace: str = Field(min_length=1, max_length=2048)
    id: str = Field(pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255)


class MessageReference(BpmnEventReference):
    pass


class SignalReference(BpmnEventReference):
    pass


class MessageDefinition(BaseModel):
    model_config = ConfigDict(extra="forbid")
    reference: MessageReference
    name: str | None = None


class SignalDefinition(BaseModel):
    model_config = ConfigDict(extra="forbid")
    reference: SignalReference
    name: str | None = None
    item: EventItem | None = Field(default=None, exclude_if=lambda value: value is None)


class ProcessSignal(BaseModel):
    event_id: UUID
    name: EventName | None = Field(default=None, exclude_if=lambda value: value is None)
    correlation: Correlation | None = Field(default=None, exclude_if=lambda value: value is None)
    message_ref: MessageReference | None = Field(default=None, exclude_if=lambda value: value is None)
    signal_ref: SignalReference | None = Field(default=None, exclude_if=lambda value: value is None)
    completion_activity: UUID | None = Field(default=None, exclude_if=lambda value: value is None)
    payload: TypedValue | None = Field(default=None, exclude_if=lambda value: value is None)

    @model_validator(mode="after")
    def validate_address(self) -> "ProcessSignal":
        if self.completion_activity is not None:
            if any(value is not None for value in (self.signal_ref, self.message_ref, self.name, self.correlation)):
                raise ValueError("A default multi-instance Signal uses its activity occurrence")
        elif self.signal_ref is not None:
            if self.message_ref is not None or self.name is not None or self.correlation is not None:
                raise ValueError("A BPMN Signal uses its qualified reference")
        elif self.message_ref is None:
            if self.name is None or self.correlation is None or self.payload is not None:
                raise ValueError("A named signal requires a name and correlation")
        elif self.name is not None:
            raise ValueError("Select either a signal name or a BPMN Message reference")
        return self


class PendingWait(BaseModel):
    node_key: str
    flow: str | None = None
    due_at: AwareDatetime | None = None
    name: EventName | None = None
    correlation: Correlation | None = None
    message_ref: MessageReference | None = Field(default=None, exclude_if=lambda value: value is None)
    signal_ref: SignalReference | None = Field(default=None, exclude_if=lambda value: value is None)
    completion_activity: UUID | None = Field(default=None, exclude_if=lambda value: value is None)
    payload_type: ValueType | None = Field(default=None, exclude_if=lambda value: value is None)
    payload_item: EventItem | None = Field(default=None, exclude_if=lambda value: value is None)
    trigger: str | None = Field(default=None, exclude_if=lambda value: value is None)
    parallel_multiple: bool = Field(default=False, exclude_if=lambda value: not value)

    def matches(self, signal: ProcessSignal) -> bool:
        expected = self.payload_item or self.payload_type
        if self.completion_activity is not None or signal.completion_activity is not None:
            return self.completion_activity == signal.completion_activity and matches_payload(signal.payload, expected)
        if self.signal_ref is not None or signal.signal_ref is not None:
            return self.signal_ref == signal.signal_ref and matches_payload(signal.payload, expected)
        return ((self.name is not None or self.message_ref is not None)
            and self.name == signal.name and self.message_ref == signal.message_ref and self.correlation == signal.correlation
            and matches_payload(signal.payload, expected))


class WakeReceipt(BaseModel):
    kind: Literal["timer", "event", "multiple"]
    node_key: str
    flow: str | None = None
    at: AwareDatetime
    event: ProcessSignal | None = None
    trigger: str | None = Field(default=None, exclude_if=lambda value: value is None)
    triggers: list["WakeReceipt"] = Field(default_factory=lambda: list[WakeReceipt](), exclude_if=lambda value: not value)


class ScopeTrigger(BaseModel):
    handler: str
    anchor: UUID
    scope: str
    scopes: list[str]
    interrupting: bool
    boundary_flow: str | None = None
    trigger_key: str | None = Field(default=None, exclude_if=lambda value: value is None)
    parallel_multiple: bool = Field(default=False, exclude_if=lambda value: not value)


class ScopeTimer(ScopeTrigger):
    due_at: AwareDatetime
    cycle: TimerCycleCursor | None = None


class ScopeMessage(ScopeTrigger):
    wait: PendingWait
    armed_at: AwareDatetime | None = Field(default=None, exclude_if=lambda value: value is None)


def scope_messages(run: ProcessRun) -> list[ScopeMessage]:
    return [ScopeMessage.model_validate(item) for item in run.engine_metadata.get("native", {}).get("scope_messages", [])]


def activate_timer(node: Node, data: dict[str, Any], started: datetime, *, typed: bool = False) -> tuple[datetime | None, TimerCycleCursor | None]:
    return activate_timer_settings(TimerSettings.model_validate(node.config), data, started, node_id=node.id, typed=typed)


def activate_timer_settings(timer: TimerSettings, data: dict[str, Any], started: datetime, *,
                            node_id: str, typed: bool = False) -> tuple[datetime | None, TimerCycleCursor | None]:
    if (expression := timer.timer_expression) is not None:
        try:
            value = evaluate_timer_expression(expression.expression, {name: unwrap(item) for name, item in data.items()} if typed else data)
            if expression.mode == "timeDate":
                return parse_timer_date(value), None
            if expression.mode == "timeDuration":
                return parse_duration(value).at(started, 1), None
            cycle = parse_cycle(value).activate(started)
            return (cycle.due(), cycle) if cycle is not None else (None, None)
        except (OverflowError, ValueError) as error:
            raise ValueError(f"{node_id}: invalid BPMN {expression.mode} expression result: {error}") from error
    if timer.time_cycle is not None:
        cycle = parse_cycle(timer.time_cycle).activate(started)
        return (cycle.due(), cycle) if cycle is not None else (None, None)
    if timer.time_duration is not None:
        return parse_duration(timer.time_duration).at(started, 1), None
    due = started + timedelta(seconds=timer.delay_seconds) if timer.delay_seconds else timer.at
    if timer.date_variable is not None:
        value = data.get(timer.date_variable)
        raw = unwrap(value) if value is not None else None
        if not isinstance(raw, str):
            raise ValueError(f"{node_id}: the deadline input must contain a datetime")
        due = datetime.fromisoformat(raw)
    if due is None:
        raise ValueError(f"{node_id}: the timer needs a deadline")
    return due, None


def activate_wait(node: Node, data: dict[str, Any], started: datetime, *, flow: Flow | None = None,
                  correlation: str | None = None, typed: bool = False, correlation_keys: bool = False) -> PendingWait:
    flow_id = flow.id if flow else None
    if node.kind == "timer":
        due, _ = activate_timer(node, data, started, typed=typed)
        return PendingWait(node_key=node.id, flow=flow_id, due_at=due)
    binding = node.event_data
    payload_type = binding.variable_type if binding is not None else None
    collection = binding.declaration() if binding is not None and binding.collection else None
    if node.signal is not None:
        return PendingWait(node_key=node.id, flow=flow_id, signal_ref=node.signal.reference,
            payload_type=payload_type, payload_item=collection)
    if node.message is None:
        config = EventSettings.model_validate(node.config)
        name, variable = config.event_name, config.correlation_variable
    else:
        name, variable = None, None if correlation_keys else node.config.get("correlation_variable")
    if correlation is None and variable is not None:
        value = data.get(variable)
        correlation = unwrap(value) if value is not None else None
        if not isinstance(correlation, str):
            raise ValueError(f"{node.id}: the event needs its correlation input")
    return PendingWait(node_key=node.id, flow=flow_id, name=name, correlation=correlation,
        message_ref=node.message.reference if node.message is not None else None,
        payload_type=payload_type, payload_item=collection)


def activate_waits(node: Node, data: dict[str, Any], at: datetime, *, typed: bool, flow: Flow | None = None) -> list[PendingWait]:
    if not node.catch_triggers:
        return [activate_wait(node, data, at, flow=flow, typed=typed)]
    from .bpmn import MessageEventAlternative, TimerEventAlternative

    waits: list[PendingWait] = []
    for key, trigger in node.keyed_event_triggers():
        if isinstance(trigger, TimerEventAlternative):
            due, _ = activate_timer_settings(trigger.timer, data, at, node_id=node.id, typed=typed)
            wait = PendingWait(node_key=node.id, flow=flow.id if flow is not None else None, due_at=due)
        else:
            receiver = (node.model_copy(update={"message": trigger.message, "message_data": trigger.data})
                if isinstance(trigger, MessageEventAlternative) else
                node.model_copy(update={"signal": trigger.signal, "signal_data": trigger.data}))
            wait = activate_wait(receiver, data, at, flow=flow, typed=typed)
        waits.append(wait.model_copy(update={"trigger": key, "parallel_multiple": node.parallel_multiple}))
    return waits


async def parallel_retry_signals(run: ProcessRun, graph: "Workflow", gateway: str,
                                 start: ProcessSignal) -> tuple[dict[str, ProcessSignal], dict[str, dict[str, Any]]]:
    """Read accepted signals from the original root branches of a terminal run."""
    from .bpmn import Workflow

    old = Workflow.model_validate(run.launch_snapshot["definition"]["graph"])
    flows = old.outgoing(gateway)
    targets = {flow.id: flow.target for flow in flows}
    signals = {key: ProcessSignal.model_validate(value)
        for key, value in run.launch_snapshot.get("start_parallel_replay", {}).items()}
    routes: dict[str, dict[str, Any]] = dict(run.launch_snapshot.get("start_parallel_routes", {}))
    rows = await get_db().execute(select(ProcessRunEvent.payload, ProcessNodeRun.node_key,
        ProcessNodeRun.context["incoming_flow"].astext)
        .join(ProcessNodeRun, ProcessNodeRun.id.cast(String) == ProcessRunEvent.payload["receipt"]["occurrence_id"].astext)
        .where(ProcessRunEvent.run_id == run.id, ProcessNodeRun.run_id == run.id,
            ProcessRunEvent.event_type == "run.signal.received",
            ProcessNodeRun.context["incoming_flow"].astext.in_(targets)).order_by(ProcessRunEvent.id))
    for payload, node_key, flow_id in rows:
        if targets.get(flow_id) != node_key:
            continue
        signal = ProcessSignal.model_validate(payload["event"])
        if signals.setdefault(node_key, signal) != signal:
            raise ValueError(f"{node_key}: conflicting accepted Messages in the previous run")
        if route := payload.get("message_route"):
            if routes.setdefault(node_key, route) != route:
                raise ValueError(f"{node_key}: conflicting Message routes in the previous run")
    current = {flow.target for flow in graph.outgoing(gateway)}
    seen = {start.event_id}
    for target, signal in signals.items():
        if (target not in current or target == run.launch_snapshot.get("start_event_id") or signal.event_id in seen
                or not activate_wait(graph.node(target), {}, datetime.now(timezone.utc), correlation=start.correlation,
                    correlation_keys=target in routes).matches(signal)):
            raise ValueError(f"{target}: the saved BPMN revision cannot replay this Message")
        seen.add(signal.event_id)
    return signals, routes


def expired_timer(candidates: list[PendingWait], at: datetime) -> WakeReceipt | None:
    first = min((item for item in candidates if item.due_at is not None and item.due_at <= at),
                key=lambda item: (item.due_at or at, item.node_key), default=None)
    if first is None or first.due_at is None:
        return None
    return WakeReceipt(kind="timer", node_key=first.node_key, flow=first.flow, at=first.due_at, trigger=first.trigger)


def same_wait_branch(first: PendingWait, second: PendingWait) -> bool:
    return first.node_key == second.node_key and first.flow == second.flow


def winning_timer_due(candidates: list[PendingWait], at: datetime) -> bool:
    return any(wait.due_at is not None and wait.due_at <= at and (not wait.parallel_multiple
        or all(other.due_at is not None and other.due_at <= at for other in candidates if same_wait_branch(wait, other)))
        for wait in candidates)


def pending_waits(occurrence: ProcessNodeRun) -> list[PendingWait]:
    return [PendingWait.model_validate(value) for value in occurrence.context.get("pending_waits", [])]


def capture_wait_receipt(occurrence: ProcessNodeRun, receipt: WakeReceipt) -> WakeReceipt | None:
    """Keep partial receipts on the token and latch exactly one winning branch."""
    context = occurrence.context
    if receipt.trigger is not None:
        candidates = pending_waits(occurrence)
        candidate = next(wait for wait in candidates if (wait.node_key, wait.flow, wait.trigger)
            == (receipt.node_key, receipt.flow, receipt.trigger))
        parts = [receipt]
        if candidate.parallel_multiple:
            pending = [wait for wait in candidates if wait != candidate]
            groups = dict(context.get("multiple_wait_receipts", {}))
            branch = candidate.flow or ""
            parts = [*(WakeReceipt.model_validate(raw) for raw in groups.get(branch, [])), receipt]
            if any(same_wait_branch(wait, candidate) for wait in pending):
                groups[branch] = [part.model_dump(mode="json", exclude_none=True) for part in parts]
                occurrence.context = {**context, "multiple_wait_receipts": groups,
                    "pending_waits": [wait.model_dump(mode="json") for wait in pending]}
                return None
        receipt = WakeReceipt(kind="multiple", node_key=receipt.node_key, flow=receipt.flow,
            at=max(part.at for part in parts), triggers=parts)
    occurrence.context = {**context, "wake_receipt": receipt.model_dump(mode="json")}
    return receipt


async def signal_run(identity: UUID, actor: int | AgentManagementScope, signal: ProcessSignal) -> dict[str, Any]:
    """Settle one armed occurrence under the same run lock used by the engine."""
    if signal.completion_activity is not None:
        raise ValueError("Default multi-instance Signals are emitted by the activity")
    if signal.signal_ref is not None:
        raise ValueError("Qualified Signals are broadcast by BPMN events")
    from .native_runs import require_run

    await require_run(identity, actor, control=True)
    db = get_db()
    run = await db.scalar(select(ProcessRun).where(ProcessRun.id == identity)
                          .with_for_update().execution_options(populate_existing=True))
    assert run is not None
    receipt = await accept_signal(run, signal)
    await db.commit()
    return receipt


def _accepts_signals(run: ProcessRun) -> bool:
    from .process_service import TERMINAL_STATUSES

    state = run.engine_metadata.get("native", {})
    return (run.status not in TERMINAL_STATUSES and run.status != "cancelling"
        and state.get("status") not in TERMINAL_STATUSES and not state.get("cancel_requested"))


async def matching_signal_waits(run: ProcessRun, signal: ProcessSignal, *, at: datetime,
                                node_keys: Collection[str] | None = None, occurrence_id: UUID | None = None,
                                scope_key: str | None = None, admit_parallel_start: bool = False
                                ) -> tuple[list[tuple[ProcessNodeRun, PendingWait]], list[tuple[ScopeMessage, ProcessNodeRun]]]:
    """Read eligible waits. Settlement must repeat the check under the run lock."""
    if not _accepts_signals(run):
        return [], []
    db = get_db()
    query = select(ProcessNodeRun).where(
        ProcessNodeRun.run_id == run.id, ProcessNodeRun.status == "waiting",
        ProcessNodeRun.context["pending_waits"].as_string().is_not(None),
    )
    if occurrence_id is not None:
        query = query.where(ProcessNodeRun.id == occurrence_id)
    matches: list[tuple[ProcessNodeRun, PendingWait]] = []
    if scope_key is None:
        from .signal_dispatch import has_signal_before

        for occurrence in await db.scalars(query.execution_options(populate_existing=True)):
            candidates = pending_waits(occurrence)
            if occurrence.context.get("wake_receipt") or winning_timer_due(candidates, at):
                continue
            if occurrence.context.get("parallel_correlation") and not admit_parallel_start:
                continue
            if (signal.signal_ref is None and any(item.signal_ref is not None for item in candidates)
                    and await has_signal_before(occurrence.id, at)):
                continue
            matches.extend((occurrence, item) for item in candidates
                if (node_keys is None or item.node_key in node_keys) and item.matches(signal))
    from .native_engine import NativeProcessEngine

    scoped = [(subscription, anchor) for subscription in scope_messages(run)
        if (node_keys is None or subscription.wait.node_key in node_keys) and subscription.wait.matches(signal)
        and (occurrence_id is None or scope_key == subscription.scope and occurrence_id == subscription.anchor)
        and (subscription.armed_at is None or subscription.armed_at <= at)
        and (anchor := await NativeProcessEngine.active_message_scope(run, subscription)) is not None]
    return matches, scoped


async def accept_signal(run: ProcessRun, signal: ProcessSignal, *, node_key: str | None = None,
                        node_keys: Collection[str] | None = None,
                        occurrence_id: UUID | None = None, emitted_at: datetime | None = None,
                        scope_key: str | None = None, message_route: dict[str, Any] | None = None) -> dict[str, Any]:
    """Accept a signal under the caller's run lock and in the caller's transaction."""
    db = get_db()
    identity = run.id
    key = f"signal:{signal.event_id}"
    previous = await db.scalar(select(ProcessRunEvent).where(ProcessRunEvent.run_id == identity, ProcessRunEvent.event_id == key))
    if previous is not None:
        if previous.payload.get("event") != signal.model_dump(mode="json"):
            raise ValueError("This event ID was already used for a different signal")
        return dict(previous.payload["receipt"])
    state: dict[str, Any] = dict(run.engine_metadata.get("native", {}))
    if not _accepts_signals(run):
        raise ValueError("This run no longer accepts events")
    at = emitted_at or datetime.now(timezone.utc)
    matches, scoped = await matching_signal_waits(run, signal, at=at, node_keys=(node_key,) if node_key is not None else node_keys,
        occurrence_id=occurrence_id, scope_key=scope_key, admit_parallel_start=message_route is not None)
    if len(matches) + len(scoped) != 1:
        raise ValueError("Expected exactly one active wait for this event and correlation")
    if scoped:
        from .native_engine import NativeProcessEngine

        subscription, anchor = scoped[0]
        candidate = subscription.wait
        occurrence = await NativeProcessEngine.admit_scope_message(run, subscription, anchor, signal)
        pending_scope_start = occurrence is None
        occurrence = occurrence if occurrence is not None else anchor
        state = dict(run.engine_metadata["native"])
    else:
        pending_scope_start = False
        occurrence, candidate = matches[0]
        capture_wait_receipt(occurrence, WakeReceipt(kind="event", node_key=candidate.node_key, flow=candidate.flow,
            at=at, event=signal, trigger=candidate.trigger))
    if state.pop("wait_refresh_at", None) is not None:
        run.engine_metadata = {**run.engine_metadata, "next_refresh_at": None, "native": state}
    return record_signal_receipt(run, occurrence.id, candidate.node_key, signal, message_route=message_route,
        pending_scope_start=pending_scope_start)


def record_signal_receipt(run: ProcessRun, occurrence_id: UUID, node_key: str, signal: ProcessSignal,
                          *, replayed_from: str | None = None, message_route: dict[str, Any] | None = None,
                          deferred_start: bool = False, pending_scope_start: bool = False) -> dict[str, Any]:
    receipt: dict[str, Any] = {"run_id": str(run.id), "occurrence_id": str(occurrence_id), "node_key": node_key}
    if pending_scope_start:
        receipt["pending_scope_start"] = True
    payload: dict[str, Any] = {"event": signal.model_dump(mode="json"), "receipt": receipt}
    if replayed_from is not None:
        payload["replayed_from"] = replayed_from
    if message_route is not None:
        payload["message_route"] = message_route
    if deferred_start:
        payload["deferred_start"] = True
    get_db().add(ProcessRunEvent(run_id=run.id, event_id=f"signal:{signal.event_id}", source="native",
        event_type="run.signal.received", payload=payload))
    return receipt
