"""Short, durable BPMN scheduling passes. No Python recursion across process calls."""

from __future__ import annotations

from collections.abc import Callable, Iterable
from copy import deepcopy
from dataclasses import dataclass, replace
from datetime import datetime, timedelta, timezone
from html import escape
import json
from typing import Any, Literal, cast
from uuid import UUID, uuid4, uuid5

from pydantic import BaseModel, ConfigDict
from sqlalchemy import select, func, update
from sqlalchemy.dialects.postgresql import array
from sqlalchemy.exc import SQLAlchemyError

from app.work import WorkCreate, WorkStatus, work_service, get_work_outcome_observation
from core.database import get_db

from . import process_service
from .bpmn import (ACTIVITY_KINDS, ATTACHED_EVENT_KINDS, BOUNDARY_KINDS, GALARIS, MAX_SAFE_CARDINALITY, PYTHON_ACTIVITY_KINDS, Flow, ForeachSettings, MultiInstanceCardinality,
    MultiInstanceCollection, MultiInstanceComplexBehavior, MultiInstanceErrorRule, MultiInstanceEscalationRule, MultiInstanceExpressionCardinality,
    MultiInstanceMessageRule, MultiInstanceNotification,
    CompensationEvent, MultiInstanceVariableCardinality, MultipleEndCompensation, MultipleEndError, MultipleEndEscalation,
    MessageEventAlternative, SignalEventAlternative, TimerEventAlternative, MultipleEndTerminate, Node, Workflow,
    decision_activity, activity_variables, human_activity_variables,
    selected_variables, normalize_activity_result, subprocess_entries)
from .bpmn_xpath import AssociationContext, evaluate_condition, evaluate_loop_condition
from .bpmn_calls import CallOutputs, MissingCallInputs, resolve_called_process
from .bpmn_collaboration import MessageRoute
from .activity_prompts import build_activity_prompt
from .llm_decisions import simple_llm, observe_decision, stop_decision
from .values import (MAX_NODES, MAX_VALUE_BYTES, Variable, normalize_patch, validate_values, loads_values, unwrap,
    external_patch, validate_resource_constraints, ValueContractError, TypedValue, wrap_external)
from .expressions import evaluate, resolve
from .engine import ProcessEngineError
from .models import ProcessMessageDispatch, ProcessNodeAttempt, ProcessNodeRun, ProcessRun, ProcessRunEvent
from .native_compensation import compensation_schedule, completed_compensable_calls, queue_called_compensation
from .parallel_starts import ParallelStartReceipt, drop_scoped_parallel_starts, stage_scoped_parallel_start, validate_parallel_start
from .message_dispatch import ConversationStartReceipt, enqueue_message_payload, enqueue_message_payloads, enqueue_messages
from .bpmn_event_data import EventDataBinding, matches_payload, missing_association_sources, outgoing_payload, received_payload
from .signal_dispatch import enqueue_completion_signal, enqueue_signal, has_pending_scope_signal, has_signal_before
from .wait_events import (WAIT_KINDS, MessageReference, PendingWait, ProcessSignal, ScopeMessage, ScopeTimer, ScopeTrigger, SignalReference, WakeReceipt, activate_timer,
    activate_timer_settings, activate_wait, activate_waits, capture_wait_receipt,
    expired_timer, pending_waits, record_signal_receipt, scope_messages)
from .run_data import (RunDataConflictError, integrate_workflow_values, workflow_attachment_receipt,
    create_workflow_attachment, occurrence_workspace, read_run_workspace, run_files, with_data_reads, initialize_run_data)
from .schemas import (EngineError, EngineProcessDefinition, EngineRunReference, EngineRunSnapshot,
                      EngineStartResult, ProcessEngineHealth, ProcessStartPayload, ProcessFileInput)

FRONTIER_BATCH_SIZE = 50
GATEWAY_FRAME_KEYS = ("body_path", "return_node", "parallel_instance")


@dataclass
class ComplexGatewayPass:
    flows: list[Flow]
    arrivals: list[ProcessNodeRun]
    context: dict[str, Any]
    starting: bool


class BoundaryActivityError(ProcessEngineError):
    """An activity outcome that can safely select a modeled error branch."""

    def __init__(self, code: str, message: str, *, payload: dict[str, Any] | None = None) -> None:
        super().__init__(code, message)
        self.payload = payload


class EscalationEmission(BaseModel):
    model_config = ConfigDict(extra="forbid")
    occurrence: UUID
    code: str
    node_name: str
    payload: TypedValue | None = None
    item_contract: tuple[str, str, bool] | None = None

    def event_data(self, receiver: Node | None = None) -> dict[str, Any]:
        data: dict[str, Any] = {"code": self.code, "node_name": self.node_name}
        if self.payload is not None:
            if receiver is not None and receiver.escalation_data is not None and self.item_contract != receiver.escalation_data.contract:
                raise ValueError(f"{receiver.id}: the received Escalation does not match its ItemDefinition")
            data["payload"] = self.payload.model_dump(mode="json")
        return data


def has_bpmn_caller(run: ProcessRun) -> bool:
    return run.parent_run_id is not None and run.caller_node_attempt_id is not None and run.work_id is None


def error_boundary(graph: Workflow, activity: str, code: str) -> Flow | None:
    handlers = {graph.node(flow.target).config.get("error_code"): flow for flow in graph.outgoing(activity)
        if graph.node(flow.target).kind == "error_boundary"}
    return handlers.get(code) or handlers.get(None)


def error_event_handler(graph: Workflow, code: str) -> str | None:
    handlers = {entry.config.get("error_code"): node.id for node in graph.nodes
        if node.event_subprocess and node.body is not None
        for entry in node.body.nodes if entry.start_event == "error"}
    return handlers.get(code) or handlers.get(None)


def now() -> datetime:
    return datetime.now(timezone.utc)


def local_graph(run: ProcessRun, occurrence: ProcessNodeRun, *, body_path: list[str] | None = None) -> Workflow:
    # Keep frozen activity identities for cancellation and lost-receipt recovery.
    # Definition editing separately removes retired, unreachable recovery paths.
    frozen: dict[str, Any] = deepcopy(run.launch_snapshot["definition"]["graph"])
    pending = [frozen]
    while pending:
        body = pending.pop()
        body.pop("error_handler", None)
        for node in cast(list[dict[str, Any]], body.get("nodes", [])):
            cast(dict[str, Any], node.get("config", {})).pop("catch", None)
            if isinstance(node.get("body"), dict):
                pending.append(cast(dict[str, Any], node["body"]))
    graph = Workflow.model_validate(frozen)
    for key in occurrence.context.get("body_path", []) if body_path is None else body_path:
        body = graph.node(key).body
        if body is None:
            raise ValueError("Subprocess graph is missing")
        if body.execution_agent_id is None:
            body.execution_agent_id = graph.execution_agent_id
        body.variables = graph.variables
        body.actors = list({actor.id: actor for actor in [*graph.actors, *body.actors]}.values())
        graph = body
    return graph


def enqueue(run: ProcessRun, node_key: str, context: dict[str, Any], *, occurrence: UUID | None = None,
            predecessors: tuple[UUID, ...] = ()) -> ProcessNodeRun:
    identity = occurrence or uuid4()
    state = deepcopy(run.engine_metadata.get("native", {}))
    order = int(state.get("frontier_sequence", 0)) + 1
    state["frontier_sequence"] = order
    run.engine_metadata = {**run.engine_metadata, "native": state}
    token_context = deepcopy(context)
    token_context.pop("data_predecessors", None)
    token_context.pop("scoped_data_writers", None)
    token_context["token_predecessors"] = [str(parent) for parent in predecessors]
    node = ProcessNodeRun(id=identity, run_id=run.id, node_key=node_key,
        occurrence=str(identity), admission_order=order, status="ready", context=token_context)
    get_db().add(node)
    return node


def set_scope_timers(run: ProcessRun, timers: list[ScopeTimer]) -> None:
    state = dict(run.engine_metadata["native"])
    if timers:
        state["scope_timers"] = [timer.model_dump(mode="json") for timer in timers]
    else:
        state.pop("scope_timers", None)
    run.engine_metadata = {**run.engine_metadata, "native": state}


def scope_timers(run: ProcessRun) -> list[ScopeTimer]:
    return [ScopeTimer.model_validate(timer) for timer in run.engine_metadata["native"].get("scope_timers", [])]


def set_scope_messages(run: ProcessRun, messages: list[ScopeMessage]) -> None:
    state = dict(run.engine_metadata["native"])
    if messages:
        state["scope_messages"] = [message.model_dump(mode="json") for message in messages]
    else:
        state.pop("scope_messages", None)
    run.engine_metadata = {**run.engine_metadata, "native": state}


def drop_scope_triggers(run: ProcessRun, scopes: set[str], *, preserve_boundary: UUID | None = None) -> None:
    timers = scope_timers(run)
    remaining = [timer for timer in timers if timer.anchor == preserve_boundary or scopes.isdisjoint(timer.scopes)]
    if len(remaining) != len(timers):
        set_scope_timers(run, remaining)
    messages = scope_messages(run)
    remaining_messages = [message for message in messages if message.anchor == preserve_boundary or scopes.isdisjoint(message.scopes)]
    if len(remaining_messages) != len(messages):
        set_scope_messages(run, remaining_messages)
    drop_scoped_parallel_starts(run, scopes)


def register_scope_timers(run: ProcessRun, timers: list[ScopeTimer]) -> None:
    if timers:
        set_scope_timers(run, [*scope_timers(run), *timers])


def execution_scope(context: dict[str, Any]) -> str:
    owner: str = context.get("return_node", "root")
    parallel: list[str] = context.get("parallel_scopes", [])
    return next((key for key in parallel if key.startswith(owner + ":")), owner)


def prepare_multiple_scope_triggers(node: Node, subscription: ScopeTrigger, data: dict[str, Any], admitted: datetime, *,
                                   typed: bool) -> tuple[list[ScopeTimer], list[ScopeMessage]]:
    timers: list[ScopeTimer] = []
    messages: list[ScopeMessage] = []
    for key, trigger in node.keyed_event_triggers():
        fields = subscription.model_copy(update={"trigger_key": key, "parallel_multiple": node.parallel_multiple}).model_dump()
        if isinstance(trigger, TimerEventAlternative):
            due, cycle = activate_timer_settings(trigger.timer, data, admitted, node_id=node.id, typed=typed)
            if due is not None:
                timers.append(ScopeTimer(**fields, due_at=due, cycle=cycle))
        else:
            receiver = (node.model_copy(update={"message": trigger.message, "message_data": trigger.data})
                if isinstance(trigger, MessageEventAlternative) else
                node.model_copy(update={"signal": trigger.signal, "signal_data": trigger.data}))
            messages.append(ScopeMessage(**fields, wait=activate_wait(receiver, data, admitted),
                armed_at=admitted if isinstance(trigger, SignalEventAlternative) else None))
    return timers, messages


def prepare_scope_triggers(graph: Workflow, anchor: UUID, context: dict[str, Any], admitted: datetime
                           ) -> tuple[list[ScopeTimer], list[ScopeMessage]]:
    starts = [(node.id, entry) for node in graph.nodes if node.event_subprocess and node.body is not None
        for entry in node.body.nodes if entry.start_event in {"timer", "message", "signal", "multiple"}]
    if not starts:
        return [], []
    parallel: list[str] = context.get("parallel_scopes", [])
    scope = execution_scope(context)
    scopes = ["root", *context.get("ancestors", []), *parallel]
    data = {**context["values"]["data"], **context.get("foreach_items", {})}
    timers: list[ScopeTimer] = []
    messages: list[ScopeMessage] = []
    for handler, start in starts:
        if start.start_triggers:
            subscription = ScopeTrigger(handler=handler, anchor=anchor, scope=scope, scopes=scopes,
                interrupting=start.start_interrupting)
            more_timers, more_messages = prepare_multiple_scope_triggers(
                start, subscription, data, admitted, typed=graph.typed)
            timers.extend(more_timers)
            messages.extend(more_messages)
        elif start.start_event in {"message", "signal"}:
            messages.append(ScopeMessage(handler=handler, anchor=anchor, scope=scope, scopes=scopes,
                interrupting=start.start_interrupting, wait=activate_wait(start, data, admitted),
                armed_at=admitted if start.signal is not None else None))
        else:
            due, cycle = activate_timer(start, data, admitted, typed=graph.typed)
            if due is not None:
                timers.append(ScopeTimer(handler=handler, anchor=anchor, scope=scope, scopes=scopes,
                    due_at=due, interrupting=start.start_interrupting, cycle=cycle))
    return timers, messages


def register_scope_triggers(run: ProcessRun, timers: list[ScopeTimer], messages: list[ScopeMessage]) -> None:
    register_scope_timers(run, timers)
    if messages:
        set_scope_messages(run, [*scope_messages(run), *messages])


SCOPE_CONTEXT_FIELDS = frozenset({"return_node", "body_path", "ancestors", "foreach_index", "foreach_items", "parallel_instance",
    "parallel_scopes", "scoped_outputs", "scoped_properties", "scope_iteration", "compensation_scope", "error_compensation_scope",
    "inactive_error_handlers", "boundary_handlers"})


@dataclass(frozen=True)
class CompensationScope:
    graph: Workflow
    owner: str | None
    parallel: str | None = None
    iteration: int | None = None
    source_run: UUID | None = None
    named_activity: str | None = None

    @classmethod
    def of(cls, graph: Workflow, occurrence: ProcessNodeRun) -> CompensationScope:
        owner = occurrence.context.get("return_node")
        scope = execution_scope(occurrence.context)
        return cls(graph, owner, scope if scope not in {owner, "root"} else None,
            occurrence.context.get("scope_iteration"), occurrence.run_id)


def event_subprocess_context(anchor: ProcessNodeRun, scope: str) -> dict[str, Any]:
    context = {key: value for key, value in anchor.context.items() if key in SCOPE_CONTEXT_FIELDS}
    context.update(forks=[], values={"results": {}},
        event_handler_scopes=[*anchor.context.get("event_handler_scopes", []), scope])
    return context


def body_entry(node: Node, occurrence: ProcessNodeRun, context: dict[str, Any]) -> tuple[list[str], dict[str, Any]]:
    identity = str(occurrence.id)
    child = {key: value for key, value in context.items() if key not in {
        "loop", "converged", "boundary_timers_armed", "boundary_events_armed", "scoped_property_values", "compensation_after"}}
    child.update(return_node=identity, ancestors=[*context.get("ancestors", []), identity], forks=[],
        scope_iteration=context.get("loop", {}).get("index", 0))
    if node.body is None:
        # Direct repetitions use the persisted marker for inner activity occurrences.
        child["multi_instance_child"] = True
        return [node.id], child
    child["body_path"] = [*context.get("body_path", []), node.id]
    return subprocess_entries(node.body), child


def open_body_properties(body: Workflow, context: dict[str, Any], anchor: UUID) -> None:
    if body.local_properties:
        local = {prop.binding.variable: str(anchor) for prop in body.local_properties}
        context["scoped_properties"] = {**context.get("scoped_properties", {}), **local}
        values = context["values"]
        context["values"] = {**values, "data": {name: value for name, value in values["data"].items() if name not in local}}


def enqueue_iterations(run: ProcessRun, node: Node, starts: list[str], contexts: list[dict[str, Any]],
                             *, predecessors: tuple[UUID, ...]) -> None:
    settings = node.multi_instance
    admitted = now()
    entries: list[tuple[UUID, dict[str, Any]]] = []
    timers: list[ScopeTimer] = []
    messages: list[ScopeMessage] = []
    for context in contexts:
        anchor = uuid4()
        scopes: dict[str, str] = dict(context.get("scoped_outputs", {}))
        if isinstance(settings, MultiInstanceCollection):
            scopes.pop(settings.item_variable, None)
        if node.body is not None and settings is not None and settings.output is not None:
            # The instance start occurrence owns the value shared by its branches.
            scopes[settings.output.item_variable] = str(anchor)
        entry = {**context, "scoped_outputs": scopes}
        entries.append((anchor, entry))
        if node.body is not None:
            open_body_properties(node.body, entry, anchor)
            iteration_timers, iteration_messages = prepare_scope_triggers(node.body, anchor, entry, admitted)
            timers.extend(iteration_timers)
            messages.extend(iteration_messages)
    for anchor, entry in entries:
        for index, start in enumerate(starts):
            enqueue(run, start, entry, occurrence=anchor if index == 0 else None, predecessors=predecessors)
    register_scope_triggers(run, timers, messages)


def expression_context(occurrence: ProcessNodeRun) -> dict[str, Any]:
    return occurrence.context.get("values", {})


def can_report_unmatched_convergence(run: ProcessRun, occurrence: ProcessNodeRun) -> bool:
    context = occurrence.context
    if (occurrence.status != "waiting" or "stop_scopes" in context.get("loop", {})
            or "terminate_scope" in context or "boundary_completion" in context):
        return False
    graph = local_graph(run, occurrence)
    node = graph.node(occurrence.node_key)
    if graph.synchronizes_all_inputs(node) or node.conditional_gateway is not None:
        return False
    return (node.kind in {"parallel", "subprocess", "for", "while", "foreach"}
        or graph.typed and graph.token_semantics == "galaris"
        and len(graph.incoming(node.id, include_loop_returns=False)) > 1 and not context.get("converged"))


def inclusive_merge_blockers(graph: Workflow, gateway: str, occupied_flows: set[str], *, include_shared_paths: bool = False) -> set[str]:
    """Find sources that can reach an empty input before crossing the gateway."""
    arrivals = graph.incoming(gateway)
    if all(flow.id in occupied_flows for flow in arrivals):
        return set()
    boundaries = {node.id for node in graph.nodes if node.kind in BOUNDARY_KINDS}
    upstream: dict[str, list[str]] = {}
    for flow in graph.flows:
        if flow.source != gateway and flow.target != gateway and flow.target not in boundaries:
            upstream.setdefault(flow.target, []).append(flow.source)
    for source, target in graph.link_targets().items():
        upstream.setdefault(target, []).append(source)

    def predecessors(occupied: bool) -> set[str]:
        pending = [flow.source for flow in arrivals if (flow.id in occupied_flows) == occupied]
        seen: set[str] = set()
        while pending:
            source = pending.pop()
            if source not in seen:
                seen.add(source)
                pending.extend(upstream.get(source, ()))
        return seen

    # A qualifying path must stop at an incoming flow without crossing this gateway.
    return predecessors(False) if include_shared_paths else predecessors(False) - predecessors(True)


def conditional_flows(flows: list[Flow], node: Node, data: dict[str, Any], *, allow_empty: bool = False,
                      observed: Callable[[str, bool], None] | None = None) -> list[Flow]:
    gateway = node.conditional_gateway
    default = gateway.default_flow if gateway is not None else node.default_flow
    matching: list[Flow] = []
    fallback = None
    for flow in flows:
        if flow.id == default:
            fallback = flow
            continue
        accepted = flow.condition is None or evaluate_condition(flow.condition, data)
        if flow.condition is not None and observed is not None:
            observed(flow.condition, accepted)
        if accepted:
            matching.append(flow)
            if node.kind == "if":
                break
    if matching:
        return matching
    if fallback is not None:
        return [fallback]
    if allow_empty:
        return []
    if gateway is None:
        raise ValueError(f"{node.id}: no activity sequence flow matched and no default flow is defined")
    family = "exclusive" if node.kind == "if" else node.kind
    raise ValueError(f"{node.id}: no {family} gateway condition matched and no default flow is defined")


def joined_predecessors(arrivals: list[ProcessNodeRun]) -> list[str]:
    return list(dict.fromkeys(parent for arrival in arrivals for parent in arrival.context.get("token_predecessors", [])))


def merged_gateway_context(arrivals: list[ProcessNodeRun], canonical: ProcessNodeRun) -> dict[str, Any]:
    common: list[dict[str, Any]] = deepcopy(arrivals[0].context.get("forks", []))
    for arrival in arrivals[1:]:
        other: list[dict[str, Any]] = arrival.context.get("forks", [])
        length = 0
        for left, right in zip(common, other):
            if left["key"] != right["key"]:
                break
            length += 1
        common = common[:length]
    merged: dict[str, Any] = deepcopy(common[-1]["base"] if common else expression_context(canonical))
    results: dict[str, Any] = {}
    baseline: dict[str, Any] = common[-1]["base"].get("results", {}) if common else {}
    handlers: dict[str, str] = {}
    for arrival in arrivals:
        handlers.update(arrival.context.get("boundary_handlers", {}))
        for key, value in expression_context(arrival).get("results", {}).items():
            if key in baseline and baseline[key] == value:
                continue
            if key in results and results[key] != value:
                raise ValueError(f"Parallel branches both write results.{key}")
            results[key] = value
    merged["results"] = {**baseline, **results}
    context = {**canonical.context, "forks": common[:-1], "values": merged, "token_predecessors": joined_predecessors(arrivals)}
    if handlers:
        context["boundary_handlers"] = handlers
    return context


def detach_rejoined_boundary_handlers(graph: Workflow, occurrence: ProcessNodeRun) -> None:
    handlers: dict[str, str] = occurrence.context.get("boundary_handlers", {})
    if not handlers:
        return
    nodes = {node.id: node for node in graph.nodes}
    links = graph.link_targets()
    remaining = dict(handlers)
    for identity, source in handlers.items():
        if source not in nodes:
            continue
        active, seen = [source], {source}
        while active:
            current = active.pop()
            if current == occurrence.node_key:
                remaining.pop(identity)
                break
            successors = [flow.target for flow in graph.outgoing(current, include_loop_returns=False)]
            if current in links:
                successors.append(links[current])
            for successor in successors:
                if successor not in seen and nodes[successor].kind not in BOUNDARY_KINDS:
                    seen.add(successor)
                    active.append(successor)
    if remaining != handlers:
        occurrence.context = {**occurrence.context, "boundary_handlers": remaining}


def input_workspace(node: Node, workspace: dict[str, Any]) -> dict[str, Any]:
    """Pass references to the selected run values, without a second local registry."""
    return {**workspace, "data": {name: workspace["data"][name] for name in node.inputs if name in workspace["data"]},
        "input": {name: workspace["input"][name] for name in node.inputs if name in workspace["input"]}}


def iteration_items(node: Node, values: dict[str, Any], array_name: str, item: Variable) -> list[Any]:
    array = values["data"].get(array_name, {}).get("value")
    if not isinstance(array, list):
        raise ValueError(f"{node.id}: iteration requires a populated Array variable")
    return [normalize_patch([item], {item.name: value}, path=f"{node.id}[{index}]")[item.name]
        for index, value in enumerate(cast(list[object], array))]


def snapshot(run: ProcessRun) -> EngineRunSnapshot:
    state = run.engine_metadata.get("native", {})
    status = state.get("status", run.status)
    return EngineRunSnapshot(status=status, engine_run_id=str(run.id),
        output=state.get("output"), error=EngineError(**state["error"]) if state.get("error") else None,
        raw={"paused": state.get("paused", False)})


class NativeProcessEngine:
    code = "galaris"
    supports_cancel = True
    cancel_mode = "supported"
    start_timeout_seconds = 30.0
    refresh_timeout_seconds = 45.0

    async def health(self) -> ProcessEngineHealth:
        return ProcessEngineHealth(service_code=self.code, status="healthy", reachable=True,
            authenticated=True, supports_cancel=True, cancel_mode="supported",
            message="Durable internal BPMN engine", checked_at=now())

    async def sync_definitions(self) -> list[EngineProcessDefinition]:
        return []

    async def prepare_input(self, agent_id: int, workflow_id: str, input_data: dict[str, Any]) -> dict[str, Any]:
        return input_data

    async def start_run(self, engine_process_id: str, run: EngineRunReference, payload: ProcessStartPayload) -> EngineStartResult:
        try:
            return await self._start_run(engine_process_id, run, payload)
        except Exception as error:
            code = error.code if isinstance(error, ProcessEngineError) else "process_start_failed"
            raise ProcessEngineError(code, str(error), retryable=False) from error

    async def _start_run(self, engine_process_id: str, run: EngineRunReference, payload: ProcessStartPayload) -> EngineStartResult:
        # Admission already froze current content. Prepare durable input copies
        # before creating the frontier; business activities are admitted later.
        record = await get_db().get(ProcessRun, run.id)
        if record is None:
            raise ValueError("Process run not found")
        from .input_preparation import waiting_for_inputs
        if waiting_for_inputs(record):
            raise ValueError("Process inputs are still being collected")
        if record.status in process_service.TERMINAL_STATUSES or record.engine_metadata.get("native", {}).get("initialized"):
            return EngineStartResult(accepted=True, engine_run_id=str(run.id))
        graph = Workflow.model_validate(record.launch_snapshot["definition"]["graph"])
        scopes = [graph]
        while scopes:
            scope = scopes.pop()
            for node in scope.nodes:
                if node.transaction is not None and node.transaction.method not in {None, "##Compensate", "##compensate"}:
                    raise ProcessEngineError("transaction_method_unsupported", f"{node.id}: unsupported BPMN transaction method {node.transaction.method}")
                if node.body is not None:
                    scopes.append(node.body)
        compensation_source: str | None = record.launch_snapshot.get("compensation_source")
        if compensation_source is not None:
            source = await get_db().get(ProcessRun, UUID(compensation_source))
            handler = graph.compensation_subprocess
            if (source is None or source.process_id != record.process_id or source.launcher_agent_id != record.launcher_agent_id
                    or source.status != "success" or handler is None or handler.id != record.launch_snapshot.get("compensation_handler")):
                raise ProcessEngineError("invalid_called_compensation", "The compensation source or its handler is unavailable")
            initial_files = await run_files(source.id)
        else:
            handler = None
            initial_files = [{key: item[key] for key in ("uri", "description") if key in item}
                for item in record.launch_snapshot.get("files", [])] if graph.typed else []
        from .retry_planning import RetryCheckpoint
        checkpoint = (RetryCheckpoint.model_validate(raw_checkpoint)
            if (raw_checkpoint := record.launch_snapshot.get("retry_checkpoint")) is not None else None)
        await initialize_run_data(record.id, initial_files, checkpoint_data=checkpoint.data if checkpoint is not None else None)
        files = initial_files if graph.typed or handler is not None else await self._prepare_files(record)
        record = await self._lock(run.id)
        if files is None or record.status in process_service.TERMINAL_STATUSES or record.engine_metadata.get("native", {}).get("cancel_requested"):
            await get_db().commit()
            return EngineStartResult(accepted=True, engine_run_id=str(run.id))
        if not record.engine_metadata.get("native", {}).get("initialized"):
            raw_trigger = record.launch_snapshot.get("start_message") or record.launch_snapshot.get("start_signal")
            signal = ProcessSignal.model_validate(raw_trigger) if raw_trigger is not None else None
            start_event = record.launch_snapshot.get("start_event_id")
            parallel_receipts = record.launch_snapshot.get("parallel_start_receipts")
            if handler is not None:
                start = handler
            elif parallel_receipts is not None:
                if not isinstance(start_event, str):
                    raise ValueError("Parallel Multiple Start requires a selected event")
                start = graph.node(start_event)
                validate_parallel_start(start, [ParallelStartReceipt.model_validate(raw) for raw in parallel_receipts])
            elif signal is not None and signal.signal_ref is not None:
                start = graph.signal_start(start_event, signal.signal_ref)
            else:
                start = graph.message_start(start_event, signal.message_ref) if signal is not None else graph.select_start_event(start_event)
            gateway_flow = (graph.instantiating_gateway_flow(start)
                if start is not None and signal is not None else None)
            root = graph.node(gateway_flow.source) if gateway_flow is not None else start
            entries = [root.id] if root is not None else subprocess_entries(graph)
            if root is not None and root.instantiate and not any(node.kind == "start" for node in graph.nodes):
                entries.extend(entry for entry in subprocess_entries(graph) if not graph.node(entry).instantiate)
            if checkpoint is not None:
                entries = [checkpoint.node_key]
            context: dict[str, Any] = {"body_path": [], "forks": [], "values": {
                "input": record.input, "data": checkpoint.data if checkpoint is not None else record.input,
                "results": checkpoint.results if checkpoint is not None else {}, "files": files}}
            anchor = uuid4() if entries else None
            admitted = now()
            triggers = prepare_scope_triggers(graph, anchor, context, admitted) if anchor is not None and handler is None else None
            controls: dict[str, Any] = record.engine_metadata.get("native", {})
            state: dict[str, Any] = {"schema": 1, "status": "running", "paused": False, "breakpoints": [],
                **controls, "initialized": True, "sequence": 1}
            if not entries:
                state.update(status="success", output={})
            record.engine_metadata = {**record.engine_metadata, "native": state}
            for index, entry in enumerate(entries):
                entry_context = context
                if start is not None and root is not None and root.instantiate and entry == root.id and signal is not None:
                    receipt = WakeReceipt(kind="event", node_key=start.id, flow=gateway_flow.id if gateway_flow is not None else None,
                        at=now(), event=signal)
                    entry_context = {**context, "triggered_wait": receipt.model_dump(mode="json")}
                enqueue(record, entry, entry_context, occurrence=anchor if index == 0 else None)
            for saved in record.launch_snapshot.get("start_conversation_replay", []):
                receipt = ConversationStartReceipt.model_validate(saved)
                extra = enqueue(record, receipt.route.target_node, {**context, "event_message": receipt.event.model_dump(mode="json")})
                record_signal_receipt(record, extra.id, receipt.route.target_node, receipt.event,
                    replayed_from=record.launch_snapshot["start_conversation_replay_source"], message_route=receipt.route.model_dump(mode="json"))
            if raw_trigger is not None and record.launch_snapshot.get("start_message_route", {}).get("start_conversation") is not None:
                await self._activate_deferred_conversation_starts(record, context)
            if triggers is not None:
                register_scope_triggers(record, *triggers)
            await get_db().commit()
        return EngineStartResult(accepted=True, engine_run_id=str(run.id))

    @staticmethod
    async def _activate_deferred_conversation_starts(run: ProcessRun, context: dict[str, Any]) -> None:
        db = get_db()
        pending = await db.scalars(select(ProcessRunEvent.payload).where(ProcessRunEvent.run_id == run.id,
            ProcessRunEvent.event_type == "run.signal.received", ProcessRunEvent.payload.contains({"deferred_start": True}))
            .order_by(ProcessRunEvent.id))
        occurrences: dict[UUID, UUID] = {}
        for payload in pending:
            event = ProcessSignal.model_validate(payload["event"])
            receipt = payload["receipt"]
            identity = UUID(receipt["occurrence_id"])
            enqueue(run, receipt["node_key"], {**context, "event_message": payload["event"]}, occurrence=identity)
            occurrences[event.event_id] = identity
        if occurrences:
            await db.flush()
            for dispatch in await db.scalars(select(ProcessMessageDispatch).where(ProcessMessageDispatch.id.in_(occurrences),
                    ProcessMessageDispatch.target_run_id == run.id)):
                dispatch.target_occurrence_id = occurrences[dispatch.id]

    @staticmethod
    async def accept_conversation_start(run: ProcessRun, signal: ProcessSignal, route: MessageRoute) -> UUID | None:
        """Admit one additional root event under the same lock as the delivery receipt."""
        state = run.engine_metadata.get("native", {})
        initialized = bool(state.get("initialized"))
        previous = await get_db().scalar(select(ProcessRunEvent).where(ProcessRunEvent.run_id == run.id,
            ProcessRunEvent.event_id == f"signal:{signal.event_id}"))
        if previous is not None:
            if previous.payload.get("event") != signal.model_dump(mode="json") or previous.payload.get("message_route") != route.model_dump(mode="json"):
                raise ValueError("This event ID was already used for a different Message Start")
            return UUID(previous.payload["receipt"]["occurrence_id"]) if initialized else None
        if (initialized and state.get("status") != "running" or state.get("cancel_requested")
                or run.status in process_service.TERMINAL_STATUSES or run.status == "cancelling"):
            raise ValueError("This run is not ready to accept a Conversation Start")
        graph = Workflow.model_validate(run.launch_snapshot["definition"]["graph"])
        entry = graph.message_start(route.target_node, signal.message_ref)
        if entry.start_event != "message" or not matches_payload(signal.payload, entry.message_data):
            raise ValueError(f"{entry.id}: missing or incompatible data for the Conversation Start")
        if not initialized:
            record_signal_receipt(run, uuid4(), entry.id, signal, message_route=route.model_dump(mode="json"), deferred_start=True)
            return None
        context: dict[str, Any] = {"body_path": [], "forks": [], "values": {
            "input": run.input, "data": run.input, "results": {}, "files": []}}
        occurrence = enqueue(run, entry.id, {**context, "event_message": signal.model_dump(mode="json")})
        record_signal_receipt(run, occurrence.id, entry.id, signal, message_route=route.model_dump(mode="json"))
        state = dict(run.engine_metadata["native"])
        if state.pop("wait_refresh_at", None) is not None:
            run.engine_metadata = {**run.engine_metadata, "next_refresh_at": None, "native": state}
        return occurrence.id

    async def _workspace_values(self, run: ProcessRun, occurrence: ProcessNodeRun, *,
                                writers: dict[str, str] | None = None) -> dict[str, Any]:
        data, files = await read_run_workspace(run.id)
        if local_graph(run, occurrence).typed:
            data = validate_values(data, path="process.data")
        if writers is not None:
            writers.update(run.execution_state.get("data_writers", {}))
        data = await occurrence_workspace(data, occurrence, writers=writers)
        values = {**expression_context(occurrence), "input": run.input, "data": data, "files": files}
        occurrence.context = {**occurrence.context, "values": values}
        return values

    async def _prepare_files(self, record: ProcessRun) -> list[dict[str, Any]] | None:
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from app.file_share import ResourceContext, materialize_resource, parse_resource_uri
        from app.console import build_run_resource
        prepared: list[dict[str, Any]] = []
        for item in record.launch_snapshot.get("files", []):
            record = await self._lock(record.id)
            stopped = record.status in process_service.TERMINAL_STATUSES or record.engine_metadata.get("native", {}).get("cancel_requested")
            await get_db().commit()
            if stopped:
                return None
            key = str(item["id"])
            receipt = await workflow_attachment_receipt(record.id, key)
            if receipt is None:
                console = await build_run_resource(record.launcher_agent_id) if parse_resource_uri(item["uri"]).scheme == "console" else None
                try:
                    context = ResourceContext(agent_id=record.launcher_agent_id, runtime=item.get("runtime", "internal"),
                        work_id=record.work_id, console_resource=console)
                    with TemporaryDirectory(prefix="galaris_process_input_") as directory:
                        path = Path(directory) / "source"
                        source = await materialize_resource(context, item["uri"], path, max_bytes=process_service.PROCESS_FILE_MAX_BYTES)
                        record = await self._lock(record.id)
                        if record.status in process_service.TERMINAL_STATUSES or record.engine_metadata.get("native", {}).get("cancel_requested"):
                            await get_db().commit()
                            return None
                        receipt = await create_workflow_attachment(record.id, key=key, source_uri=item["uri"],
                            path=path, name=source.name, media_type=source.media_type)
                finally:
                    if console is not None:
                        await console.close()
            prepared.append({**receipt, "slot": item.get("slot"), "description": item.get("description", "")})
        return prepared

    async def _lock(self, identity: UUID) -> ProcessRun:
        run = await get_db().scalar(select(ProcessRun).where(ProcessRun.id == identity)
            .with_for_update().execution_options(populate_existing=True))
        if run is None:
            raise ValueError("Process run not found")
        return run

    async def get_run(self, run: EngineRunReference) -> EngineRunSnapshot:
        reference = run
        record = await self._lock(reference.id)
        if record.status == "cancelling" or record.engine_metadata.get("native", {}).get("cancel_requested"):
            await get_db().commit()
            return await self.cancel_run(reference)
        if not record.engine_metadata.get("native", {}).get("initialized") or record.status in process_service.TERMINAL_STATUSES:
            await get_db().commit()
            return snapshot(record)
        state: dict[str, Any] = deepcopy(record.engine_metadata["native"])
        if state.get("lease_until") and datetime.fromisoformat(state["lease_until"]) > now():
            await get_db().commit()
            return snapshot(record)
        claim = uuid4().hex
        state.update(lease=claim, lease_until=(now() + timedelta(seconds=120)).isoformat())
        record.engine_metadata = {**record.engine_metadata, "native": state}
        await get_db().commit()
        try:
            if state.get("status") in process_service.TERMINAL_STATUSES:
                occurrence_ids = []
            else:
                if state.get("scope_timers"):
                    await self._admit_due_scope_timers(record, claim)
                occurrence_ids = await self._frontier(record.id, claim)
            for occurrence_id in occurrence_ids:
                current = await self._fenced(record.id, claim)
                if current is None:
                    break
                state = deepcopy(current.engine_metadata["native"])
                if state.get("cancel_requested"):
                    break
                if state.get("status") in process_service.TERMINAL_STATUSES:
                    break
                # Activity commands can update the context after frontier selection and its commit.
                occurrence = await get_db().get(ProcessNodeRun, occurrence_id, populate_existing=True)
                if occurrence is None or occurrence.status not in {"ready", "waiting"}:
                    continue
                # Active effects finish under pause. A step admits one occurrence;
                # its composite descendants are admitted until its own completion.
                if occurrence.status == "ready":
                    if await self._ancestor_paused(current):
                        await get_db().commit()
                        continue
                    step = state.get("step_root")
                    stepping = step is not None and (step == str(occurrence.id) or str(step) in occurrence.context.get("ancestors", []))
                    if state.get("paused") and not stepping and not state.get("step_pending"):
                        continue
                    if (occurrence.started_at is None and occurrence.node_key in state.get("breakpoints", []) and
                            not occurrence.context.get("multi_instance_child") and not stepping and
                            not state.get("step_pending") and state.get("breakpoint_skip") != str(occurrence.id)):
                        state["paused"] = True
                        state["breakpoint_hit"] = str(occurrence.id)
                        current.engine_metadata = {**current.engine_metadata, "native": state}
                        await get_db().commit()
                        continue
                    if state.get("breakpoint_skip") == str(occurrence.id):
                        state.pop("breakpoint_skip", None)
                        state.pop("breakpoint_hit", None)
                        current.engine_metadata = {**current.engine_metadata, "native": state}
                    if state.get("step_pending"):
                        state.update(step_pending=False, step_root=str(occurrence.id), paused=True)
                        current.engine_metadata = {**current.engine_metadata, "native": state}
                        await get_db().commit()
                await self._advance(current, occurrence, claim)
                current = await self._fenced(reference.id, claim)
                if current is None or current.engine_metadata["native"].get("cancel_requested") or current.engine_metadata["native"].get("status") != "running":
                    break
            current = await self._fenced(record.id, claim)
            if current is not None:
                state = deepcopy(current.engine_metadata["native"])
                state.pop("wait_refresh_at", None)
                if state.get("status") == "running":
                    pending = list(await get_db().scalars(select(ProcessNodeRun).where(
                        ProcessNodeRun.run_id == current.id, ProcessNodeRun.status.in_(("ready", "waiting")))))
                    if pending and all(item.status == "waiting" and item.context.get("pending_waits")
                                       and not item.context.get("wake_receipt") for item in pending):
                        deadlines = [wait.due_at for item in pending for wait in pending_waits(item) if wait.due_at is not None]
                        deadlines.extend(timer.due_at for timer in scope_timers(current))
                        deadline = min(deadlines, default=None)
                        state["wait_refresh_at"] = deadline.isoformat() if deadline else "infinity"
                    elif not state.get("paused") and not await self._ancestor_paused(current) and pending and all(
                        can_report_unmatched_convergence(current, item) for item in pending):
                        state.update(status="error", error={"code": "unmatched_parallel_join",
                            "message": "Parallel convergence cannot receive the remaining branches"})
                state.pop("lease", None)
                state.pop("lease_until", None)
                current.engine_metadata = {**current.engine_metadata, "native": state}
                await get_db().commit()
                return snapshot(current)
            return snapshot(await self._lock(record.id))
        except Exception:
            # A committed intent is deliberately retained. Work admission is
            # idempotent; ambiguous tool effects are never blindly repeated.
            await get_db().rollback()
            current = await self._fenced(reference.id, claim)
            if current is not None:
                state = deepcopy(current.engine_metadata["native"])
                state.pop("lease", None)
                state.pop("lease_until", None)
                current.engine_metadata = {**current.engine_metadata, "native": state}
                await get_db().commit()
            raise

    async def _frontier(self, identity: UUID, claim: str) -> list[UUID]:
        """Rotate a bounded snapshot of the frontier, including waiting effects.

        New admissions join the next cycle. They cannot indefinitely overtake
        older work, and waiting rows cannot monopolize the first batch.
        """
        current = await self._fenced(identity, claim)
        if current is None:
            return []
        state = deepcopy(current.engine_metadata["native"])
        cutoff = int(state.get("frontier_cutoff", state.get("frontier_sequence", 0)))
        cursor = int(state.get("frontier_cursor", 0))

        async def batch() -> list[tuple[UUID, int]]:
            rows = await get_db().execute(select(ProcessNodeRun.id, ProcessNodeRun.admission_order).where(
                ProcessNodeRun.run_id == identity, ProcessNodeRun.status.in_(("ready", "waiting")),
                ProcessNodeRun.admission_order > cursor, ProcessNodeRun.admission_order <= cutoff,
            ).order_by(ProcessNodeRun.admission_order, ProcessNodeRun.id).limit(FRONTIER_BATCH_SIZE))
            return list(rows.tuples())

        occurrences = await batch()
        if not occurrences:
            cursor = 0
            cutoff = int(state.get("frontier_sequence", 0))
            occurrences = await batch()
        state.update(frontier_cursor=occurrences[-1][1] if occurrences else 0, frontier_cutoff=cutoff)
        current.engine_metadata = {**current.engine_metadata, "native": state}
        await get_db().commit()
        return [node_identity for node_identity, _ in occurrences]

    async def _ancestor_paused(self, run: ProcessRun) -> bool:
        """Walk persisted ancestry iteratively; never recurse through engine calls."""
        child = run
        while child.parent_run_id is not None:
            parent = await get_db().get(ProcessRun, child.parent_run_id)
            if parent is None:
                raise ValueError("Parent process run is missing")
            state: dict[str, Any] = parent.engine_metadata.get("native", {})
            if state.get("paused"):
                caller = await get_db().get(ProcessNodeAttempt, child.caller_node_attempt_id) if child.caller_node_attempt_id else None
                node = await get_db().get(ProcessNodeRun, caller.node_run_id) if caller else None
                step = state.get("step_root")
                if node is None or step is None or step != str(node.id) and step not in node.context.get("ancestors", []):
                    return True
            child = parent
        return False

    async def _fenced(self, identity: UUID, claim: str) -> ProcessRun | None:
        record = await self._lock(identity)
        state = record.engine_metadata.get("native", {})
        expires = state.get("lease_until")
        if (record.status in process_service.TERMINAL_STATUSES or state.get("lease") != claim
                or not isinstance(expires, str) or datetime.fromisoformat(expires) <= now()):
            await get_db().commit()
            return None
        return record

    async def _advance(self, run: ProcessRun, occurrence: ProcessNodeRun, claim: str) -> None:
        graph = local_graph(run, occurrence)
        node = graph.node(occurrence.node_key)
        run_id, occurrence_id = run.id, occurrence.id
        values = deepcopy(expression_context(occurrence))
        instance = bool(occurrence.context.get("multi_instance_child"))
        try:
            parallel_scopes: list[str] = occurrence.context.get("parallel_scopes", [])
            if parallel_scopes and await has_pending_scope_signal(
                    run, {scope.rsplit(":", 1)[0] for scope in parallel_scopes}, interrupting_only=True):
                return
            if occurrence.context.get("handling_error"):
                raise ValueError("Legacy recovery activities are no longer executed")
            if node.complex_gateway is not None:
                await self._complex_gateway(run, occurrence, graph, node, claim)
                return
            if (node.event_subprocess or node.kind in ATTACHED_EVENT_KINDS) and (interrupted_scope := occurrence.context.get("terminate_scope")) is not None:
                affected = await self._scope_activities(run, occurrence, interrupted_scope, include_owner=node.kind in ATTACHED_EVENT_KINDS)
                if await self._stop_scope(run, affected, interrupted_scope, claim) is not None:
                    occurrence.context = {key: value for key, value in occurrence.context.items() if key != "terminate_scope"}
                    occurrence.status = "ready"
                    await get_db().commit()
                return
            detach_rejoined_boundary_handlers(graph, occurrence)
            if completion := occurrence.context.get("boundary_completion"):
                values = await self._workspace_values(run, occurrence)
                await self._complete(run, occurrence, graph, values, claim, forward=completion["forward"],
                    selected_flow=completion["selected_flow"], collection_output=completion["collection_output"])
                return
            if error := occurrence.context.get("propagating_error"):
                await self._interrupting_end(run, occurrence, graph, claim, error["code"], error["message"], payload=error.get("payload"))
                return
            if node.end_event in {"error", "terminate"}:
                await self._interrupting_end(run, occurrence, graph, claim, node.config.get("error_code") if node.end_event == "error" else None)
                return
            if node.end_event == "cancel":
                await self._cancel_transaction(run, occurrence, claim)
                return
            if node.throws_escalation:
                await self._throw_escalation(run, occurrence, graph, node, values, claim)
                return
            if node.throws_compensation:
                await self._throw_compensation(run, occurrence, graph, node, claim)
                return
            if preceding := occurrence.context.get("compensation_after"):
                if await self._compensation_pending(run.id, preceding):
                    return
                occurrence.context = {key: value for key, value in occurrence.context.items() if key != "compensation_after"}
            if occurrence.context.get("called_compensation"):
                await self._called_compensation(run, occurrence, graph, claim)
                return
            if node.kind == "if" and occurrence.context.get("pending_waits"):
                if expired_timer(pending_waits(occurrence), now()) is not None:
                    occurrence.context = {key: value for key, value in occurrence.context.items() if key != "pending_waits"}
                    occurrence.status = "ready"
                    occurrence.started_at = None
                    await get_db().commit()
                return
            if (graph.typed and graph.token_semantics == "galaris" and not instance and node.kind != "parallel"
                    and node.end_event not in {"message", "multiple"} and node.conditional_gateway is None
                    and len(graph.incoming(node.id, include_loop_returns=False)) > 1 and not occurrence.context.get("converged")):
                if not await self._join(run, occurrence, graph, claim, admit_activity=True):
                    return
            writers: dict[str, str] = {}
            values = await self._workspace_values(run, occurrence, writers=writers if graph.typed else None)
            if (node.kind == "send_task" and (binding := node.event_data) is not None
                    and missing_association_sources(binding, values["data"])):
                occurrence.status = "waiting"
                await get_db().commit()
                return
            if (call := node.call_data) is not None and "preparation_snapshot" not in occurrence.context:
                outer_call = bool(call.collections) and not instance
                ready = (call.collection_is_ready(values["data"]) if outer_call else call.select_input_set(values["data"]) is not None)
                if not ready:
                    if outer_call:
                        occurrence.context = {**occurrence.context, "bpmn_call_waiting_collection": True}
                    occurrence.status = "waiting"
                    await get_db().commit()
                    return
                if occurrence.context.get("bpmn_call_waiting_collection"):
                    occurrence.context = {key: value for key, value in occurrence.context.items() if key != "bpmn_call_waiting_collection"}
                    occurrence.status = "ready"
            if (not instance and not node.instantiate and not (occurrence.context.get("boundary_events_armed") or
                    occurrence.context.get("boundary_timers_armed")) and (node.body is not None or node.kind in ACTIVITY_KINDS)):
                if await self._arm_boundary_events(run, occurrence, graph, values, claim):
                    return
            if node.kind == "subprocess":
                await self._subprocess(run, occurrence, graph, node, values, claim)
                return
            if node.start_event == "error":
                values["output"] = occurrence.context["event_failure"]
                await self._complete(run, occurrence, graph, values, claim)
                return
            if node.start_event == "compensation":
                await self._complete(run, occurrence, graph, values, claim)
                return
            if node.kind == "cancel_boundary":
                values["output"] = occurrence.context["transaction_cancel"]
                await self._complete(run, occurrence, graph, values, claim)
                return
            if node.start_event == "escalation" or node.kind == "escalation_boundary":
                values["output"] = occurrence.context["event_escalation"]
                await self._complete(run, occurrence, graph, values, claim)
                return
            if node.start_event == "timer" or node.start_event == "multiple" and "event_timer" in occurrence.context:
                values["output"] = occurrence.context["event_timer"]
                await self._complete(run, occurrence, graph, values, claim)
                return
            scoped_receipts = occurrence.context.get("scope_start_receipts")
            if node.multiple_triggers and (scoped_receipts is not None or node.start_triggers and node.parallel_multiple):
                receipts = scoped_receipts if scoped_receipts is not None else run.launch_snapshot["parallel_start_receipts"]
                values["output"] = {"triggers": receipts}
                await self._complete(run, occurrence, graph, values, claim)
                return
            if node.start_event in {"message", "signal", "multiple"}:
                kind = node.start_event
                if kind == "multiple":
                    kind = "signal" if "start_signal" in run.launch_snapshot else "message"
                values["output"] = {kind: occurrence.context.get("event_message") or run.launch_snapshot[f"start_{kind}"]}
                await self._complete(run, occurrence, graph, values, claim)
                return
            if not instance and (node.multi_instance is not None or node.standard_loop is not None or node.kind in {"for", "while"}):
                await self._loop(run, occurrence, graph, node, claim, writers=writers)
                return
            if node.kind in {*WAIT_KINDS, "event_choice"}:
                await self._wait(run, occurrence, graph, node, values, claim)
                return
            if node.kind == "error_boundary":
                values["output"] = occurrence.context.get("boundary_error", {})
            if node.kind == "timer_boundary":
                values["output"] = occurrence.context["event_timer"]
            if node.kind in {"message_boundary", "signal_boundary"}:
                values["output"] = {"signal" if node.signal is not None else "message": occurrence.context["event_message"]}
            result: dict[str, Any] | None = None
            if node.kind == "if" and node.config.get("mode") is not None:
                result = await self._effect(run, occurrence, decision_activity(node), claim)
                if result is None:
                    return
                decision = unwrap(result["decision"])
                if type(decision) is not bool:
                    raise ValueError("An IF result must be a boolean")
                values["decision"] = decision
                values["output"] = result
            if node.kind in ACTIVITY_KINDS and node.kind != "send_task":
                result = await self._effect(run, occurrence, node, claim)
                if result is None:
                    return
                if graph.typed:
                    current = await self._fenced(run.id, claim)
                    if current is None or current.engine_metadata.get("native", {}).get("cancel_requested"):
                        return
                    changes = result
                    output_files: list[dict[str, Any]] = occurrence.context.get("output_files", [])
                    remove: list[str] = []
                    files_mode: Literal["append", "replace"] = "append"
                    if "postprocess" in node.config:
                        changes = {}
                        output_files = []
                        if node.config["postprocess"].strip():
                            baseline: dict[str, Any] = occurrence.context["integration_baseline"]
                            phase_baseline = {name: baseline[name] for name in node.inputs if name in baseline}
                            transformed = await self._code_phase(run, occurrence, node, claim, "postprocess", node.config["postprocess"], {
                                "data": deepcopy(phase_baseline), "files": deepcopy(occurrence.context.get("input_files", [])),
                                "output": result, "output_files": occurrence.context.get("output_files", [])})
                            if transformed is None:
                                return
                            new_data = validate_values(transformed.get("data", {}), path=f"{node.id}.postprocess.data")
                            changes = {key: value for key, value in new_data.items() if key not in phase_baseline or phase_baseline[key] != value}
                            remove = list(set(phase_baseline) - set(new_data))
                            output_files = self._file_references(transformed.get("files", []))
                            files_mode = "replace"
                    # Result and intent are already durable. Repeating this port
                    # after a lost acknowledgement never runs the activity again.
                    changes = normalize_patch(selected_variables(graph, node.outputs), changes, path=f"{node.id}.integration")
                    if set(remove) - set(node.outputs):
                        raise ValueError(f"{node.id}: only selected output variables can be removed")
                    binding = node.multi_instance.output if instance and node.multi_instance is not None else None
                    iteration_output = None
                    if binding is not None:
                        iteration_output = changes.pop(binding.item_variable, None)
                        if iteration_output is None:
                            raise ValueError(f"{node.id}: missing multi-instance output {binding.item_variable}")
                    candidate = {**values["data"], **changes}
                    for name in remove:
                        candidate.pop(name, None)
                    validate_values(candidate, path=f"{node.id}.data")
                    from .native_actors import execution_agent
                    assigned_agent = execution_agent(graph, node, run.launcher_agent_id)
                    if binding is not None:
                        await validate_resource_constraints(selected_variables(graph, [binding.item_variable]),
                            {binding.item_variable: iteration_output}, agent_id=assigned_agent)
                    if node.kind == "python":
                        # Existing manifest entries were already checked. A new
                        # URI must not leak another owner's file metadata.
                        known = {item["uri"] for item in values["files"]}
                        new_files = [ProcessFileInput.model_validate(item) for item in output_files if item["uri"] not in known]
                        if new_files:
                            await get_db().commit()
                            await process_service.validate_file_references(assigned_agent, run.id, new_files)
                            current = await self._fenced(run.id, claim)
                            if current is None or current.engine_metadata["native"].get("cancel_requested"):
                                await get_db().commit()
                                return
                    command = f"activity:{occurrence.id}"
                    if occurrence.context.get("scoped_outputs") or occurrence.context.get("scoped_properties"):
                        current = await self._fenced(run.id, claim)
                        if current is None or current.engine_metadata["native"].get("cancel_requested"):
                            return
                    scoped = await self._prepare_scoped_writes(current, occurrence, graph, command, changes, remove,
                        assigned_agent, baseline=occurrence.context["integration_baseline"])
                    await integrate_workflow_values(run.id,
                        command=command, baseline=occurrence.context["integration_baseline"],
                        changes=changes, files=output_files, remove=remove, files_mode=files_mode,
                        baseline_files=occurrence.context.get("input_files", []),
                        actor_agent_id=assigned_agent, producer=occurrence.id, commit=not scoped)
                    if scoped:
                        self._apply_scoped_writes(scoped, occurrence)
                        await get_db().commit()
                    if occurrence.status == "cancelling":
                        return
                    if binding is not None:
                        occurrence.context = {**occurrence.context, "iteration_output": iteration_output}
                values["output"] = result
                values.setdefault("results", {})[node.id] = result
                values = {**await self._workspace_values(run, occurrence), "output": result,
                    "results": values["results"]}
            if node.kind == "foreach":
                await self._foreach(run, occurrence, graph, node, values, claim)
                return
            if node.kind in {"parallel", "inclusive"} and len(graph.incoming(node.id)) > 1 and not occurrence.context.get("converged"):
                await self._join(run, occurrence, graph, claim)
                return
            if node.sends_event_data:
                bindings = [result.data for result in node.multiple_results] if node.multiple_results else [node.event_data]
                input_names = {prop.variable for binding in bindings if binding is not None for prop in binding.properties}
                if input_names and not occurrence.context.get("multiple_results_published"):
                    occurrence.context = with_data_reads(occurrence.context, occurrence.id, writers, input_names)
            if node.kind == "multiple_throw":
                await self._multiple_throw(run, occurrence, graph, node, values, claim)
                return
            if node.kind == "end":
                await self._end(run, occurrence, graph, values, claim)
                return
            if graph.typed and node.kind in {"start", "if", "parallel"} and not node.config.get("mode"):
                values["output"] = {name: values["data"][name] for name in node.outputs if name in values["data"]}
                if node.kind == "if" and node.exclusive_gateway is None:
                    values = input_workspace(node, values)
            await self._complete(run, occurrence, graph, values, claim, forward=not instance)
        except Exception as error:
            if isinstance(error, SQLAlchemyError) or not get_db().is_active:
                await get_db().rollback()
            current = await self._fenced(run_id, claim)
            if current is None:
                return
            reloaded = await get_db().get(ProcessNodeRun, occurrence_id)
            if reloaded is None:
                return
            occurrence = reloaded
            if current.engine_metadata["native"].get("cancel_requested"):
                return
            occurrence.status = "error"
            occurrence.finished_at = now()
            state = deepcopy(current.engine_metadata["native"])
            attempt = await get_db().scalar(select(ProcessNodeAttempt).where(ProcessNodeAttempt.node_run_id == occurrence.id)
                .order_by(ProcessNodeAttempt.number.desc()).limit(1))
            if (node.tool_activity or node.kind in {"rest", "program", "python"}) and attempt is not None and attempt.status == "started":
                occurrence.status = "unknown"
                occurrence.finished_at = None
                state.update(status="cancelling", paused=True, cancel_requested=True, failure=True,
                    error={"code": "effect_outcome_unknown", "message": str(error), "node_name": node.id})
                current.engine_metadata = {**current.engine_metadata, "native": state}
                await get_db().commit()
                return
            if isinstance(error, BoundaryActivityError):
                failure: dict[str, Any] = {"code": error.code, "message": str(error), "node_name": node.id}
                if error.payload is not None:
                    failure["payload"] = error.payload
                boundary = error_boundary(graph, node.id, error.code)
                if boundary is not None:
                    await self._activate_error_boundary(current, occurrence, boundary, failure, values)
                    return
                occurrence.status = "waiting"
                occurrence.finished_at = None
                occurrence.context = {**occurrence.context, "propagating_error": failure}
                await get_db().commit()
                return
            state.update(status="cancelling", cancel_requested=True, failure=True,
                error={"code": error.code if isinstance(error, ProcessEngineError) else "node_failed",
                    "message": str(error), "node_name": node.id})
            current.engine_metadata = {**current.engine_metadata, "native": state}
            await get_db().commit()

    async def _wait(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                    values: dict[str, Any], claim: str) -> None:
        at = now()
        context = occurrence.context
        if inherited := context.get("triggered_wait"):
            receipt = WakeReceipt.model_validate(inherited)
            occurrence.started_at = occurrence.started_at or receipt.at
        else:
            candidates = pending_waits(occurrence)
            if "pending_waits" not in context:
                candidates = ([wait for flow in graph.outgoing(node.id)
                    for wait in activate_waits(graph.node(flow.target), values["data"], at, flow=flow, typed=graph.typed)]
                    if node.kind == "event_choice" else activate_waits(node, values["data"], at, typed=graph.typed))
                occurrence.status = "waiting"
                occurrence.started_at = occurrence.started_at or at
                occurrence.context = {**context, "pending_waits": [item.model_dump(mode="json") for item in candidates]}
                await get_db().commit()
                return
            raw = context.get("wake_receipt")
            receipt = WakeReceipt.model_validate(raw) if raw is not None else expired_timer(candidates, at)
            if receipt is None:
                return
            if receipt.kind == "timer" and any(wait.signal_ref is not None for wait in candidates):
                if await self._fenced(run.id, claim) is None:
                    return
                await get_db().refresh(occurrence, attribute_names=["context"])
                if raw := occurrence.context.get("wake_receipt"):
                    receipt = WakeReceipt.model_validate(raw)
                elif await has_signal_before(occurrence.id, receipt.at):
                    await get_db().commit()
                    return
            if raw is None and receipt.trigger is not None:
                combined = capture_wait_receipt(occurrence, receipt)
                if combined is None:
                    await get_db().commit()
                    return
                receipt = combined
        if receipt.triggers:
            actual = graph.node(receipt.node_key)
            order = {key: position for position, (key, _) in enumerate(actual.keyed_event_triggers())}
            receipt.triggers.sort(key=lambda part: order[part.trigger or ""])
        values["output"] = receipt.model_dump(mode="json", exclude_none=True)
        await self._complete(run, occurrence, graph, values, claim, forward=not bool(context.get("multi_instance_child")),
            selected_flow=receipt.flow if node.kind == "event_choice" and not node.parallel_event_gateway else None,
            parallel_receipt=receipt if node.parallel_event_gateway else None)

    async def _effect(self, run: ProcessRun, occurrence: ProcessNodeRun, node: Node, claim: str) -> dict[str, Any] | None:
        attempt = await get_db().scalar(select(ProcessNodeAttempt).where(ProcessNodeAttempt.node_run_id == occurrence.id)
            .order_by(ProcessNodeAttempt.number.desc()).limit(1).execution_options(populate_existing=True))
        if attempt is not None and attempt.status == "failed" and (code := (attempt.receipt or {}).get("bpmn_error_code")):
            raise BoundaryActivityError(code, attempt.error or "Child process failed", payload=(attempt.receipt or {}).get("bpmn_error_payload"))
        if attempt is not None and attempt.status == "failed" and local_graph(run, occurrence).typed:
            raise ProcessEngineError("node_failed", attempt.error or "Activity failed")
        if attempt is not None and attempt.status == "failed" and node.tool_activity and attempt.work_id:
            await work_service.complete_workflow_operation(attempt.work_id, attempt.receipt or {},
                error=attempt.error or "Tool activity failed")
        if attempt is None or attempt.status == "failed":
            # Recheck live sharing before admitting another effect. Already
            # accepted effects retain their receipt and are still observed.
            from .native_actors import validate_execution_access
            await validate_execution_access(run, local_graph(run, occurrence))
            previous = attempt
            workspace = occurrence.context.get("preparation_snapshot")
            fresh_snapshot = workspace is None
            typed = local_graph(run, occurrence).typed
            writers: dict[str, str] = {}
            if fresh_snapshot:
                workspace = await self._workspace_values(run, occurrence, writers=writers if typed else None)
            selected_set = node.call_data.select_input_set(workspace["data"]) if node.call_data is not None else None
            if node.call_data is not None and selected_set is None:
                occurrence.status = "waiting"
                await get_db().commit()
                return None
            if fresh_snapshot and typed:
                names = node.call_data.input_variables if node.call_data is not None else node.inputs
                context = with_data_reads(occurrence.context, occurrence.id, writers, names)
                occurrence.context = {**context, "preparation_snapshot": deepcopy(workspace)}
                occurrence.status = "waiting"
                await get_db().commit()
            inputs: Any = resolve(node.config.get("input", {"$expr": "data"}), workspace) if node.kind in {"tool_call", "program"} else workspace["data"]
            selected_workspace = workspace
            if typed:
                selected_workspace = input_workspace(node, workspace)
                inputs = resolve(node.config.get("input_mapping", {"$expr": "data"}), selected_workspace)
                if node.call_data is not None:
                    assert selected_set is not None
                    inputs = node.call_data.input_values(workspace["data"], node.id, selected_set,
                        local_graph(run, occurrence).io_specification)
                    if node.call_data.called_specification.has_variants:
                        occurrence.context = {**occurrence.context, "bpmn_call_input_set": selected_set}
                input_files: list[dict[str, Any]] = [] if node.direct_call else workspace["files"]
                if "preprocess" in node.config:
                    inputs = {}
                    input_files = []
                    if node.config["preprocess"].strip():
                        transformed = await self._code_phase(run, occurrence, node, claim, "preprocess", node.config["preprocess"],
                            {"data": selected_workspace["data"], "files": workspace["files"], "input": {}, "input_files": []})
                        if transformed is None:
                            return None
                        inputs = transformed.get("input", {})
                        input_files = self._file_references(transformed.get("input_files", []))
                inputs = (node.global_task.input_values(inputs) if node.global_task is not None
                    else validate_values(inputs, path=f"{node.id}.input"))
                occurrence.context = {**occurrence.context, "integration_baseline": deepcopy(workspace["data"]),
                    "input_files": deepcopy(input_files)}
            if not isinstance(inputs, dict):
                raise ValueError("Activity input must be an object")
            prepared_inputs = cast(dict[str, Any], inputs)
            attempt = ProcessNodeAttempt(id=uuid4(), node_run_id=occurrence.id, number=previous.number + 1 if previous else 1,
                input=prepared_inputs, status="intent")
            human_question: str | None = None
            if node.kind == "task" or node.human_activity:
                prompt = node.human_instructions
                if node.human_activity and node.config.get("mode") == "human":
                    question_variable = node.config.get("human_prompt_variable")
                    if question_variable is not None:
                        value = prepared_inputs.get(question_variable)
                        question = unwrap(value) if value is not None else None
                        if not isinstance(question, str) or not question.strip():
                            raise ProcessEngineError("human_question_missing", f"{node.id}: the selected human question input is empty")
                        human_question = question
                        prompt = question
                if typed and node.kind == "task":
                    prompt = build_activity_prompt(local_graph(run, occurrence), node,
                        inputs=prepared_inputs, data=occurrence.context["integration_baseline"],
                        files=occurrence.context["input_files"], mode="llm" if simple_llm(node) else "agent")
                elif typed:
                    prompt += "\n\nActivity inputs (typed JSON, immutable):\n" + json.dumps(inputs, ensure_ascii=False)
                    heading = ("BPMN output ports" if node.global_user_task is not None
                        else "Selected process output variables (submit only changes; omitted values are preserved)")
                    prompt += f"\n{heading}:\n" + json.dumps(
                        [item.model_dump(mode="json") for item in human_activity_variables(local_graph(run, occurrence), node)], ensure_ascii=False)
                    prompt += "\nFile values are canonical file_share URIs, never bytes or local paths."
                    if node.global_user_task is not None:
                        prompt += "\nSubmit the required output ports as a typed JSON object."
                    elif node.kind != "task":
                        prompt += "\nReturn only changes to process variables as a typed JSON object, without prose or Markdown fences. Omitted variables keep their current values."
                    prompt += "\nLocal input files (canonical URIs):\n" + json.dumps(occurrence.context["input_files"], ensure_ascii=False)
                else:
                    prompt = self._legacy_prompt(prompt, run, node, prepared_inputs, workspace)
                attempt.prompt = prompt
            if node.human_activity:
                from .native_actors import human_assignee
                user_id = await human_assignee(local_graph(run, occurrence), node, prepared_inputs)
                work = node.global_user_task
                occurrence.context = {**occurrence.context, "human_user_id": user_id,
                    "human_title": node.title or (work.name if work is not None else None) or node.id, "human_request_sent": None,
                    "human_request_delivery": None, "human_request_retry_at": None, "human_request_closed": None}
                if human_question is not None:
                    occurrence.context = {**occurrence.context, "human_question_text": human_question}
                attempt.status = "human_waiting"
            occurrence.status = "waiting"
            occurrence.started_at = now()
            get_db().add(attempt)
            await get_db().commit()
        if attempt.status == "completed":
            if node.tool_activity and attempt.work_id:
                await work_service.complete_workflow_operation(attempt.work_id, attempt.receipt or {})
            return (attempt.receipt or {})["output"] if node.global_user_task is not None else attempt.receipt
        return await self._execute_effect(run, occurrence, node, attempt, claim)

    def _legacy_prompt(self, prompt: str, run: ProcessRun, node: Node, inputs: dict[str, Any], workspace: dict[str, Any]) -> str:
        prompt += f"\n\nRun status and progress (file_read): galaris://processes/runs/{run.id}"
        prompt += f"\nShared run data: galaris://processes/runs/{run.id}/data"
        prompt += f"\nShared attachments: galaris://processes/runs/{run.id}/attachments/"
        if node.kind == "human_task":
            prompt += "\nAll work_items in this run share its data and attachments. Submit the activity result through the process response."
        else:
            prompt += "\nAll work_items in this run use this same workspace. Read its current JSON with file_read and update it with file_write or file_edit, using expected_revision. If a revision conflicts, reread and preserve other work_items' changes before retrying. Add or read shared files in the attachments collection. Store your work there; your final message is only a completion summary."
        prompt += "\nCurrent shared data (JSON):\n" + json.dumps(inputs, ensure_ascii=False)
        prompt += "\nCurrent files (canonical URIs):\n" + json.dumps(workspace["files"], ensure_ascii=False)
        if "item" in workspace or "index" in workspace:
            prompt += "\nLoop context (JSON):\n" + json.dumps({key: workspace[key] for key in ("item", "index") if key in workspace}, ensure_ascii=False)
        return prompt

    async def _execute_effect(self, run: ProcessRun, occurrence: ProcessNodeRun, node: Node,
                              attempt: ProcessNodeAttempt, claim: str) -> dict[str, Any] | None:
        from .native_actors import execution_agent
        graph = local_graph(run, occurrence)
        assigned_agent = execution_agent(graph, node, run.launcher_agent_id)
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata.get("native", {}).get("cancel_requested"):
            await get_db().commit()
            return None
        if graph.typed and attempt.status == "returned":
            raw_output = (attempt.receipt or {})["output"]
            if node.kind == "rest" and raw_output["status_code"] >= 400:
                status = raw_output["status_code"]
                error_type = BoundaryActivityError if 400 <= status < 500 and status not in {408, 425, 429} else ProcessEngineError
                raise error_type("rest_http_error", f"REST API returned HTTP {status}")
            if node.global_rule_task is not None:
                result = self._global_work_result(graph, node, occurrence, attempt, raw_output, external=True)
            else:
                mapped = resolve(node.config.get("external_output", {"$expr": "result"}), {"result": raw_output})
                result = external_patch(activity_variables(graph, node), mapped, path=f"{node.id}.output",
                    typed_values=node.config.get("external_output_typed", False))
            attempt.status = "completed"
            attempt.receipt = result
            attempt.finished_at = now()
            await get_db().commit()
            if node.tool_activity and attempt.work_id:
                await work_service.complete_workflow_operation(attempt.work_id, result)
            return result
        if node.human_activity:
            return None
        if graph.typed and node.tool_activity:
            if node.global_rule_task is not None and node.tool_operation is None:
                raise ProcessEngineError("bpmn_rule_engine_unavailable", f"{node.id}: configure a supported BPMN rule engine implementation")
            if attempt.status in {"started", "claiming"}:
                until = (attempt.receipt or {}).get("lease_until")
                if until and datetime.fromisoformat(until) > now():
                    return None
                if attempt.status == "started":
                    raise ProcessEngineError("effect_outcome_unknown", "Tool outcome is unknown; reconcile before retrying")
            if attempt.status == "tool_ready":
                return None
            if attempt.status == "authorization":
                from app.services.facade import authorization_status
                authorization = (attempt.receipt or {}).get("authorization", {})
                if await authorization_status(UUID(str(authorization["request_id"])), agent_id=assigned_agent) == "pending":
                    return None
                work = await work_service.get_by_id(attempt.work_id) if attempt.work_id else None
                if work is not None and work_service.is_held_by_user(work):
                    return None
            if attempt.work_id is None:
                work = await work_service.create(WorkCreate(label=(node.title or node.id)[:400],
                    agent_id=assigned_agent, requester_agent_id=run.launcher_agent_id, ai=False, paused=True,
                    status=WorkStatus.DISPATCH, source_work_id=run.work_id,
                    data={"process_run_id": str(run.id), "workflow_operation": True, "pause_reasons": ["workflow_operation"]}),
                    idempotency_key=f"process-tool:{attempt.id}", requester_user_id=run.requester_user_id)
                if await self._fenced(run.id, claim) is None:
                    return None
                attempt.work_id = work.id
            plain_input = {key: unwrap(value) for key, value in attempt.input.items()}
            arguments = (plain_input if node.global_rule_task is not None
                else resolve(node.config.get("tool_arguments", {"$expr": "input"}), {"input": plain_input}))
            if not isinstance(arguments, dict):
                raise ValueError(f"{node.id}: Tool arguments must be an object")
            attempt.receipt = {**(attempt.receipt or {}), "arguments": arguments}
            attempt.status = "tool_ready"
            await get_db().commit()
            return None
        if node.kind == "task" and simple_llm(node):
            result = await observe_decision(run, occurrence, node, attempt, assigned_agent,
                lambda: self._fenced(run.id, claim))
            if result is None:
                return None
        elif node.kind == "task":
            question = occurrence.context.get("activity_question", {})
            if question.get("status") == "pending":
                work = await work_service.get_by_id(attempt.work_id) if attempt.work_id else None
                if work is None or work.agent_id is None or work.status == WorkStatus.ERROR:
                    raise ProcessEngineError("human_input_cancelled", "The activity awaiting human input was stopped")
                if question.get("wait_work_id"):
                    from app.work.facade import replace_legacy_input_wait
                    await replace_legacy_input_wait(work_id=work.id, agent_id=work.agent_id,
                        request_key=question["id"], wait_work_id=UUID(question["wait_work_id"]))
                    occurrence.context = {**occurrence.context, "activity_question": {
                        key: value for key, value in question.items() if key != "wait_work_id"}}
                    await get_db().commit()
                return None
            if attempt.work_id is None:
                from .native_actors import execution_agent
                assigned_agent = execution_agent(local_graph(run, occurrence), node, run.launcher_agent_id)
                work = await work_service.create(WorkCreate(label=(node.title or node.id)[:400],
                    objective="<p>" + escape(attempt.prompt or "") + "</p>", agent_id=assigned_agent,
                    requester_agent_id=run.launcher_agent_id, status=WorkStatus.DISPATCH, ai=True,
                    forced_route="EXEC", source_work_id=run.work_id,
                    data={"process_run_id": str(run.id), "process_node_run_id": str(occurrence.id)}),
                    idempotency_key=f"process-node:{attempt.id}", requester_user_id=run.requester_user_id)
                if await self._fenced(run.id, claim) is None:
                    return None
                attempt.work_id = work.id
                attempt.status = "accepted"
                await get_db().commit()
            observation = await get_work_outcome_observation(attempt.work_id)
            if observation is None or observation.status not in {"SUCCESS", "ERROR"}:
                return None
            if observation.status == "ERROR" or observation.objective_blocker is not None:
                work = await work_service.get_by_id(attempt.work_id)
                if work is not None and work.lease_owner:
                    return None
                attempt.status = "failed"
                attempt.error = observation.objective_blocker or observation.error
                attempt.finished_at = now()
                await get_db().commit()
                if observation.objective_blocker is not None:
                    raise ProcessEngineError("work_objective_blocked", observation.objective_blocker)
                raise ValueError(observation.error or "Work failed")
            if graph.typed:
                submitted = occurrence.context.get("activity_result")
                if submitted is not None:
                    result: Any = submitted["output"]
                    summary = submitted["message"] or observation.result
                elif not activity_variables(graph, node):
                    result = {}
                    summary = observation.result
                else:
                    try:
                        result = loads_values(observation.result or "{}", path=f"{node.id}.output")
                    except ValueContractError as error:
                        raise ValueError(f"{error}. The activity must submit changes to process variables with process_activity_complete(output={{...}}).") from error
                    summary = ""
                if summary:
                    occurrence.context = {**occurrence.context, "activity_summary": summary[:12_000]}
            else:
                result = {"text": observation.result}
        elif node.kind == "call" and (global_task := node.global_task) is not None:
            raw: object = {}
            if global_task.script is not None:
                computed = await self._code_phase(run, occurrence, node, claim, "activity", global_task.script,
                    {"input": attempt.input, "input_files": [], "output": {}, "output_files": []})
                if computed is None:
                    return None
                raw = computed.get("output", {})
            result = self._global_work_result(graph, node, occurrence, attempt, raw)
        elif node.kind == "call":
            if attempt.child_run_id is None:
                if node.direct_call and occurrence.context.get("activity_question", {}).get("status") == "pending":
                    return None
                process_code = node.called_process_code
                reference = node.called_element
                configured = node.config.get("process_code")
                inherited = None
                if (reference is not None and not (isinstance(configured, str) and configured.strip())
                        and not (reference.namespace == GALARIS and process_code is not None)):
                    inherited = resolve_called_process(run, node.id, reference)
                    if inherited is not None:
                        process_code = str(run.launch_snapshot["workflow_id"])
                if process_code is None:
                    raise ValueError(f"{node.id}: unresolved BPMN calledElement {reference.name if reference is not None else ''}")
                incoming = next((flow for flow in graph.incoming(node.id)
                    if flow.id == occurrence.context.get("incoming_flow")), None)
                workspace = await self._workspace_values(run, occurrence)
                file_values = occurrence.context.get("input_files", workspace["files"]) if graph.typed else workspace["files"]
                if not isinstance(file_values, list):
                    raise ValueError("Child process files must be a list of canonical URI references")
                forwarded: list[ProcessFileInput] = []
                for file_value in cast(list[Any], file_values):
                    if not isinstance(file_value, dict):
                        raise ValueError("Every child process file requires a canonical URI")
                    item = cast(dict[str, Any], file_value)
                    if not isinstance(item.get("uri"), str):
                        raise ValueError("Every child process file requires a canonical URI")
                    forwarded.append(ProcessFileInput(uri=item["uri"], slot=item.get("slot"),
                        description=str(item.get("description") or "")))
                from .native_actors import frozen_conversation_user
                input_data: dict[str, Any] = attempt.input if graph.typed else workspace["data"]
                if node.direct_call:
                    questions: list[dict[str, Any]] = [*occurrence.context.get("activity_question_history", []),
                        occurrence.context.get("activity_question", {})]
                    input_data = {**input_data, **{
                        name: value for question in questions if question.get("status") == "answered"
                        for name, value in cast(dict[str, Any], question["response"]).items()
                    }}
                try:
                    response = await process_service.start_process(agent_id=assigned_agent,
                        workflow_id=process_code, input_data=input_data, files=forwarded,
                        conversation_user_id=frozen_conversation_user(run),
                        idempotency_key=f"process-node:{attempt.id}", requester_user_id=run.requester_user_id,
                        parent_run_id=run.id, root_run_id=run.root_run_id or run.id, caller_node_attempt_id=attempt.id,
                        typed_input=graph.typed, start_event_id=incoming.called_start_event_id if incoming is not None else None,
                        _called_process=inherited,
                        _call_interface=node.call_data.called_specification if node.call_data is not None else None,
                        _call_input_set=occurrence.context.get("bpmn_call_input_set"),
                        _call_outputs=CallOutputs.from_node(graph, node) if node.direct_call else None)
                except MissingCallInputs as missing:
                    current = await self._fenced(run.id, claim)
                    if current is not None and not current.engine_metadata.get("native", {}).get("cancel_requested"):
                        from .activity_controls import request_call_inputs
                        await request_call_inputs(current, occurrence, attempt, missing)
                        await get_db().commit()
                    return None
                current = await self._fenced(run.id, claim)
                if current is None:
                    return None
                child = await get_db().get(ProcessRun, response.run_id)
                assert child is not None
                child.parent_run_id = run.id
                child.root_run_id = run.root_run_id or run.id
                attempt.child_run_id = child.id
                attempt.status = "accepted"
                await get_db().commit()
            child = await get_db().get(ProcessRun, attempt.child_run_id, populate_existing=True)
            if child is not None and child.engine_code == self.code and await self._observe_called_escalation(run, occurrence, attempt, child, claim):
                return None
            if child is None or child.status not in process_service.TERMINAL_STATUSES:
                return None
            if child.status != "success":
                attempt.status = "failed"
                attempt.error = child.error_message or child.status
                attempt.finished_at = now()
                child_state = child.engine_metadata.get("native", {})
                modeled = child_state.get("bpmn_error")
                if modeled and child.error_code:
                    receipt = {**(attempt.receipt or {}), "bpmn_error_code": child.error_code}
                    if (payload := child_state.get("error", {}).get("payload")) is not None:
                        receipt["bpmn_error_payload"] = payload
                    attempt.receipt = receipt
                await get_db().commit()
                code, message = child.error_code or "child_process_failed", child.error_message or "Child process failed"
                if modeled:
                    raise BoundaryActivityError(code, message, payload=(attempt.receipt or {}).get("bpmn_error_payload"))
                raise ProcessEngineError(code, message)
            result = child.output or {}
            if graph.typed:
                child_typed = child.launch_snapshot.get("definition", {}).get("graph", {}).get("schema_version") == "galaris.bpmn/v2"
                if child_typed and not node.direct_call:
                    _, child_files = await read_run_workspace(child.id)
                    occurrence.context = {**occurrence.context, "output_files": deepcopy(child_files)}
                if node.direct_call:
                    missing = next((name for name in node.outputs if name not in result), None)
                    if missing is not None:
                        raise ValueError(f"{node.id}: the called process did not produce output variable {missing}")
                    mapped = {name: result[name] for name in node.outputs}
                else:
                    mapped = (node.call_data.output_values(result, node.id,
                        occurrence.context["integration_baseline"], attempt.input, graph.io_specification,
                        occurrence.context.get("bpmn_call_input_set", 0)) if node.call_data is not None
                        else resolve(node.config.get("external_output", {"$expr": "result"}), {"result": result}))
                result = external_patch(activity_variables(graph, node), mapped, path=f"{node.id}.output",
                    typed_values=child_typed or node.config.get("external_output_typed", False))
        elif node.kind == "tool_call":
            if attempt.status == "started":
                raise ValueError("Tool effect outcome is unknown; reconcile it before retrying")
            from app.services.facade import execute_workflow_tool
            if attempt.status == "authorization":
                from app.services.facade import authorization_status
                authorization = (attempt.receipt or {}).get("authorization", {})
                if await authorization_status(UUID(str(authorization["request_id"])), agent_id=assigned_agent) == "pending":
                    return None
            if attempt.work_id is None:
                work = await work_service.create(WorkCreate(label=(node.title or node.id)[:400],
                    agent_id=assigned_agent, requester_agent_id=run.launcher_agent_id,
                    ai=False, paused=True, status=WorkStatus.DISPATCH,
                    source_work_id=run.work_id,
                    data={"process_run_id": str(run.id), "workflow_operation": True,
                        "pause_reasons": ["workflow_operation"]}),
                    idempotency_key=f"process-tool:{attempt.id}", requester_user_id=run.requester_user_id)
                if await self._fenced(run.id, claim) is None:
                    return None
                attempt.work_id = work.id
            if run.engine_metadata.get("native", {}).get("cancel_requested"):
                await get_db().commit()
                return None
            async with work_service.workflow_operation(attempt.work_id) as admitted:
                if not admitted:
                    return None
                attempt.status = "started"
                await get_db().commit()
                arguments = attempt.input
                if graph.typed:
                    plain_input = {key: unwrap(value) for key, value in attempt.input.items()}
                    arguments = resolve(node.config.get("tool_arguments", {"$expr": "input"}), {"input": plain_input})
                    if not isinstance(arguments, dict):
                        raise ValueError(f"{node.id}: Tool arguments must be an object")
                receipt = await execute_workflow_tool(agent_id=assigned_agent, work_id=attempt.work_id,
                    tool_name=str(node.config.get("tool", "")), arguments=cast(dict[str, Any], arguments), operation_id=attempt.id,
                    continuation=(attempt.receipt or {}).get("authorization", {}).get("continuation"))
                if await self._fenced(run.id, claim) is None:
                    return None
                if receipt["status"] == "waiting":
                    attempt.status = "authorization"
                    attempt.receipt = receipt
                    await get_db().commit()
                    await work_service.suspend_workflow_operation(attempt.work_id)
                    return None
                if receipt["status"] == "rejected":
                    attempt.status = "failed"
                    attempt.receipt = receipt
                    attempt.error = str(receipt.get("error", "Tool authorization was denied or expired"))
                    attempt.finished_at = now()
                    await get_db().commit()
                    await work_service.complete_workflow_operation(attempt.work_id, receipt, error=attempt.error)
                    raise PermissionError(attempt.error)
            result = receipt["output"]
            if graph.typed:
                attempt.status = "returned"
                attempt.receipt = {"output": result}
                await get_db().commit()
                mapped = resolve(node.config.get("external_output", {"$expr": "result"}), {"result": result})
                result = external_patch(activity_variables(graph, node), mapped, path=f"{node.id}.output", typed_values=node.config.get("external_output_typed", False))
        elif node.kind in PYTHON_ACTIVITY_KINDS:
            source = str(node.config["code"])
            input_files = occurrence.context.get("input_files", [])
            code_values: dict[str, Any] = {"input": attempt.input, "input_files": input_files, "output": {}, "output_files": []}
            if node.config.get("dataset_code") is True:
                from .isolated_code import dataset_program
                dataset = {name: unwrap(value) for name, value in attempt.input.items()}
                existing = occurrence.context.get("code_jobs", {}).get("activity")
                # Preserve the uploaded program identity if an older worker already froze its inputs.
                python_files = node.kind == "python" and (existing is None or "input_files" in existing["values"])
                source = dataset_program(source, dataset, python_files=python_files)
                code_values = {"dataset": dataset}
                if python_files:
                    code_values.update(input_files=input_files, output_files=[])
            code_result = await self._code_phase(run, occurrence, node, claim, "activity", source, code_values)
            if code_result is None:
                return None
            result = code_result.get("output", {})
            if node.config.get("dataset_code") is True:
                if node.config.get("mode") == "code" and local_graph(run, occurrence).node(node.id).kind == "if":
                    result = {"decision": {"type": "bool", "value": result}} if type(result) is bool else external_patch(activity_variables(graph, node), result, path=f"{node.id}.output")
                else:
                    result = external_patch(activity_variables(graph, node), result, path=f"{node.id}.output")
            occurrence.context = {**occurrence.context, "output_files": self._file_references(code_result.get("output_files", []))}
        elif node.kind == "rest":
            if attempt.status in {"started", "claiming"}:
                until = (attempt.receipt or {}).get("lease_until")
                if until and datetime.fromisoformat(until) > now():
                    return None
                if attempt.status == "started":
                    raise ProcessEngineError("effect_outcome_unknown", "REST outcome is unknown; reconcile before retrying")
            if attempt.status == "rest_ready":
                return None
            from app.services.facade import RestRequest
            plain_input = {key: unwrap(value) for key, value in attempt.input.items()}
            request = RestRequest.model_validate(resolve(node.config.get("request", {}), {"input": plain_input}))
            attempt.status = "rest_ready"
            attempt.receipt = {"request": request.model_dump(mode="json", exclude_unset=True)}
            await get_db().commit()
            return None
        else:
            from .program_contracts import program_executor
            executor = program_executor()
            if executor is None:
                raise ValueError("Documentary programs are not installed; a qualified program executor is required")
            result = await executor.execute(agent_id=assigned_agent,
                program_uri=str(node.config.get("program_uri", "")), input_data=attempt.input, invocation_key=attempt.id)
        if await self._fenced(run.id, claim) is None:
            return None
        if graph.typed:
            try:
                result = normalize_activity_result(graph, node, result)
            except ValueContractError as error:
                if node.kind == "task" and not simple_llm(node):
                    raise ValueError(f"{error}. The activity must submit changes to process variables with process_activity_complete(output={{...}}).") from error
                raise
        attempt.status = "completed"
        attempt.receipt = result
        attempt.finished_at = now()
        await get_db().commit()
        if node.tool_activity and attempt.work_id:
            await work_service.complete_workflow_operation(attempt.work_id, result)
        return result

    @staticmethod
    def _global_work_result(graph: Workflow, node: Node, occurrence: ProcessNodeRun,
                            attempt: ProcessNodeAttempt, raw: object, *, external: bool = False) -> dict[str, Any]:
        assert node.global_task is not None
        output = node.global_task.output_values(raw, external=external)
        if node.call_data is not None:
            output = node.call_data.output_values(output, node.id, occurrence.context["integration_baseline"],
                attempt.input, graph.io_specification, occurrence.context.get("bpmn_call_input_set", 0))
        return normalize_activity_result(graph, node, output)

    @staticmethod
    def _file_references(raw: object) -> list[dict[str, Any]]:
        from app.file_share import parse_resource_uri
        if not isinstance(raw, list):
            raise ValueError("Activity files must be a list of canonical URI references")
        result: list[dict[str, Any]] = []
        for raw_item in cast(list[object], raw):
            if not isinstance(raw_item, dict):
                raise ValueError("Every activity file requires a canonical URI")
            item = cast(dict[str, Any], raw_item)
            uri = item.get("uri")
            if not isinstance(uri, str) or set(item) - {"uri", "description"}:
                raise ValueError("File references contain uri and an optional description")
            parsed = parse_resource_uri(uri)
            if parsed.is_collection or str(parsed) != uri:
                raise ValueError("A file reference requires an exact canonical URI")
            result.append({"uri": uri, "description": str(item.get("description", ""))})
        return result

    async def _code_phase(self, run: ProcessRun, occurrence: ProcessNodeRun, node: Node, claim: str,
                          phase: Literal["preprocess", "activity", "postprocess"], source: str, values: dict[str, Any]) -> dict[str, Any] | None:
        from .isolated_code import CodeInvocation, require_isolated_code_runner
        from .native_actors import execution_agent
        from .remote_python import RemotePythonRunner, configured_python_runner
        from .code_broker import stage_call
        remote = node.kind == "python" and phase == "activity"
        runner = configured_python_runner() if remote else require_isolated_code_runner()
        if runner is None:
            raise ProcessEngineError("remote_python_unavailable", "Python requires an isolated runner on a dedicated host")
        jobs: dict[str, Any] = deepcopy(occurrence.context.get("code_jobs", {}))
        runner_identity = runner.identity if remote and isinstance(runner, RemotePythonRunner) else None
        if phase not in jobs:
            jobs[phase] = {"id": str(uuid5(occurrence.id, phase)), "values": deepcopy(values), "submitted": False,
                           "runner": runner_identity, "created": now().isoformat(),
                           "handles": {name: str(uuid4()) for name in node.config.get("capabilities", {})} if remote else {}}
            occurrence.context = {**occurrence.context, "code_jobs": deepcopy(jobs)}
            await get_db().commit()
        job: dict[str, Any] = jobs[phase]
        if "result" in job:
            return deepcopy(job["result"])
        if job.get("runner") != runner_identity:
            raise ProcessEngineError("remote_python_unavailable", "The original Python runner is required for reconciliation")
        if remote:
            created = datetime.fromisoformat(job["created"])
            limit = timedelta(minutes=17 if job["submitted"] else 2)
            if now() >= created + limit:
                raise ProcessEngineError("remote_python_timeout", "Python exceeded its reconciliation window")
        invocation = CodeInvocation(id=UUID(job["id"]), run_id=run.id, occurrence_id=occurrence.id,
            agent_id=execution_agent(local_graph(run, occurrence), node, run.launcher_agent_id),
            phase=phase, source=source, values=deepcopy(job["values"]), handles=job.get("handles", {}))
        if remote:
            await get_db().commit()
        try:
            observation = await runner.observe(invocation.id) if job["submitted"] and not getattr(runner, "replay_safe", False) else await runner.submit(invocation)
        except ProcessEngineError as error:
            if remote and error.retryable:
                return None
            raise
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            await get_db().commit()
            return None
        if len(json.dumps(observation.model_dump(mode="json"), ensure_ascii=False, allow_nan=False).encode()) > 2_000_000:
            raise ValueError("Isolated execution response exceeds the JSON limit")
        job["submitted"] = True
        job["stopped"] = observation.stopped
        job["status"] = observation.status
        call = observation.capability_call
        reply = None
        if isinstance(runner, RemotePythonRunner):
            if call is not None:
                reply = await stage_call(current, occurrence, node, invocation.handles, call)
            elif observation.stopped and observation.status == "success":
                pending = await get_db().scalar(select(ProcessNodeAttempt.id).where(ProcessNodeAttempt.node_run_id == occurrence.id,
                    ProcessNodeAttempt.status.in_(("broker_ready", "broker_authorization", "broker_settling", "started"))))
                if pending is not None:
                    raise ProcessEngineError("remote_python_protocol", "Python completed before its capability call")
        if observation.stopped and observation.status == "success":
            job["result"] = deepcopy(observation.result)
        occurrence.context = {**occurrence.context, "code_jobs": deepcopy(jobs)}
        await get_db().commit()
        if reply is not None and call is not None and isinstance(runner, RemotePythonRunner):
            try:
                await runner.reply(invocation.id, call.id, reply)
            except ProcessEngineError as error:
                if not error.retryable:
                    raise
        if observation.status == "unknown" or observation.stopped and observation.status in {"error", "cancelled"}:
            error_type = (BoundaryActivityError if observation.status == "error" and (node.kind == "code" or node.global_task is not None)
                else ProcessEngineError)
            raise error_type("isolated_code_failed", observation.diagnostic or "Isolated execution did not succeed")
        return deepcopy(job["result"]) if "result" in job else None

    async def _prepare_scoped_writes(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                                     command: str, changes: dict[str, Any], remove: list[str],
                                     agent_id: int, *, baseline: dict[str, Any]) -> list[tuple[ProcessNodeRun, str, bool, dict[str, Any] | None]]:
        outputs: dict[str, str] = occurrence.context.get("scoped_outputs", {})
        properties: dict[str, str] = occurrence.context.get("scoped_properties", {})
        scopes = {**outputs, **properties}
        committed = command in run.execution_state.get("integrations", {})
        staged: list[tuple[ProcessNodeRun, str, bool, dict[str, Any] | None]] = []
        for name in scopes.keys() & (changes.keys() | set(remove)):
            value = cast(dict[str, Any] | None, changes.pop(name, None))
            if name in remove:
                remove.remove(name)
            if committed:
                continue  # The scope write and the activity integration receipt commit together.
            anchor = await get_db().get(ProcessNodeRun, UUID(scopes[name]), populate_existing=True)
            assert anchor is not None
            local_property = name in properties
            previous = (anchor.context.get("scoped_property_values", {}).get(name) if local_property
                else anchor.context.get("scoped_output_value"))
            if previous != baseline.get(name) and previous != value:
                raise RunDataConflictError(f"Concurrent instance writes conflict on variable {name}")
            if value is not None:
                await validate_resource_constraints(selected_variables(graph, [name]), {name: value}, agent_id=agent_id)
            staged.append((anchor, name, local_property, value))
        return staged

    @staticmethod
    def _apply_scoped_writes(staged: list[tuple[ProcessNodeRun, str, bool, dict[str, Any] | None]], producer: ProcessNodeRun) -> None:
        from .run_data import record_variable_change

        for anchor, name, local_property, value in staged:
            context = {**anchor.context}
            values = dict(context.get("scoped_property_values", {})) if local_property else context
            key = name if local_property else "scoped_output_value"
            record_variable_change(producer.run_id, name, values.get(key), value, origin="scope", producer=producer.id)
            writers: dict[str, str] = dict(context.get("scoped_data_writers", {}))
            if value is None:
                values.pop(key, None)
                writers.pop(name, None)
            else:
                values[key] = value
                writers[name] = str(producer.id)
            if local_property:
                context["scoped_property_values"] = values
            context["scoped_data_writers"] = writers
            anchor.context = context

    async def _complete(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                        values: dict[str, Any], claim: str, *, forward: bool = True,
                        selected_flow: str | None = None,
                        collection_output: dict[str, Any] | None = None,
                        parallel_receipt: WakeReceipt | None = None,
                        complex_pass: ComplexGatewayPass | None = None) -> None:
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata.get("native", {}).get("cancel_requested"):
            return
        node = graph.node(occurrence.node_key)
        closing: set[str] = set()
        if occurrence.context.get("boundary_events_armed"):
            closing.add(str(occurrence.id))
        called_compensation = "called_compensation" in occurrence.context
        outgoing = [] if called_compensation else [flow for flow in graph.outgoing(node.id)
            if graph.node(flow.target).kind not in BOUNDARY_KINDS]
        if forward and not node.throws_link and not (outgoing if complex_pass is None else complex_pass.flows):
            closing.add(execution_scope(occurrence.context))
        if closing and await has_pending_scope_signal(current, closing):
            occurrence.status = "waiting"
            if complex_pass is None:
                occurrence.context = {**occurrence.context, "values": values,
                    "boundary_completion": {"forward": forward, "selected_flow": selected_flow,
                        "collection_output": collection_output}}
            await get_db().commit()
            return
        if occurrence.context.get("boundary_events_armed") or occurrence.context.get("boundary_timers_armed"):
            identity = str(occurrence.id)
            drop_scope_triggers(current, {identity})
            pending = await get_db().scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == run.id,
                ProcessNodeRun.status.in_(("ready", "waiting", "cancelling")),
                ProcessNodeRun.context["boundary_handlers"].has_key(identity)).limit(1))
            if pending is not None:
                occurrence.status = "waiting"
                occurrence.context = {**occurrence.context, "values": values,
                    "boundary_completion": {"forward": forward, "selected_flow": selected_flow,
                        "collection_output": collection_output}}
                await get_db().commit()
                return
        if collection_output is not None:
            command = f"multi-instance:{occurrence.id}"
            baseline = occurrence.context["loop"]["output_baseline"]
            changes = dict(collection_output)
            scoped = await self._prepare_scoped_writes(current, occurrence, graph, command, changes, [],
                current.launcher_agent_id, baseline=baseline)
            await integrate_workflow_values(run.id, command=command, baseline=baseline, changes=changes, files=[],
                producer=occurrence.id, commit=False)
            self._apply_scoped_writes(scoped, occurrence)
            values = {**values, "data": {**values["data"], **collection_output}}
        completes_event = occurrence.context.get("multi_instance_child") or node.multi_instance is None and node.standard_loop is None
        emits_signal = node.sends_signal and not occurrence.context.get("signal_published")
        signal_payload = outgoing_payload(node.signal_data, values["data"], node=node.id, family="Signal") if emits_signal else None
        if node.sends_message and completes_event:
            enqueue_messages(current, occurrence, node, values["data"])
        event_changes: dict[str, Any] = {}
        event_baseline: dict[str, Any] = values["data"]
        event_family = ("escalation" if node.escalation_event is not None else
            "signal" if node.signal is not None or node.completion_signal is not None else "message")
        start_event = None
        binding = node.event_data
        scoped_receipts = occurrence.context.get("scope_start_receipts")
        if node.multiple_triggers and completes_event and (node.catch_triggers or node.parallel_multiple or scoped_receipts is not None):
            deliveries: list[tuple[ProcessSignal, EventDataBinding | None, str]] = []
            bindings = {key: trigger.data for key, trigger in node.keyed_event_triggers()}
            if node.catch_triggers and scoped_receipts is None:
                receipt = WakeReceipt.model_validate(values["output"])
                deliveries.extend((part.event, bindings[part.trigger or ""], "signal" if part.event.signal_ref else "message")
                    for part in receipt.triggers if part.event is not None)
            else:
                receipts = scoped_receipts if scoped_receipts is not None else run.launch_snapshot["parallel_start_receipts"]
                for raw in receipts:
                    start_receipt = ParallelStartReceipt.model_validate(raw)
                    if (event := start_receipt.event) is not None:
                        deliveries.append((event, bindings[start_receipt.key], start_receipt.kind))
            for event, association, family in deliveries:
                if association is None:
                    continue
                variable = association.variable
                assert variable is not None and event.payload is not None
                received = received_payload(association, event.payload, {**event_baseline, **event_changes},
                    node=node.id, family=family)
                event_changes.update(normalize_patch(selected_variables(graph, [variable]),
                    {variable: received.model_dump(mode="json")}, path=f"{node.id}.{family}"))
            values = {**values, "data": {**event_baseline, **event_changes}}
        elif node.start_triggers and "event_timer" not in occurrence.context:
            event_family = "signal" if "start_signal" in run.launch_snapshot else "message"
            start_event = ProcessSignal.model_validate(run.launch_snapshot[f"start_{event_family}"])
            binding = node.start_payload_binding(start_event)
        if binding is not None and not node.sends_event_data and completes_event:
            if start_event is not None:
                payload = start_event.payload
            elif event_family == "escalation":
                raw: object = occurrence.context["event_escalation"].get("payload")
                payload = TypedValue.model_validate(raw) if raw is not None else None
            elif node.start_event in {"message", "signal"} or node.kind in {"message_boundary", "signal_boundary"}:
                event = ProcessSignal.model_validate(occurrence.context.get("event_message") or run.launch_snapshot[f"start_{event_family}"])
                payload = event.payload
            else:
                raw_receipt = occurrence.context.get("triggered_wait") or occurrence.context.get("wake_receipt")
                event = WakeReceipt.model_validate(raw_receipt).event
                payload = event.payload if event is not None else None
            if payload is not None:
                variable = binding.variable
                assert variable is not None
                received = received_payload(binding, payload, event_baseline, node=node.id, family=event_family)
                event_changes = normalize_patch(selected_variables(graph, [variable]),
                    {variable: received.model_dump(mode="json")}, path=f"{node.id}.{event_family}")
                values = {**values, "data": {**event_baseline, **event_changes}}
            elif event_family != "escalation":
                raise ValueError(f"{node.id}: the received {event_family} has no data")
        occurrence.status = "success"
        occurrence.output = values.get("output")
        finished_at = now()
        occurrence.finished_at = finished_at
        if complex_pass is not None:
            occurrence.context = complex_pass.context
            for arrival in complex_pass.arrivals:
                if arrival.id != occurrence.id:
                    arrival.status = "success"
                    arrival.finished_at = finished_at
        context = {key: value for key, value in occurrence.context.items() if key not in {
            "loop", "converged", "integration_baseline", "input_files", "output_files", "preparation_snapshot", "bpmn_call_input_set",
            "code_jobs", "human_user_id", "human_title",
            "human_request_sent", "human_request_delivery", "human_request_retry_at", "human_request_closed", "pending_waits", "wake_receipt",
            "triggered_wait", "boundary_error", "scoped_output_value", "terminate_scope", "event_timer", "event_message",
            "event_escalation", "escalation_emitted", "escalation_pending", "multiple_results_published",
            "multiple_end_pending_escalations", "multiple_end_deferred_escalations", "compensation_waiting", "scoped_property_values",
            "abort_compensation_pending", "multiple_end_interrupt_compensation", "transaction_cancel",
            "boundary_timers_armed", "boundary_events_armed", "boundary_completion", "signal_published", "parallel_correlation",
            "complex_consumed", "multiple_wait_receipts", "scope_start_receipts"}}
        context.pop("activity_question", None)
        context.pop("activity_question_history", None)
        context.pop("activity_result", None)
        context["values"] = values
        flows = [flow for flow in outgoing if selected_flow is None or flow.id == selected_flow] if forward else []
        gateway = node.conditional_gateway
        if complex_pass is not None:
            flows = complex_pass.flows
            if complex_pass.starting:
                # This row records the reset phase in the same transaction as the activation's outgoing tokens.
                reset_context = {key: value for key, value in context.items() if key != "incoming_flow"}
                reset_context["complex_consumed"] = list(dict.fromkeys(
                    arrival.context["incoming_flow"] for arrival in complex_pass.arrivals))
                enqueue(current, node.id, reset_context, predecessors=(occurrence.id,)).status = "waiting"
        elif flows and (gateway is not None or node.is_activity
                and (node.default_flow is not None or any(flow.condition is not None for flow in flows))):
            data: dict[str, Any] = values["data"]
            if graph.typed:
                data = {name: unwrap(value) for name, value in data.items()}
            flows = conditional_flows(flows, node, data)
        elif node.kind == "if" and gateway is None:
            flows = [next((flow for flow in flows if flow.condition is not None and evaluate(flow.condition, values)),
                next(flow for flow in flows if flow.condition is None))]
        if node.kind == "foreach":
            flows = [flow for flow in flows if flow.foreach_branch == "done"]
        linked = forward and node.throws_link
        if linked:
            successor = {key: value for key, value in context.items() if key != "incoming_flow"}
            enqueue(current, graph.link_targets()[node.id], successor, predecessors=(occurrence.id,))
        if not flows and not linked and (returning := context.get("return_node")):
            await self._finish_iteration(current, occurrence, values, UUID(returning))
        if len(flows) > 1:
            context["forks"] = [*context.get("forks", []), {"key": str(occurrence.id), "base": deepcopy(values), "count": len(flows)}]
        replay: dict[str, Any] = run.launch_snapshot.get("start_parallel_replay", {}) if parallel_receipt is not None else {}
        replay_routes: dict[str, dict[str, Any]] = run.launch_snapshot.get("start_parallel_routes", {})
        for flow in flows:
            successor = {**context, "incoming_flow": flow.id}
            if selected_flow is not None or parallel_receipt is not None and flow.id == parallel_receipt.flow:
                successor["triggered_wait"] = values["output"]
            if flow.loop_return is not None:
                # The validated body has already converged at this continuation.
                successor["converged"] = True
            following = enqueue(current, flow.target, successor, predecessors=(occurrence.id,))
            if parallel_receipt is not None and flow.id != parallel_receipt.flow:
                assert parallel_receipt.event is not None
                if raw_signal := replay.get(flow.target):
                    signal = ProcessSignal.model_validate(raw_signal)
                    receipt = WakeReceipt(kind="event", node_key=flow.target, at=finished_at, event=signal)
                    following.context = {**following.context, "triggered_wait": receipt.model_dump(mode="json")}
                    record_signal_receipt(current, following.id, flow.target, signal,
                        replayed_from=run.launch_snapshot.get("start_parallel_replay_source"),
                        message_route=replay_routes.get(flow.target))
                else:
                    standard_keys = run.launch_snapshot.get("start_message_route") is not None
                    wait = activate_wait(graph.node(flow.target), values["data"], finished_at,
                        correlation=parallel_receipt.event.correlation, correlation_keys=standard_keys)
                    following.status = "waiting"
                    following.started_at = finished_at
                    following.context = {**following.context, "pending_waits": [wait.model_dump(mode="json")]}
                    if standard_keys:
                        following.context = {**following.context, "parallel_correlation": True}
            elif flow.loop_return is not None and flow.loop_return.amount:
                wait = PendingWait(node_key=flow.target, flow=flow.id, due_at=flow.loop_return.deadline(finished_at))
                following.status = "waiting"
                following.started_at = finished_at
                following.context = {**following.context, "pending_waits": [wait.model_dump(mode="json")]}
        state = deepcopy(current.engine_metadata["native"])
        compensation_finished = (called_compensation or node.is_for_compensation
            or node.event_subprocess and "compensation_scope" in occurrence.context)
        final_graph = local_graph(run, occurrence, body_path=[]) if compensation_finished and not context.get("return_node") else graph
        if (not flows and not linked and forward and not context.get("return_node")
                and (complex_pass is not None or final_graph.token_semantics == "bpmn" and not any(entry.kind == "end" for entry in final_graph.nodes)
                    or compensation_finished and state.get("end_results"))
                and not await self._has_active_occurrences(run.id, occurrence.id)):
            names: list[str] = final_graph.outputs if final_graph.io_specification is not None else state.get("end_output_names", [])
            data = current.data if compensation_finished else values["data"]
            output = self._process_outputs(run, final_graph, names, data)
            state.update(status="success", output=output)
            state.pop("scope_timers", None)
            state.pop("scope_messages", None)
            state.pop("scope_parallel_starts", None)
        if state.get("step_root") == str(occurrence.id):
            state.pop("step_root", None)
        if event_changes:
            command = f"{event_family}:{occurrence.id}"
            scoped = await self._prepare_scoped_writes(current, occurrence, graph, command, event_changes, [],
                current.launcher_agent_id, baseline=event_baseline)
            await integrate_workflow_values(run.id, command=command, baseline=event_baseline, changes=event_changes,
                files=[], producer=occurrence.id, commit=False)
            self._apply_scoped_writes(scoped, occurrence)
        state["sequence"] += 1
        current.engine_metadata = {**current.engine_metadata, "native": state}
        if emits_signal and node.signal is not None:
            await enqueue_signal(current, occurrence, node.signal.reference, finished_at, signal_payload)
        get_db().add(ProcessRunEvent(run_id=current.id, event_id=f"node:{occurrence.id}:success", source="native",
            event_type="node.completed", payload={"node": occurrence.node_key, "occurrence": str(occurrence.id)}))
        await get_db().commit()

    async def _join(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, claim: str,
                    *, admit_activity: bool = False) -> bool:
        node = graph.node(occurrence.node_key)
        if graph.typed or graph.synchronizes_all_inputs(node) or node.kind == "inclusive":
            return await self._join_active_inputs(run, occurrence, graph, claim, node=node, admit_activity=admit_activity)
        forks: list[dict[str, Any]] = occurrence.context.get("forks", [])
        if not forks:
            raise ValueError("Parallel join requires a matching split")
        fork = forks[-1]
        siblings = list(await get_db().scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id,
            ProcessNodeRun.node_key == occurrence.node_key, ProcessNodeRun.status.in_(("ready", "waiting")))))
        arrivals = [item for item in siblings if item.context.get("forks", []) and item.context["forks"][-1]["key"] == fork["key"]]
        occurrence.status = "waiting"
        count = len(graph.incoming(occurrence.node_key)) if graph.typed else fork["count"]
        if len(arrivals) < count:
            await get_db().commit()
            return False
        if len(arrivals) != count or len({item.context.get("incoming_flow") for item in arrivals}) != len(arrivals):
            raise ValueError("Parallel join has duplicate or incompatible arrivals")
        merged: dict[str, Any] = deepcopy(fork["base"])
        for section in ("results",):
            changed: dict[str, Any] = {}
            baseline: dict[str, Any] = fork["base"].get(section, {})
            for arrival in sorted(arrivals, key=lambda item: str(item.id)):
                for key, value in expression_context(arrival).get(section, {}).items():
                    if key in baseline and baseline[key] == value:
                        continue
                    if key in changed and changed[key] != value:
                        raise ValueError(f"Parallel branches both write {section}.{key}")
                    changed[key] = value
            merged.setdefault(section, {}).update(changed)
        for arrival in arrivals:
            arrival.status = "success"
            arrival.finished_at = now()
        occurrence.context = {**occurrence.context, "forks": forks[:-1], "values": merged,
            "token_predecessors": joined_predecessors(arrivals)}
        if admit_activity:
            occurrence.context = {**occurrence.context, "converged": True}
            occurrence.status = "ready"
            occurrence.finished_at = None
            await get_db().commit()
            return True
        merged = await self._workspace_values(run, occurrence)
        await self._complete(run, occurrence, graph, merged, claim)
        return True

    async def _active_gateway_frame(self, run: ProcessRun, occurrence: ProcessNodeRun, *, node_only: bool = False
                                    ) -> list[ProcessNodeRun]:
        query = select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id, ProcessNodeRun.status.in_(("ready", "waiting")))
        if node_only:
            query = query.where(ProcessNodeRun.node_key == occurrence.node_key)
        frame = tuple(occurrence.context.get(key) for key in GATEWAY_FRAME_KEYS)
        return [item for item in await get_db().scalars(query.order_by(ProcessNodeRun.admission_order))
            if tuple(item.context.get(key) for key in GATEWAY_FRAME_KEYS) == frame]

    async def _complex_gateway(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                               claim: str) -> None:
        gateway = node.complex_gateway
        assert gateway is not None
        rule = node.synchronization
        active = await self._active_gateway_frame(run, occurrence)
        reset = next((item for item in active if item.node_key == node.id and "complex_consumed" in item.context), None)
        if reset is not None and reset.id != occurrence.id:
            occurrence.status = "waiting"
            await get_db().commit()
            return

        consumed: set[str] = set(reset.context["complex_consumed"]) if reset is not None else set()
        counts = {flow.id: 0 for flow in graph.incoming(node.id)}
        oldest: dict[str, ProcessNodeRun] = {}
        queued: list[ProcessNodeRun] = []
        for item in active:
            if item.node_key == node.id and "complex_consumed" not in item.context:
                identity = item.context["incoming_flow"]
                counts[identity] += 1
                oldest.setdefault(identity, item)
                queued.append(item)

        starting = reset is None
        if reset is not None:
            blocking_nodes = inclusive_merge_blockers(graph, node.id, consumed | oldest.keys(),
                include_shared_paths=rule is not None) - {node.id}
            if any(item.node_key in blocking_nodes and "complex_consumed" not in item.context for item in active):
                return

        arrivals = [item for identity, item in oldest.items() if identity not in consumed]
        latest = arrivals[-1] if arrivals else occurrence
        canonical = latest if starting else occurrence
        values = await self._workspace_values(run, latest)
        data: dict[str, Any] = values["data"]
        if graph.typed:
            data = {name: unwrap(value) for name, value in data.items()}
        if starting:
            if rule is not None:
                groups = rule.input_groups(graph.incoming(node.id))
                arrived = sum(any(flow in oldest for flow in group) for group in groups)
                activated = arrived >= (rule.minimum or len(groups))
            elif gateway.activation is not None:
                expression = AssociationContext({**data, **counts}, {}, None)
                activated = expression.boolean(gateway.activation.xpath, "complex gateway activation")
            else:
                activated = True
            if not activated:
                occurrence.status = "waiting"
                await get_db().commit()
                return

        detach_rejoined_boundary_handlers(graph, latest)
        context: dict[str, Any] = merged_gateway_context(arrivals, latest) if len(arrivals) > 1 else latest.context
        if reset is not None:
            context = {**context, "token_predecessors": joined_predecessors([reset, *arrivals])}
        values = {**context["values"], "data": values["data"], "input": values["input"], "files": values["files"]}
        flows = graph.outgoing(node.id)
        if rule is None:
            flows = conditional_flows(flows, node, {**data, "waitingForStart": starting}, allow_empty=not starting)
        elif not starting:
            flows = []
        await self._complete(run, canonical, graph, values, claim,
            complex_pass=ComplexGatewayPass(flows=flows, arrivals=queued if rule is not None else arrivals,
                context=context, starting=starting))

    async def _join_active_inputs(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, claim: str,
                                  *, node: Node, admit_activity: bool) -> bool:
        active = [item for item in await self._active_gateway_frame(run, occurrence, node_only=graph.synchronizes_all_inputs(node))
            if "complex_consumed" not in item.context]
        links = graph.link_targets()

        def reaches_target(source: str) -> bool:
            pending, seen = [source], set[str]()
            while pending:
                node_key = pending.pop()
                if node_key == occurrence.node_key:
                    return True
                if node_key not in seen:
                    seen.add(node_key)
                    if node_key in links:
                        pending.append(links[node_key])
                    pending.extend(flow.target for flow in graph.outgoing(node_key, include_loop_returns=False)
                        if graph.node(flow.target).kind not in BOUNDARY_KINDS)
            return False

        oldest: dict[str, ProcessNodeRun] = {}
        for item in active:
            if item.node_key == occurrence.node_key and not item.context.get("converged"):
                oldest.setdefault(item.context["incoming_flow"], item)
        if graph.synchronizes_all_inputs(node):
            blocked = any(flow.id not in oldest for flow in graph.incoming(occurrence.node_key))
        elif node.kind == "inclusive":
            blocking_nodes = inclusive_merge_blockers(graph, node.id, set(oldest))
            blocked = any(item.node_key in blocking_nodes for item in active)
        else:
            # A typed implicit join waits only for active predecessors, including undecided choices.
            blocked = any(item.node_key != occurrence.node_key and reaches_target(item.node_key) for item in active)
        if blocked:
            occurrence.status = "waiting"
            await get_db().commit()
            return False
        arrivals = list(oldest.values())
        if not any(item.id == occurrence.id for item in arrivals):
            occurrence.status = "waiting"
        canonical = max(arrivals, key=lambda item: item.admission_order)
        merged = merged_gateway_context(arrivals, canonical)
        for arrival in arrivals:
            if arrival is not canonical:
                arrival.status = "success"
                arrival.finished_at = now()
        canonical.context = {**merged, "converged": True}
        canonical.status = "ready"
        canonical.finished_at = None
        await get_db().commit()
        if canonical.id != occurrence.id:
            return False
        if not admit_activity:
            merged = await self._workspace_values(run, occurrence)
            await self._complete(run, occurrence, graph, merged, claim)
        return True

    async def _subprocess(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                          values: dict[str, Any], claim: str) -> None:
        if occurrence.status == "waiting":
            return
        context = occurrence.context
        entries, child = body_entry(node, occurrence, context)
        root_handler = node.event_subprocess and not context.get("return_node") and "compensation_scope" not in context
        if not entries or context.get("loop", {}).get("index") == 1:
            if root_handler:
                await self._end(run, occurrence, graph, values, claim,
                    output_names=context["loop"]["handler_outputs"])
                return
            values["output"] = {}
            await self._complete(run, occurrence, graph, values, claim)
            return
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return
        anchor = uuid4()
        admitted = now()
        child["values"] = values
        if node.body is not None:
            open_body_properties(node.body, child, anchor)
        triggers = prepare_scope_triggers(node.body, anchor, child, admitted) if node.body is not None else None
        loop: dict[str, Any] = {"index": 0}
        if root_handler:
            loop["handler_outputs"] = []
        if node.compensation_subprocess is not None:
            loop["capture_compensation"] = True
        occurrence.context = {**context, "loop": loop}
        occurrence.status = "waiting"
        occurrence.started_at = occurrence.started_at or admitted
        for index, entry in enumerate(entries):
            enqueue(current, entry, child, occurrence=anchor if index == 0 else None, predecessors=(occurrence.id,))
        if triggers is not None:
            register_scope_triggers(current, *triggers)
        await get_db().commit()

    async def _loop(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node, claim: str, *,
                    writers: dict[str, str]) -> None:
        context = deepcopy(occurrence.context)
        values = context.get("values", {})
        settings = node.multi_instance
        standard = node.standard_loop
        legacy = settings is None and standard is None
        loop: dict[str, Any] = context.get("loop", {"index": 0, "results": []} if legacy else {"index": 0})
        if node.compensation_subprocess is not None:
            loop["capture_compensation"] = True
        if pending := loop.get("pending_escalations"):
            for identity in cast(list[str], pending):
                if not await self._escalation_accepted(run.parent_run_id, UUID(identity)):
                    return
            loop.pop("pending_escalations")
            occurrence.context = context
        if "stop_scopes" in loop:
            await self._finish_parallel_stop(run, occurrence, graph, node, loop, claim)
            return
        if occurrence.status == "waiting":
            return
        if settings is not None and settings.notification is not None and await has_pending_scope_signal(run, {str(occurrence.id)}):
            return
        index: int = loop["index"]
        binding: dict[str, Any] = {}
        item_variable: Variable | None = None
        count: int | None = None
        reads: Iterable[str] = ()
        if isinstance(settings, MultiInstanceCardinality):
            count = settings.cardinality
        elif isinstance(settings, MultiInstanceVariableCardinality):
            if "count" not in loop:
                reads = (settings.count_variable,)
                envelope: dict[str, Any] = values["data"].get(settings.count_variable, {})
                value: object = envelope.get("value")
                if envelope.get("type") != "int" or type(value) is not int or not 0 <= value <= MAX_SAFE_CARDINALITY:
                    raise ValueError(f"{node.id}: {settings.count_variable} must contain a non-negative integer instance count")
                loop["count"] = value
            count = loop["count"]
        elif isinstance(settings, MultiInstanceExpressionCardinality):
            if "count" not in loop:
                reads = values["data"]
                loop["count"] = self._evaluate_cardinality(run, graph, settings, values["data"])
            count = loop["count"]
        elif isinstance(settings, MultiInstanceCollection):
            item_variable = next(variable for variable in graph.variables if variable.name == settings.item_variable)
            if "items" not in loop:
                reads = (settings.array_variable,)
                loop["items"] = iteration_items(node, values, settings.array_variable, item_variable)
            count = len(loop["items"])
        if settings is not None:
            assert count is not None
            if settings.completion_condition is not None or settings.notification is not None:
                loop["completion_total"] = count
            if (output := settings.output) is not None and "output_baseline" not in loop:
                name = output.array_variable
                loop["output_baseline"] = {name: values["data"][name]} if name in values["data"] else {}
                loop["instance_output_item"] = output.item_variable
                if node.body is not None:
                    loop["scoped_output_item"] = output.item_variable
            completed = index - loop.get("terminated", 0)
            proceed = index < count and not loop.get("completion_satisfied") and (not settings.is_sequential or settings.completion_after is None
                or completed < settings.completion_after)
            if proceed and not settings.is_sequential:
                context = with_data_reads(context, occurrence.id, writers, reads)
                await self._admit_parallel_instances(run, occurrence, graph, node, context, loop, count, item_variable, claim)
                return
            if proceed and item_variable is not None:
                binding = {item_variable.name: loop["items"][index]}
                await validate_resource_constraints([item_variable], binding, agent_id=run.launcher_agent_id)
        elif standard is not None:
            proceed = standard.maximum is None or index < standard.maximum
            if proceed and (standard.test_before or index > 0):
                data: dict[str, Any] = values["data"]
                reads = data
                if graph.typed:
                    data = {name: unwrap(value) for name, value in data.items()}
                proceed = evaluate_loop_condition(standard.condition, data, index)
        elif node.kind == "for":
            if "items" not in loop:
                condition_values = input_workspace(node, values) if graph.typed else values
                items: Any = evaluate(str(node.config["items"]), condition_values)
                if not isinstance(items, list):
                    raise ValueError("FOR requires an array")
                loop["items"] = cast(list[Any], items)
            proceed = index < len(loop["items"])
            if proceed:
                values.update(item=loop["items"][index], index=index)
        else:
            condition_values = input_workspace(node, values) if graph.typed else values
            values["index"] = index
            condition_values["index"] = index
            proceed = bool(evaluate(str(node.config["condition"]), condition_values))
        context["loop"] = loop
        context = with_data_reads(context, occurrence.id, writers, reads)
        occurrence.context = context
        if not proceed:
            await self._complete_loop(run, occurrence, graph, node, values, loop["results"] if legacy else index, claim)
            return
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return
        occurrence.status = "waiting"
        occurrence.started_at = occurrence.started_at or now()
        starts, body_context = body_entry(node, occurrence, context)
        if settings is not None:
            body_context.update(foreach_index=index, foreach_items={**context.get("foreach_items", {}), **binding})
        if standard is not None:
            body_context["values"] = {**values, "loopCounter": index}
        prior_ends: list[str] = loop.pop("iteration_predecessors", [])
        enqueue_iterations(current, node, starts, [body_context],
            predecessors=(occurrence.id, *(UUID(identity) for identity in prior_ends)))
        await get_db().commit()

    async def _complete_loop(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                             values: dict[str, Any], iterations: int | list[Any], claim: str) -> None:
        values["output"] = {"iterations": iterations}
        values.setdefault("results", {})[node.id] = values["output"]
        binding = node.multi_instance.output if node.multi_instance is not None else None
        if binding is None:
            await self._complete(run, occurrence, graph, values, claim)
            return
        expected = cast(int, iterations) - occurrence.context["loop"].get("terminated", 0)
        items = await self._iteration_outputs(run, occurrence, expected)
        publication = {binding.array_variable: {"type": "array", "value": items}}
        try:
            await self._complete(run, occurrence, graph, values, claim, collection_output=publication)
        except Exception:
            await get_db().rollback()
            raise

    @staticmethod
    def _evaluate_cardinality(run: ProcessRun, graph: Workflow, settings: MultiInstanceExpressionCardinality,
                              data: dict[str, Any]) -> int:
        properties = {prop.binding.variable: (prop.binding.ref, prop.binding.name) for prop in settings.properties}
        context = AssociationContext({name: unwrap(value) for name, value in data.items()} if graph.typed else data, properties, None)
        specification = graph.io_specification
        if specification is None and run.launch_snapshot["definition"]["graph"].get("io_specification") is not None:
            specification = Workflow.model_validate(run.launch_snapshot["definition"]["graph"]).io_specification
        if specification is not None:
            for tag, ports in (("dataInput", specification.inputs), ("dataOutput", specification.outputs)):
                for port in ports:
                    if (element := context.properties.get(port.name)) is not None:
                        element.tag = tag
                        element.set("ref", port.id)
        return context.non_negative_integer(settings.cardinality_expression.xpath, "multi-instance cardinality", MAX_SAFE_CARDINALITY)

    @staticmethod
    async def _iteration_outputs(run: ProcessRun, occurrence: ProcessNodeRun, expected: int) -> list[dict[str, Any]]:
        size_error = ValueError(f"{occurrence.node_key}: multi-instance output exceeds the process value size limit")
        if expected >= MAX_NODES:
            raise size_error
        outputs = await get_db().stream_scalars(select(ProcessNodeRun.context["iteration_output"]).where(
            ProcessNodeRun.run_id == run.id, ProcessNodeRun.status == "success", ProcessNodeRun.context.has_key("iteration_output"),
            ProcessNodeRun.context["return_node"].astext == str(occurrence.id),
        ).order_by(ProcessNodeRun.admission_order).execution_options(yield_per=16))
        items: list[dict[str, Any]] = []
        size = 0
        try:
            async for item in outputs:
                if item is None:
                    raise ValueError(f"{occurrence.node_key}: missing output for a completed instance")
                size += len(json.dumps(item, ensure_ascii=False).encode("utf-8"))
                if size > MAX_VALUE_BYTES:
                    raise size_error
                items.append(item)
        finally:
            await outputs.close()
        if len(items) != expected:
            raise ValueError(f"{occurrence.node_key}: missing output for a completed instance")
        return items

    async def _admit_parallel_instances(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                                        context: dict[str, Any], loop: dict[str, Any], count: int,
                                        item_variable: Variable | None, claim: str) -> None:
        """Commit a bounded batch and its admission cursor together."""
        first: int = loop["index"]
        stop = min(count, first + FRONTIER_BATCH_SIZE)
        bindings: list[dict[str, Any]] = []
        for index in range(first, stop):
            local: dict[str, Any] = {}
            if item_variable is not None:
                local = {item_variable.name: loop["items"][index]}
                await validate_resource_constraints([item_variable], local, agent_id=run.launcher_agent_id)
            bindings.append({**context.get("foreach_items", {}), **local})
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return
        parent = str(occurrence.id)
        starts, body_context = body_entry(node, occurrence, context)
        enqueue_iterations(current, node, starts, [
            {**body_context, "foreach_index": index, "foreach_items": binding, "scope_iteration": index,
                "parallel_instance": [parent, index],
                "parallel_scopes": [*context.get("parallel_scopes", []), f"{parent}:{index}"]}
            for index, binding in enumerate(bindings, start=first)
        ], predecessors=(occurrence.id,))
        loop.update(index=stop, parallel=True)
        if first == 0:
            loop["completed"] = 0
        if node.multi_instance is not None and node.multi_instance.completion_after is not None:
            loop["completion_after"] = node.multi_instance.completion_after
        occurrence.context = {**context, "loop": loop}
        occurrence.status = "waiting" if stop == count else "ready"
        occurrence.started_at = occurrence.started_at or now()
        await get_db().commit()

    async def _foreach(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                       values: dict[str, Any], claim: str) -> None:
        if occurrence.status == "waiting":
            return
        settings = ForeachSettings.model_validate(node.config)
        item_name = settings.item_variable
        item_variable = next(variable for variable in graph.variables if variable.name == item_name)
        context = deepcopy(occurrence.context)
        loop: dict[str, Any] = context.get("loop", {"index": 0})
        if "items" not in loop:
            loop["items"] = iteration_items(node, values, settings.array_variable, item_variable)
        context["loop"] = loop
        occurrence.context = context
        index: int = loop["index"]
        if index == len(loop["items"]):
            values["output"] = {"iterations": index}
            values.setdefault("results", {})[node.id] = values["output"]
            await self._complete(run, occurrence, graph, values, claim)
            return
        binding = {item_name: loop["items"][index]}
        await validate_resource_constraints([item_variable], binding, agent_id=run.launcher_agent_id)
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return
        occurrence.status = "waiting"
        occurrence.started_at = occurrence.started_at or now()
        each = next(link for link in graph.outgoing(node.id) if link.foreach_branch == "each")
        body_context = {key: value for key, value in context.items() if key not in {"loop", "converged", "triggered_wait"}}
        scopes: dict[str, str] = context.get("scoped_outputs", {})
        enqueue(current, each.target, {**body_context, "incoming_flow": each.id, "return_node": str(occurrence.id),
            "ancestors": [*context.get("ancestors", []), str(occurrence.id)], "forks": [],
            "foreach_items": {**context.get("foreach_items", {}), **binding}, "foreach_index": index,
            "scoped_outputs": {name: anchor for name, anchor in scopes.items() if name not in binding}})
        await get_db().commit()

    async def _finish_iteration(self, run: ProcessRun, occurrence: ProcessNodeRun, values: dict[str, Any],
                                returning: UUID) -> None:
        parent = await get_db().get(ProcessNodeRun, returning)
        assert parent is not None
        context = deepcopy(parent.context)
        loop: dict[str, Any] = context["loop"]
        output_item: str | None = loop.get("scoped_output_item")
        terminated = "terminate_scope" in occurrence.context
        if loop.get("parallel"):
            threshold: int | None = loop.get("completion_after")
            if threshold is not None or output_item is not None or "completed" in loop:
                await self._count_parallel_completion(run, parent, occurrence, values, context, loop, threshold, output_item, terminated)
                return
            if parent.status == "waiting":
                pending = await get_db().scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == run.id,
                    ProcessNodeRun.id != occurrence.id, ProcessNodeRun.status.in_(("ready", "waiting")),
                    ProcessNodeRun.context["ancestors"].contains([str(returning)])).limit(1))
                if pending is None:
                    parent.status = "ready"
            return
        ends: dict[str, Any] = {**loop.get("ends", {}), str(occurrence.id): values}
        loop["ends"] = ends
        if "handler_outputs" in loop:
            node = local_graph(run, occurrence).node(occurrence.node_key)
            if node.kind == "end":
                loop["handler_outputs"] = list(dict.fromkeys([*loop["handler_outputs"], *node.outputs]))
        key = str(returning)
        pending = await get_db().scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == run.id,
            ProcessNodeRun.id != occurrence.id, ProcessNodeRun.id != parent.id,
            ProcessNodeRun.status.in_(("ready", "waiting", "cancelling")),
            (ProcessNodeRun.context["return_node"].astext == key) | ProcessNodeRun.context["ancestors"].contains([key]),
        ).limit(1))
        if pending is None:
            drop_scope_triggers(run, {key}, preserve_boundary=parent.id)
            if terminated:
                loop["terminated"] = loop.get("terminated", 0) + 1
            else:
                if output_item is not None:
                    await self._record_subprocess_output(occurrence, parent.node_key, output_item)
                if loop.get("capture_compensation"):
                    self._record_compensation_snapshot(run, parent, occurrence, values)
            baseline: dict[str, Any] = context["values"].get("results", {})
            writes: dict[str, Any] = {}
            local_output: str | None = loop.get("instance_output_item")
            for end_values in ends.values():
                for field, value in end_values.get("results", {}).items():
                    if field in baseline and baseline[field] == value:
                        continue
                    if local_output is not None and isinstance(value, dict):
                        value = {name: entry for name, entry in cast(dict[str, Any], value).items() if name != local_output}
                    if field in writes and writes[field] != value:
                        raise ValueError(f"Loop end events both write results.{field}")
                    writes[field] = value
            loop["index"] += 1
            loop["iteration_predecessors"] = list(ends)
            if not terminated and "completion_total" in loop:
                loop["completion_satisfied"] = await self._after_multi_instance_completion(
                    run, parent, occurrence, loop, values, completed=loop["index"] - loop.get("terminated", 0))
            # Saved subprocess runs use per-iteration data results.
            if "results" in loop:
                loop["results"].append(values["data"])
            loop.pop("ends", None)
            context["values"] = {**context["values"], "data": values["data"], "results": {**baseline, **writes}}
            if parent.status != "cancelling" and "propagating_error" not in occurrence.context:
                parent.status = "ready"
        parent.context = context

    async def _record_subprocess_output(self, occurrence: ProcessNodeRun, activity: str, name: str) -> None:
        anchor = await get_db().get(ProcessNodeRun, UUID(occurrence.context["scoped_outputs"][name]), populate_existing=True)
        assert anchor is not None
        if "scoped_output_value" not in anchor.context:
            raise ValueError(f"{activity}: missing multi-instance output {name}")
        anchor.context = {**anchor.context, "iteration_output": anchor.context["scoped_output_value"]}

    async def _count_parallel_completion(self, run: ProcessRun, parent: ProcessNodeRun, occurrence: ProcessNodeRun,
                                         values: dict[str, Any], context: dict[str, Any], loop: dict[str, Any], threshold: int | None,
                                         output_item: str | None, terminated: bool) -> None:
        prefix = f"{parent.id}:"
        scope = occurrence.context["parallel_scopes"][-1]
        assert scope.startswith(prefix)
        active = select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id,
            ProcessNodeRun.id != occurrence.id, ProcessNodeRun.status.in_(("ready", "waiting", "cancelling")),
            ProcessNodeRun.context["ancestors"].contains([str(parent.id)]))
        unfinished = await get_db().scalar(active.with_only_columns(ProcessNodeRun.id)
            .where(ProcessNodeRun.context["parallel_scopes"].contains([scope])).limit(1))
        if unfinished is not None:
            return
        drop_scope_triggers(run, {scope})
        counter = "terminated" if terminated else "completed"
        if not terminated and output_item is not None:
            await self._record_subprocess_output(occurrence, parent.node_key, output_item)
        if not terminated and loop.get("capture_compensation"):
            self._record_compensation_snapshot(run, parent, occurrence, values)
        loop[counter] = loop.get(counter, 0) + 1
        completed = loop.get("completed", 0)
        satisfied = threshold is not None and completed >= threshold
        if not terminated and "completion_total" in loop:
            satisfied = await self._after_multi_instance_completion(run, parent, occurrence, loop, values, completed=completed) or satisfied
        if parent.status == "cancelling" or "propagating_error" in occurrence.context:
            parent.context = context
            return
        if satisfied:
            # Fence the remaining work in the transaction that records completion.
            pending = await get_db().scalars(active)
            scopes: set[str] = set()
            for item in pending:
                scopes.update(key for key in item.context["parallel_scopes"] if key.startswith(prefix))
                item.status = "cancelling"
            drop_scope_triggers(run, scopes)
            loop["stop_scopes"] = sorted(scopes)
            parent.status = "waiting"
        elif parent.status == "waiting" and completed + loop.get("terminated", 0) == loop["index"]:
            parent.status = "ready"
        parent.context = context

    async def _after_multi_instance_completion(self, run: ProcessRun, parent: ProcessNodeRun, occurrence: ProcessNodeRun,
                                               loop: dict[str, Any], values: dict[str, Any], *, completed: int) -> bool:
        graph = local_graph(run, parent)
        node = graph.node(parent.node_key)
        settings = node.multi_instance
        assert settings is not None
        created: int = loop["index"]
        terminated: int = loop.get("terminated", 0)
        index: int = occurrence.context["foreach_index"]
        attributes: dict[str, int] = {
            "loopCounter": index + 1, "numberOfInstances": created,
            "numberOfActiveInstances": created - completed - terminated,
            "numberOfCompletedInstances": completed, "numberOfTerminatedInstances": terminated,
        }
        notice = settings.notification
        emissions: list[tuple[int, SignalReference, TypedValue | None]] = []
        completion_signal = None
        if isinstance(notice, MultiInstanceNotification) and (notice.behavior == "None" or completed == 1):
            payload = TypedValue.model_validate(wrap_external("object", attributes))
            if notice.signal is None:
                completion_signal = payload
            else:
                emissions.append((0, notice.signal.reference, payload))

        async def emit_signals() -> None:
            if emissions or completion_signal is not None:
                await get_db().flush()
                emitted_at = now()
                if completion_signal is not None:
                    enqueue_completion_signal(run, occurrence, parent.id, emitted_at, completion_signal)
                for emission, reference, payload in emissions:
                    await enqueue_signal(run, occurrence, reference, emitted_at, payload, emission_index=emission)

        if settings.completion_condition is None and not isinstance(notice, MultiInstanceComplexBehavior):
            await emit_signals()
            return False
        data: dict[str, Any] = values["data"]
        call = node.call_data
        inputs: list[tuple[str, str, Any, str]] = []
        outputs: list[tuple[str, str, Any, str]] = []
        if isinstance(settings, MultiInstanceCollection):
            items: list[dict[str, Any]] = loop["items"]
            declared = call.collection_input if call is not None else None
            port = next((port for port in call.specification.inputs if port.id == declared.port_ref), None) if call is not None and declared is not None else None
            collection_name, item_name = port.name if port is not None else settings.array_variable, settings.item_variable
            inputs = [(port.id if port is not None else collection_name, collection_name,
                [unwrap(item) for item in items], "loopDataInput"),
                (declared.item.id if declared is not None else item_name, item_name, unwrap(items[index]), "inputDataItem")]
        if (output := settings.output) is not None:
            await get_db().flush()
            collected = await self._iteration_outputs(run, parent, completed)
            declared = call.collection_output if call is not None else None
            port = next((port for port in call.specification.outputs if port.id == declared.port_ref), None) if call is not None and declared is not None else None
            collection_name, item_name = port.name if port is not None else output.array_variable, output.item_variable
            current = occurrence.context.get("iteration_output") or data[item_name]
            outputs = [(port.id if port is not None else collection_name, collection_name,
                [unwrap(item) for item in collected], "loopDataOutput"),
                (declared.item.id if declared is not None else item_name, item_name, unwrap(current), "outputDataItem")]

        def configure_context(context: AssociationContext) -> None:
            for ref, name, value, alias in inputs:
                context.add_input(ref, name, value)
                context.variables[alias] = context.variables[name]
            for ref, name, value, alias in outputs:
                context.add_output(ref, name, value, variable=name)
                context.variables[alias] = context.variables[name]
            context.set_activity_attributes(node.id, node.title, attributes)

        properties = ({prop.binding.variable: (prop.binding.ref, prop.binding.name) for prop in notice.properties}
            if isinstance(notice, MultiInstanceComplexBehavior) else {})
        context = AssociationContext({name: unwrap(value) for name, value in data.items()} if graph.typed else data, properties, None)
        configure_context(context)
        messages: list[tuple[str, MessageReference, TypedValue | None]] = []
        failure: tuple[int, MultiInstanceErrorRule] | None = None
        escalations: list[tuple[int, EscalationEmission]] = []
        if isinstance(notice, MultiInstanceComplexBehavior):
            for emission, rule in enumerate(notice.rules, 1):
                if not context.boolean(rule.condition.xpath, "multi-instance behavior condition"):
                    continue
                if isinstance(rule, MultiInstanceMessageRule):
                    if rule.event_id is None:
                        raise ValueError(f"{node.id}: the implicit BPMN Message needs an event identifier for its Message Flow")
                    payload = outgoing_payload(rule.data, data, node=rule.event_id, family="Message", context_scope=configure_context)
                    messages.append((rule.event_id, rule.message.reference, payload))
                elif isinstance(rule, MultiInstanceErrorRule):
                    if failure is None:
                        failure = emission, rule
                elif isinstance(rule, MultiInstanceEscalationRule):
                    code = rule.escalation.code
                    assert code is not None
                    source = rule.event_id or node.id
                    payload = outgoing_payload(rule.data, data, node=source, family="Escalation", context_scope=configure_context)
                    escalations.append((emission, EscalationEmission(occurrence=uuid5(occurrence.id, f"escalation:{emission}"),
                        code=code, node_name=source, payload=payload, item_contract=rule.data.contract if rule.data is not None else None)))
                else:
                    payload = outgoing_payload(rule.data, data, node=rule.event_id or node.id, family="Signal", context_scope=configure_context)
                    emissions.append((emission, rule.signal.reference, payload))
        completed_loop = settings.completion_condition is not None and context.boolean(
            settings.completion_condition.xpath, "multi-instance completion condition")
        interrupted = False
        if escalations:
            interrupted, pending = await self._dispatch_escalations(run, parent, graph, occurrence, escalations,
                include_activity=True, error_index=failure[0] if failure is not None else None)
            if pending:
                loop.setdefault("pending_escalations", []).extend(pending)
        await emit_signals()
        for event, reference, payload in messages:
            enqueue_message_payload(run, occurrence, event, reference, payload, data)
        if failure is not None and not interrupted:
            _, error_rule = failure
            code = error_rule.error.code
            if boundary := error_boundary(graph, node.id, code):
                scope: dict[str, str | None] = {"owner": str(parent.id), "parallel": None, "boundary": boundary.id, "handler": None}
            else:
                scope = await self._interrupting_scope(run, parent, graph, code)
            affected = await self._scope_activities(run, occurrence, scope)
            await self._begin_scope_interruption(run, occurrence, scope, affected)
            occurrence.finished_at = None
            occurrence.context = {**occurrence.context, "return_node": None, "propagating_error": {
                "code": code, "message": f"BPMN error {code}", "completion_event": error_rule.event_id or node.id}}
        return completed_loop

    async def _finish_parallel_stop(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                                    loop: dict[str, Any], claim: str) -> None:
        scopes: list[str] = loop["stop_scopes"]
        if scopes:
            affected = list(await get_db().scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id,
                ProcessNodeRun.context["parallel_scopes"].has_any(array(scopes))).execution_options(populate_existing=True)))
            await get_db().commit()  # Workers need the run row to confirm their stop.
            stopped = await self._stop_activity_effects(run, affected, scoped=True)
            current = await self._fenced(run.id, claim)
            if not stopped or current is None or current.engine_metadata["native"].get("cancel_requested"):
                return
            await self._mark_cancelled(affected)
            run = current
        values = await self._workspace_values(run, occurrence)
        await self._complete_loop(run, occurrence, graph, node, values, loop["completed"] + loop.get("terminated", 0), claim)

    async def _mark_cancelled(self, affected: list[ProcessNodeRun]) -> None:
        finished_at = now()
        cancelled: list[UUID] = []
        for item in affected:
            if item.status == "cancelling":
                item.status = "cancelled"
                item.finished_at = finished_at
                cancelled.append(item.id)
        if cancelled:
            await get_db().execute(update(ProcessNodeAttempt).where(ProcessNodeAttempt.node_run_id.in_(cancelled),
                ProcessNodeAttempt.status.not_in(("completed", "failed", "cancelled", "returned", "broker_returned")))
                .values(status="cancelled", finished_at=finished_at))

    async def _activate_error_boundary(self, run: ProcessRun, occurrence: ProcessNodeRun, boundary: Flow,
                                       error: dict[str, Any], values: dict[str, Any]) -> None:
        drop_scope_triggers(run, {str(occurrence.id)})
        state = deepcopy(run.engine_metadata["native"])
        if state.get("step_root") == str(occurrence.id):
            state.pop("step_root", None)
        state["sequence"] += 1
        run.engine_metadata = {**run.engine_metadata, "native": state}
        occurrence.output = error
        context = {key: value for key, value in occurrence.context.items() if key not in {"loop", "converged"}}
        enqueue(run, boundary.target, {**context, "incoming_flow": boundary.id, "boundary_error": error, "values": values},
            predecessors=(occurrence.id,))
        get_db().add(ProcessRunEvent(run_id=run.id, event_id=f"node:{occurrence.id}:error-caught",
            source="native", event_type="node.error.caught",
            payload={"node": occurrence.node_key, "occurrence": str(occurrence.id), "error": error, "boundary": boundary.target}))
        await get_db().commit()

    async def _arm_boundary_events(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                                   values: dict[str, Any], claim: str) -> bool:
        boundaries = [(flow.id, graph.node(flow.target)) for flow in graph.outgoing(occurrence.node_key)
            if graph.node(flow.target).kind in ATTACHED_EVENT_KINDS - {"compensation_boundary", "cancel_boundary"}]
        if not boundaries:
            return False
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return True
        at = now()
        identity = str(occurrence.id)
        context = occurrence.context
        scopes = ["root", *context.get("ancestors", []), *context.get("parallel_scopes", []), identity]
        timers: list[ScopeTimer] = []
        messages: list[ScopeMessage] = []
        for flow, boundary in boundaries:
            if boundary.kind == "escalation_boundary":
                continue  # Escalations are raised synchronously from an enclosed token.
            if boundary.catch_triggers:
                subscription = ScopeTrigger(handler=boundary.id, anchor=occurrence.id, scope=identity,
                    scopes=scopes, interrupting=boundary.cancel_activity, boundary_flow=flow)
                more_timers, more_messages = prepare_multiple_scope_triggers(
                    boundary, subscription, values["data"], at, typed=graph.typed)
                timers.extend(more_timers)
                messages.extend(more_messages)
            elif boundary.kind in {"message_boundary", "signal_boundary"}:
                wait = (PendingWait(node_key=boundary.id, completion_activity=occurrence.id, payload_type="object")
                    if boundary.completion_signal is not None else activate_wait(boundary, values["data"], at))
                messages.append(ScopeMessage(handler=boundary.id, anchor=occurrence.id, scope=identity, scopes=scopes,
                    wait=wait, interrupting=boundary.cancel_activity, boundary_flow=flow,
                    armed_at=at if boundary.kind == "signal_boundary" else None))
            else:
                due, cycle = activate_timer(boundary, values["data"], at, typed=graph.typed)
                if due is not None:
                    timers.append(ScopeTimer(handler=boundary.id, anchor=occurrence.id, scope=identity,
                        scopes=scopes, due_at=due, interrupting=boundary.cancel_activity, cycle=cycle, boundary_flow=flow))
        occurrence.context = {**context, "boundary_events_armed": True}
        occurrence.started_at = occurrence.started_at or at
        register_scope_triggers(current, timers, messages)
        await get_db().commit()
        # Re-enter through the frontier after arming an event, so an interrupt
        # received at admission is visible before the attached activity runs.
        return bool(messages) or any(timer.due_at <= at for timer in timers)

    async def _admit_due_scope_timers(self, run: ProcessRun, claim: str) -> None:
        at = now()
        timed = sorted((timer for timer in scope_timers(run) if timer.due_at <= at),
            key=lambda timer: (timer.due_at, str(timer.anchor), timer.handler))
        if not timed:
            return
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return
        run = current
        for timer in timed[:FRONTIER_BATCH_SIZE]:
            timers = scope_timers(run)
            if timer not in timers:
                continue
            if await has_pending_scope_signal(run, {timer.scope}, before=timer.due_at):
                continue
            timers.remove(timer)
            anchor = await get_db().get(ProcessNodeRun, timer.anchor)
            assert anchor is not None
            attached = timer.boundary_flow is not None
            owner: str | None = str(anchor.id) if attached else anchor.context.get("return_node")
            parallel = timer.scope if timer.scope not in {owner, "root"} else None
            active = (anchor.status in {"ready", "waiting"} if attached
                else await self._scope_has_active_flow(run, owner, parallel, main_only=True))
            if not active:
                set_scope_timers(run, timers)
                continue
            if ((not timer.interrupting or timer.parallel_multiple) and timer.cycle is not None
                    and (cycle := timer.cycle.next()) is not None):
                timers.append(timer.model_copy(update={"due_at": cycle.due(), "cycle": cycle}))
            set_scope_timers(run, timers)
            if timer.trigger_key is not None:
                await self._admit_multiple_scope_event(run, timer, anchor,
                    ParallelStartReceipt(key=timer.trigger_key, kind="timer", at=timer.due_at))
                continue
            context = {key: value for key, value in anchor.context.items() if key in SCOPE_CONTEXT_FIELDS}
            context.update(forks=[], values={"results": {}}, event_timer={"kind": "timer", "at": timer.due_at.isoformat()},
                event_handler_scopes=list(anchor.context.get("event_handler_scopes", [])))
            if attached:
                context.update(incoming_flow=timer.boundary_flow,
                    forks=anchor.context.get("forks", []) if timer.interrupting else [],
                    values={"results": expression_context(anchor).get("results", {})})
                if not timer.interrupting:
                    context["boundary_handlers"] = {**context.get("boundary_handlers", {}), str(anchor.id): anchor.node_key}
            else:
                context["event_handler_scopes"].append(timer.scope)
            handler = enqueue(run, timer.handler, context, predecessors=(anchor.id,))
            if timer.interrupting:
                scope = {"owner": owner, "parallel": parallel, "boundary": timer.boundary_flow}
                if not attached:
                    handler.context = {**handler.context, "inactive_error_handlers": [
                        *context.get("inactive_error_handlers", []), owner or "root"]}
                affected = await self._scope_activities(run, handler, scope, include_owner=attached)
                await self._begin_scope_interruption(run, handler, scope, affected)
        await get_db().commit()

    @classmethod
    async def active_message_scope(cls, run: ProcessRun, subscription: ScopeMessage) -> ProcessNodeRun | None:
        anchor = await get_db().get(ProcessNodeRun, subscription.anchor, populate_existing=True)
        if anchor is None:
            return None
        if subscription.boundary_flow is not None:
            return anchor if anchor.status in {"ready", "waiting"} else None
        owner: str | None = anchor.context.get("return_node")
        parallel = subscription.scope if subscription.scope not in {owner, "root"} else None
        return anchor if await cls._scope_has_active_flow(run, owner, parallel) else None

    @classmethod
    async def admit_scope_message(cls, run: ProcessRun, subscription: ScopeMessage, anchor: ProcessNodeRun,
                                       signal: ProcessSignal) -> ProcessNodeRun | None:
        if subscription.trigger_key is not None:
            kind = "signal" if signal.signal_ref is not None else "message"
            return await cls._admit_multiple_scope_event(run, subscription, anchor,
                ParallelStartReceipt(key=subscription.trigger_key, kind=kind, event=signal))
        return await cls._admit_scoped_event(run, subscription, anchor, "event_message", signal.model_dump(mode="json"))

    @classmethod
    async def _admit_multiple_scope_event(cls, run: ProcessRun, subscription: ScopeTrigger, anchor: ProcessNodeRun,
                                          receipt: ParallelStartReceipt) -> ProcessNodeRun | None:
        handler = local_graph(run, anchor).node(subscription.handler)
        node = handler
        if subscription.boundary_flow is None:
            assert handler.body is not None
            node = next(entry for entry in handler.body.nodes if entry.start_triggers)
        if not receipt.matches(node):
            raise ValueError(f"{node.id}: invalid BPMN Multiple Catch trigger")
        receipts = stage_scoped_parallel_start(run, subscription, node, receipt) if node.parallel_multiple else [receipt]
        if not receipts:
            return None
        return await cls._admit_scoped_event(run, subscription, anchor, "scope_start_receipts",
            [item.model_dump(mode="json", exclude_none=True) for item in receipts])

    @classmethod
    async def _admit_scoped_event(cls, run: ProcessRun, subscription: ScopeTrigger, anchor: ProcessNodeRun,
                                  context_key: str, payload: dict[str, Any] | list[dict[str, Any]]) -> ProcessNodeRun:
        context = event_subprocess_context(anchor, subscription.scope)
        context[context_key] = payload
        attached = subscription.boundary_flow is not None
        if attached:
            context.update(incoming_flow=subscription.boundary_flow,
                forks=anchor.context.get("forks", []) if subscription.interrupting else [],
                values={"results": expression_context(anchor).get("results", {})},
                event_handler_scopes=list(anchor.context.get("event_handler_scopes", [])))
            if not subscription.interrupting and local_graph(run, anchor).token_semantics == "galaris":
                context["boundary_handlers"] = {**context.get("boundary_handlers", {}), str(anchor.id): anchor.node_key}
        handler = enqueue(run, subscription.handler, context, predecessors=(anchor.id,))
        if subscription.interrupting:
            owner: str | None = str(anchor.id) if attached else context.get("return_node")
            parallel = subscription.scope if subscription.scope not in {owner, "root"} else None
            scope = {"owner": owner, "parallel": parallel, "boundary": subscription.boundary_flow}
            if not attached:
                handler.context = {**handler.context, "inactive_error_handlers": [*context.get("inactive_error_handlers", []), owner or "root"]}
            affected = await cls._scope_activities(run, handler, scope, include_owner=attached)
            await cls._begin_scope_interruption(run, handler, scope, affected)
        await get_db().flush()
        return handler

    @staticmethod
    async def _scope_has_active_flow(run: ProcessRun, owner: str | None, parallel: str | None, *, main_only: bool = False) -> bool:
        query = select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == run.id,
            ProcessNodeRun.status.in_(("ready", "waiting")))
        if main_only:
            query = query.where(~func.coalesce(ProcessNodeRun.context["event_handler_scopes"]
                .contains([parallel or owner or "root"]), False))
        if parallel is not None:
            query = query.where(ProcessNodeRun.context["parallel_scopes"].contains([parallel]))
        elif owner is not None:
            query = query.where(ProcessNodeRun.context["ancestors"].contains([owner]))
        return await get_db().scalar(query.limit(1)) is not None

    @staticmethod
    def _escalation_boundary(graph: Workflow, host: ProcessNodeRun, code: str
                             ) -> tuple[ScopeTrigger, ProcessNodeRun, Node] | None:
        boundaries = {node.escalation_event.code: (flow, node) for flow in graph.outgoing(host.node_key)
            if (node := graph.node(flow.target)).kind == "escalation_boundary" and node.escalation_event is not None}
        if hit := boundaries.get(code) or boundaries.get(None):
            flow, handler = hit
            return ScopeTrigger(handler=handler.id, anchor=host.id, scope=str(host.id), scopes=[],
                interrupting=handler.cancel_activity, boundary_flow=flow.id), host, handler
        return None

    async def _escalation_handler(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, code: str,
                                  *, include_activity: bool = False,
                                  ) -> tuple[ScopeTrigger, ProcessNodeRun, Node] | None:
        if include_activity and (boundary := self._escalation_boundary(graph, occurrence, code)) is not None:
            return boundary
        frame = occurrence
        while True:
            starts = {start.escalation_event.code: (node.id, start) for node in graph.nodes
                if node.event_subprocess and node.body is not None and node.id != frame.node_key
                for start in node.body.nodes if start.start_event == "escalation" and start.escalation_event is not None}
            if match := starts.get(code) or starts.get(None):
                handler, start = match
                return ScopeTrigger(handler=handler, anchor=frame.id, scope=execution_scope(frame.context), scopes=[],
                    interrupting=start.start_interrupting), frame, start
            owner: str | None = frame.context.get("return_node")
            if owner is None:
                return None
            parent = await get_db().get(ProcessNodeRun, UUID(owner))
            assert parent is not None
            graph = local_graph(run, parent)
            if boundary := self._escalation_boundary(graph, parent, code):
                return boundary
            frame = parent

    @staticmethod
    async def _escalation_accepted(parent: UUID | None, occurrence: UUID) -> bool:
        assert parent is not None
        return await get_db().scalar(select(ProcessRunEvent.id).where(ProcessRunEvent.run_id == parent,
            ProcessRunEvent.event_id == f"escalation:{occurrence}:accepted")) is not None

    @staticmethod
    def _relay_escalation(run: ProcessRun, emission: EscalationEmission) -> None:
        get_db().add(ProcessRunEvent(run_id=run.id, event_id=f"escalation:{emission.occurrence}:upward", source="native",
            event_type="run.escalation.upward", payload=emission.model_dump(mode="json", exclude_none=True)))

    async def _dispatch_escalations(self, run: ProcessRun, host: ProcessNodeRun, graph: Workflow,
                                    occurrence: ProcessNodeRun, escalations: list[tuple[int, EscalationEmission]], *,
                                    include_activity: bool = False, error_index: int | None = None,
                                    complete_origin: bool = False) -> tuple[bool, list[str]]:
        planned: list[tuple[int, EscalationEmission, ScopeTrigger | None, ProcessNodeRun, dict[str, Any]]] = []
        for index, emission in escalations:
            target = await self._escalation_handler(run, host, graph, emission.code, include_activity=include_activity)
            if target is not None:
                subscription, anchor, receiver = target
                planned.append((index, emission, subscription, anchor, emission.event_data(receiver)))
            else:
                planned.append((index, emission, None, host, emission.event_data()))
        first_interrupt = next((index for index, _, subscription, _, _ in planned if subscription is not None
            and subscription.interrupting and (error_index is None or index < error_index)), None)
        interruption: tuple[ScopeTrigger, ProcessNodeRun, dict[str, Any]] | None = None
        pending: list[str] = []
        for index, emission, subscription, anchor, payload in planned:
            handler = None
            if subscription is None:
                if has_bpmn_caller(run):
                    self._relay_escalation(run, emission)
                    if first_interrupt is None and error_index is None:
                        pending.append(str(emission.occurrence))
            elif not subscription.interrupting:
                await self._admit_scoped_event(run, subscription, anchor, "event_escalation", payload)
                handler = subscription.handler
            elif index == first_interrupt:
                interruption = subscription, anchor, payload
                handler = subscription.handler
            get_db().add(ProcessRunEvent(run_id=run.id, event_id=f"node:{occurrence.id}:escalation:{index}", source="native",
                event_type="node.escalation.thrown", payload={**payload, "handler": handler}))
        if interruption is not None:
            subscription, anchor, payload = interruption
            if complete_origin:
                occurrence.status = "success"
                occurrence.finished_at = now()
                occurrence.output = payload
            await self._admit_scoped_event(run, subscription, anchor, "event_escalation", payload)
        return interruption is not None, pending

    async def _observe_called_escalation(self, run: ProcessRun, occurrence: ProcessNodeRun, attempt: ProcessNodeAttempt,
                                         child: ProcessRun, claim: str) -> bool:
        if child.parent_run_id != run.id or child.caller_node_attempt_id != attempt.id or not has_bpmn_caller(child):
            return False
        receipt = attempt.receipt or {}
        notice = await get_db().scalar(select(ProcessRunEvent).where(ProcessRunEvent.run_id == child.id,
            ProcessRunEvent.event_type == "run.escalation.upward", ProcessRunEvent.id > receipt.get("escalation_cursor", 0))
            .order_by(ProcessRunEvent.id).limit(1))
        if notice is None:
            return False
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return True
        await get_db().refresh(occurrence, attribute_names=["status"])
        if occurrence.status not in {"ready", "waiting"}:
            return True
        emission = EscalationEmission.model_validate(notice.payload)
        host = occurrence
        if occurrence.context.get("multi_instance_child"):
            wrapper = await get_db().get(ProcessNodeRun, UUID(occurrence.context["return_node"]))
            assert wrapper is not None
            host = wrapper
        target = await self._escalation_handler(current, host, local_graph(current, host), emission.code, include_activity=True)
        subscription = None
        if target is not None:
            subscription, anchor, receiver = target
            await self._admit_scoped_event(current, subscription, anchor, "event_escalation", emission.event_data(receiver))
        elif has_bpmn_caller(current) and not await self._escalation_accepted(current.parent_run_id, emission.occurrence):
            existing = await get_db().scalar(select(ProcessRunEvent.id).where(ProcessRunEvent.run_id == run.id,
                ProcessRunEvent.event_id == f"escalation:{emission.occurrence}:upward"))
            if existing is None:
                self._relay_escalation(current, emission)
            await get_db().commit()
            return True

        # An interrupting handler cancels the child before its throw can release the outgoing token.
        if subscription is None or not subscription.interrupting:
            get_db().add(ProcessRunEvent(run_id=run.id, event_id=f"escalation:{emission.occurrence}:accepted", source="native",
                event_type="run.escalation.accepted", payload={"child": str(child.id), "call": occurrence.node_key,
                    "handler": subscription.handler if subscription is not None else None}))
        attempt.receipt = {**receipt, "escalation_cursor": notice.id}
        await get_db().commit()
        return True

    async def _throw_escalation(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                                values: dict[str, Any], claim: str) -> None:
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return
        event = node.escalation_event
        assert event is not None and event.code is not None
        if occurrence.context.get("escalation_pending") and not await self._escalation_accepted(current.parent_run_id, occurrence.id):
            return
        if not occurrence.context.get("escalation_emitted"):
            data = None
            if (binding := node.escalation_data) is not None:
                writers: dict[str, str] = {}
                values = await self._workspace_values(current, occurrence, writers=writers)
                occurrence.context = with_data_reads(occurrence.context, occurrence.id, writers,
                    (prop.variable for prop in binding.properties))
                data = outgoing_payload(binding, values["data"], node=node.id, family="Escalation")
            emission = EscalationEmission(occurrence=occurrence.id, code=event.code, node_name=node.id,
                payload=data, item_contract=binding.contract if binding is not None else None)
            if target := await self._escalation_handler(current, occurrence, graph, event.code):
                subscription, anchor, receiver = target
                payload = emission.event_data(receiver)
                if subscription.interrupting:
                    # The throw has completed its work. Fence the other tokens in this transaction.
                    occurrence.status = "success"
                    occurrence.finished_at = now()
                    occurrence.output = payload
                await self._admit_scoped_event(current, subscription, anchor, "event_escalation", payload)
            else:
                subscription = None
                payload = emission.event_data()
            occurrence.context = {**occurrence.context, "escalation_emitted": True}
            values["output"] = payload
            get_db().add(ProcessRunEvent(run_id=current.id, event_id=f"node:{occurrence.id}:escalation", source="native",
                event_type="node.escalation.thrown", payload={**payload, "handler": subscription.handler if subscription else None}))
            if subscription is None and has_bpmn_caller(current):
                self._relay_escalation(current, emission)
                occurrence.status = "waiting"
                occurrence.started_at = occurrence.started_at or now()
                occurrence.context = {**occurrence.context, "values": values, "escalation_pending": True}
                await get_db().commit()
                return
            if subscription is not None and subscription.interrupting:
                state = deepcopy(current.engine_metadata["native"])
                if state.get("step_root") == str(occurrence.id):
                    state.pop("step_root", None)
                current.engine_metadata = {**current.engine_metadata, "native": state}
                await get_db().commit()
                return
        if node.end_event == "escalation":
            await self._end(current, occurrence, graph, values, claim)
        else:
            await self._complete(current, occurrence, graph, values, claim)

    @staticmethod
    async def _compensation_pending(run: UUID, pending: str | list[str]) -> bool:
        ids = [UUID(pending)] if isinstance(pending, str) else [UUID(identity) for identity in pending]
        return await get_db().scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == run,
            ProcessNodeRun.id.in_(ids), ProcessNodeRun.status.in_(("ready", "waiting", "cancelling"))).limit(1)) is not None

    async def _called_compensation(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, claim: str) -> None:
        source_id, handler = occurrence.context["called_compensation"]
        attempt = await get_db().scalar(select(ProcessNodeAttempt).where(ProcessNodeAttempt.node_run_id == occurrence.id))
        if attempt is None:
            from .native_actors import validate_execution_access

            source = await get_db().get(ProcessRun, UUID(source_id))
            if source is None:
                raise ProcessEngineError("invalid_called_compensation", "The completed call is unavailable")
            await validate_execution_access(run, graph)
            source_graph = Workflow.model_validate(source.launch_snapshot["definition"]["graph"])
            await queue_called_compensation(run, occurrence, source, source_graph, handler)
            occurrence.status = "waiting"
            occurrence.started_at = now()
            await get_db().commit()
            return
        assert attempt.child_run_id is not None
        child = await get_db().get(ProcessRun, attempt.child_run_id, populate_existing=True)
        assert child is not None
        if await self._observe_called_escalation(run, occurrence, attempt, child, claim):
            return
        if child.status not in process_service.TERMINAL_STATUSES:
            return
        if child.status != "success":
            attempt.status = "failed"
            attempt.error = child.error_message or child.status
            attempt.finished_at = now()
            raise ProcessEngineError(child.error_code or "called_compensation_failed", attempt.error)
        attempt.status = "completed"
        attempt.finished_at = attempt.finished_at or now()
        attempt.receipt = {}
        values = await self._workspace_values(run, occurrence)
        values["output"] = attempt.receipt
        await self._complete(run, occurrence, graph, values, claim)

    @staticmethod
    def _compensation_requests(run: ProcessRun, original: ProcessNodeRun) -> list[str] | None:
        if original.run_id == run.id:
            return original.context.get("compensation_requested")
        if "compensation_requested" in original.context:
            return []
        return run.execution_state.get("source_compensation_requests", {}).get(str(original.id))

    @staticmethod
    def _remember_compensation(run: ProcessRun, original: ProcessNodeRun, handlers: list[str]) -> None:
        if original.run_id == run.id:
            original.context = {**original.context, "compensation_requested": handlers}
        else:
            run.execution_state = {**run.execution_state, "source_compensation_requests": {
                **run.execution_state.get("source_compensation_requests", {}), str(original.id): handlers}}

    @staticmethod
    def _compensation_context(throw: ProcessNodeRun, scope: str, original: ProcessNodeRun,
                              previous: list[str], *, abandoning: bool) -> dict[str, Any]:
        context = event_subprocess_context(throw, scope)
        if abandoning:
            # Keep the data of the completed activity's scope. Its normal continuation has been fenced.
            context.pop("return_node", None)
            for key in ("scoped_properties", "scoped_outputs", "foreach_items", "foreach_index"):
                context.pop(key, None)
                if key in original.context:
                    context[key] = original.context[key]
        context["body_path"] = list(original.context.get("body_path", []))
        context["ancestors"] = [*context.get("ancestors", []), str(throw.id)]
        if previous:
            context["compensation_after"] = previous
        return context

    def _admit_called_compensations(self, run: ProcessRun, throw: ProcessNodeRun, scope: str, original: ProcessNodeRun,
                                    host: Node, calls: list[tuple[UUID, str]], previous: list[str], *,
                                    error_code: str | None, transaction_cancel: bool, abandoning: bool) -> list[str]:
        parallel = host.multi_instance is not None and not host.multi_instance.is_sequential
        stack: list[str] = []
        for source, handler in calls:
            context = self._compensation_context(throw, scope, original, previous, abandoning=abandoning)
            occurrence = enqueue(run, host.id, {**context, "called_compensation": [str(source), handler]})
            identity = str(occurrence.id)
            stack.append(identity)
            if not parallel:
                previous = [identity]
            payload = {"activity": host.id, "activity_occurrence": str(original.id), "throw": throw.node_key,
                "handler": host.id, "handler_occurrence": identity}
            if error_code is not None:
                payload["error_code"] = error_code
            get_db().add(ProcessRunEvent(run_id=run.id, event_id=f"node:{original.id}:compensation:{source}",
                source="native", event_type="node.compensation.requested",
                payload={**payload, **({"transaction_cancel": True} if transaction_cancel else {})}))
        self._remember_compensation(run, original, stack)
        return stack if parallel else previous

    @staticmethod
    def _compensation_names(activity: Node) -> set[str]:
        names: set[str] = {prop.binding.variable for prop in activity.body.local_properties} if activity.body is not None else set()
        if isinstance(activity.multi_instance, MultiInstanceCollection):
            names.add(activity.multi_instance.item_variable)
        if activity.multi_instance is not None and activity.multi_instance.output is not None:
            names.add(activity.multi_instance.output.item_variable)
        return names

    def _record_compensation_snapshot(self, run: ProcessRun, parent: ProcessNodeRun, occurrence: ProcessNodeRun,
                                      values: dict[str, Any]) -> None:
        host = local_graph(run, parent).node(parent.node_key)
        snapshot = {name: values["data"][name] for name in self._compensation_names(host) if name in values["data"]}
        occurrence.context = {**occurrence.context, "compensation_snapshot": snapshot}

    async def _admit_compensation(self, run: ProcessRun, throw: ProcessNodeRun, scope: str, original: ProcessNodeRun,
                                  host: Node, boundary_handler: str | None, previous: list[str], *,
                                  error_code: str | None, transaction_cancel: bool, abandoning: bool) -> list[str]:
        event_handler = host.compensation_subprocess
        if event_handler is not None:
            frames = list(await get_db().scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == original.run_id,
                ProcessNodeRun.context["return_node"].astext == str(original.id), ProcessNodeRun.status == "success",
                ProcessNodeRun.context.has_key("compensation_snapshot"))
                .order_by(ProcessNodeRun.finished_at.desc(), ProcessNodeRun.admission_order.desc())))
            assert host.body is not None
            if not subprocess_entries(host.body):
                frames = [original]
        else:
            frames = [original]
        stack: list[str] = []
        parallel = event_handler is not None and host.multi_instance is not None and not host.multi_instance.is_sequential
        for frame in frames:
            context = self._compensation_context(throw, scope, original, previous, abandoning=abandoning)
            identity = uuid4()
            if event_handler is not None:
                context["body_path"].append(host.id)
                context["compensation_scope"] = str(frame.id)
                context["scoped_properties"] = {**context.get("scoped_properties", {}),
                    **{name: str(identity) for name in self._compensation_names(host)}}
                context["scoped_property_values"] = frame.context.get("compensation_snapshot", {})
                handler = event_handler.id
            else:
                assert boundary_handler is not None
                handler = boundary_handler
            enqueue(run, handler, context, occurrence=identity)
            stack.append(str(identity))
            if not parallel:
                previous = [str(identity)]
            event_id = f"node:{original.id}:compensation" + (f":{frame.id}" if event_handler is not None else "")
            payload: dict[str, Any] = {"activity": original.node_key, "activity_occurrence": str(original.id), "throw": throw.node_key,
                "handler": handler, "handler_occurrence": str(identity)}
            if error_code is not None:
                payload["error_code"] = error_code
            if transaction_cancel:
                payload["transaction_cancel"] = True
            get_db().add(ProcessRunEvent(run_id=run.id, event_id=event_id, source="native",
                event_type="node.compensation.requested", payload=payload))
        self._remember_compensation(run, original, stack)
        return stack if parallel and stack else previous

    async def _admit_compensations(self, run: ProcessRun, throw: ProcessNodeRun, scopes: list[CompensationScope], *,
                                   error_code: str | None = None, transaction_cancel: bool = False,
                                   abandoning: bool = False) -> list[str]:
        selected: dict[str, tuple[ProcessNodeRun, Node, str | None]] = {}
        calls: dict[str, list[tuple[UUID, str]]] = {}
        for scope in scopes:
            named_activity = scope.named_activity
            boundaries = scope.graph.compensation_handlers()
            hosts = {node.id: node for node in scope.graph.nodes if (node.id in boundaries or node.compensation_subprocess is not None
                or node.kind == "call" and node.global_task is None)
                and (named_activity is None or named_activity == node.id)}
            if not hosts:
                continue
            query = select(ProcessNodeRun).where(ProcessNodeRun.run_id == (scope.source_run or run.id), ProcessNodeRun.status == "success",
                ProcessNodeRun.node_key.in_(hosts),
                ProcessNodeRun.context["return_node"].astext == scope.owner,
                ~ProcessNodeRun.context.has_key("multi_instance_child"), ~ProcessNodeRun.context.has_key("called_compensation"))
            if named_activity is not None:
                query = query.where(~ProcessNodeRun.context.has_key("compensation_requested"))
            if scope.parallel is not None:
                query = query.where(ProcessNodeRun.context["parallel_scopes"].contains([scope.parallel]))
            if scope.iteration is not None:
                query = query.where(ProcessNodeRun.context["scope_iteration"].as_integer() == scope.iteration)
            originals = await get_db().scalars(query)
            for original in originals:
                identity = str(original.id)
                if identity in selected or named_activity is not None and self._compensation_requests(run, original) is not None:
                    continue
                host, boundary = hosts[original.node_key], boundaries.get(original.node_key)
                if host.kind == "call" and boundary is None:
                    sources = await completed_compensable_calls(original)
                    if not sources:
                        continue
                    calls[identity] = sources
                selected[identity] = (original, host, boundary)
        completed = sorted(selected.values(), reverse=True,
            key=lambda entry: (entry[0].finished_at or datetime.min.replace(tzinfo=timezone.utc), entry[0].admission_order))
        targets = {str(original.id): (original, host, boundary) for original, host, boundary in completed}
        if not any(self._compensation_requests(run, original) is None for original, _, _ in completed):
            return []
        graph = local_graph(run, throw, body_path=[]) if len(targets) > 1 else None
        trace = (graph is not None and graph.token_semantics == "bpmn" and
            (graph.typed and "data_writers" in run.execution_state or not (graph.variables or run.data or run.input)
                and not any(scope.graph.local_properties for scope in scopes)))
        schedule = await compensation_schedule(completed[0][0].run_id, list(targets), trace=trace)
        enclosing = {str(throw.id), *cast(list[str], throw.context.get("ancestors", []))}
        handlers: dict[str, list[str]] = {}
        for identity, dependencies in schedule:
            original, host, boundary = targets[identity]
            previous = list(dict.fromkeys(handler for dependency in dependencies for handler in handlers[dependency]))
            existing = self._compensation_requests(run, original)
            if existing is None and identity in calls:
                handlers[identity] = self._admit_called_compensations(run, throw, execution_scope(throw.context), original,
                    host, calls[identity], previous, error_code=error_code, transaction_cancel=transaction_cancel, abandoning=abandoning)
            elif existing is None:
                handlers[identity] = await self._admit_compensation(run, throw, execution_scope(throw.context), original, host,
                    boundary, previous, error_code=error_code, transaction_cancel=transaction_cancel, abandoning=abandoning)
            else:
                # A targeted request can have started the handler while this broadcast was still on its normal flow.
                handlers[identity] = list(dict.fromkeys([*previous, *(item for item in existing if item not in enclosing)]))
        return list(dict.fromkeys(handler for group in handlers.values() for handler in group))

    @staticmethod
    async def _explicit_compensation_scope(run: ProcessRun, throw: ProcessNodeRun, graph: Workflow,
                                           named_activity: str | None) -> CompensationScope:
        parent_path = throw.context.get("body_path", [])[:-1]
        if named_activity is not None and any(node.id == named_activity for node in graph.nodes):
            return CompensationScope.of(graph, throw)
        if original_scope := throw.context.get("compensation_scope"):
            frame = await get_db().get(ProcessNodeRun, UUID(original_scope))
            assert frame is not None
            if frame.context.get("body_path", []) == parent_path:
                return CompensationScope.of(local_graph(run, frame), frame)
        if (error_scope := throw.context.get("error_compensation_scope")) is not None and error_scope["path"] == parent_path:
            return CompensationScope(local_graph(run, throw, body_path=parent_path), error_scope["owner"],
                error_scope["parallel"], error_scope["iteration"])
        source = run.launch_snapshot.get("compensation_source")
        if source is not None and throw.context.get("body_path") == [run.launch_snapshot["compensation_handler"]]:
            return CompensationScope(local_graph(run, throw, body_path=[]), None, source_run=UUID(source))
        return CompensationScope.of(graph, throw)

    async def _request_compensation(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                                    definition: CompensationEvent) -> list[str]:
        scope = await self._explicit_compensation_scope(run, occurrence, graph, definition.activity)
        return await self._admit_compensations(run, occurrence, [replace(scope, named_activity=definition.activity)])

    async def _throw_compensation(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                                  node: Node, claim: str) -> None:
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return
        definition = node.compensation_event
        assert definition is not None
        if pending := occurrence.context.get("compensation_waiting"):
            if await self._compensation_pending(run.id, pending):
                return
        else:
            previous = await self._request_compensation(current, occurrence, graph, definition)
            if previous and definition.wait_for_completion:
                occurrence.context = {**occurrence.context, "compensation_waiting": previous}
                occurrence.status = "waiting"
                occurrence.started_at = occurrence.started_at or now()
                await get_db().commit()
                return
        values = await self._workspace_values(current, occurrence)
        if node.end_event == "compensation":
            await self._end(current, occurrence, graph, values, claim)
        else:
            await self._complete(current, occurrence, graph, values, claim)

    @staticmethod
    async def _scope_activities(run: ProcessRun, occurrence: ProcessNodeRun,
                                scope: dict[str, str | None], *, include_owner: bool = False) -> list[ProcessNodeRun]:
        query = select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id, ProcessNodeRun.id != occurrence.id,
            ProcessNodeRun.status.in_(("ready", "waiting", "cancelling")))
        if (parallel := scope["parallel"]) is not None:
            query = query.where(ProcessNodeRun.context["parallel_scopes"].contains([parallel]))
        elif (owner := scope["owner"]) is not None:
            inside = ProcessNodeRun.context["ancestors"].contains([owner])
            query = query.where((inside | (ProcessNodeRun.id == UUID(owner))) if include_owner else inside)
        return list(await get_db().scalars(query.execution_options(populate_existing=True)))

    @staticmethod
    async def _begin_scope_interruption(run: ProcessRun, occurrence: ProcessNodeRun,
                                         scope: dict[str, str | None], affected: list[ProcessNodeRun]) -> None:
        # Fence admissions and late results in the same transaction as the trigger.
        drop_scope_triggers(run, {scope["parallel"] or scope["owner"] or "root"})
        for pending in affected:
            pending.status = "cancelling"
        if scope["boundary"] is not None and (identity := scope["owner"]) is not None:
            wrapper = await get_db().get(ProcessNodeRun, UUID(identity))
            assert wrapper is not None
            wrapper.status = "cancelling"
        occurrence.status = "waiting"
        occurrence.started_at = occurrence.started_at or now()
        occurrence.context = {**occurrence.context, "terminate_scope": scope}

    async def _stop_scope(self, run: ProcessRun, affected: list[ProcessNodeRun],
                          scope: dict[str, str | None], claim: str) -> ProcessRun | None:
        await get_db().commit()
        stopped = await self._stop_activity_effects(run, affected, scoped=scope["owner"] is not None, require_confirmation=True)
        current = await self._fenced(run.id, claim)
        if not stopped or current is None or current.engine_metadata["native"].get("cancel_requested"):
            return None
        await self._mark_cancelled(affected)
        state = deepcopy(current.engine_metadata["native"])
        if state.get("step_root") in {str(item.id) for item in affected}:
            state.pop("step_root", None)
            current.engine_metadata = {**current.engine_metadata, "native": state}
        return current

    async def _interrupting_scope(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                                  error_code: str | None) -> dict[str, str | None]:
        owner = None
        parallel = None
        boundary_flow = None
        handler = None
        scope_graph = graph
        inactive: list[str] = occurrence.context.get("inactive_error_handlers", [])
        if path := occurrence.context.get("body_path"):
            wrappers = await get_db().scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id,
                ProcessNodeRun.id.in_([UUID(value) for value in occurrence.context["ancestors"]]),
                ProcessNodeRun.node_key.in_(path)).order_by(ProcessNodeRun.admission_order.desc()))
            for wrapper in wrappers:
                identity = str(wrapper.id)
                instance = next((item for item in occurrence.context.get("parallel_scopes", [])
                    if item.startswith(identity + ":")), None)
                if error_code is None:
                    owner, parallel = identity, instance
                    break
                if identity not in inactive and (candidate := error_event_handler(scope_graph, error_code)):
                    if await self._scope_has_active_flow(run, identity, instance, main_only=True):
                        owner, parallel, handler = identity, instance, candidate
                        break
                scope_graph = local_graph(run, wrapper)
                if boundary := error_boundary(scope_graph, wrapper.node_key, error_code):
                    owner, boundary_flow = identity, boundary.id
                    break
        if error_code is not None and owner is None and "root" not in inactive:
            candidate = error_event_handler(scope_graph, error_code)
            if candidate is not None and await self._scope_has_active_flow(run, None, None, main_only=True):
                handler = candidate
        return {"owner": owner, "parallel": parallel, "boundary": boundary_flow, "handler": handler}

    async def _abort_compensation_scopes(self, run: ProcessRun, occurrence: ProcessNodeRun, scope: dict[str, str | None],
                                         affected: list[ProcessNodeRun], *, transaction_cancel: bool) -> list[CompensationScope]:
        owner = scope["owner"]
        inactive: set[str] = set(occurrence.context.get("inactive_error_handlers", []))
        scopes: list[CompensationScope] = []
        if owner is None and scope["handler"] is None and "root" not in inactive:
            scopes.append(CompensationScope(local_graph(run, occurrence, body_path=[]), None))
        wrappers = {str(item.id): item for item in affected}
        if owner is not None and scope["boundary"] is not None:
            wrapper = await get_db().get(ProcessNodeRun, UUID(owner))
            assert wrapper is not None
            wrappers[owner] = wrapper
        graphs: dict[tuple[str, ...], dict[str, Node]] = {}
        embedded: list[tuple[str, ProcessNodeRun, Node]] = []
        for identity, wrapper in wrappers.items():
            path = tuple(cast(list[str], wrapper.context.get("body_path", [])))
            if path not in graphs:
                graphs[path] = {node.id: node for node in local_graph(run, wrapper).nodes}
            host = graphs[path][wrapper.node_key]
            if host.body is not None and host.is_activity:
                embedded.append((identity, wrapper, host))
        # An Error that interrupts a Transaction is a hazard, so it bypasses the Transaction's compensation.
        hazards = {identity for identity, _, host in embedded if host.transaction is not None} if not transaction_cancel else set[str]()
        for identity, wrapper, host in embedded:
            if (identity in inactive or identity == owner and scope["handler"] is not None
                    or identity in hazards or not hazards.isdisjoint(wrapper.context.get("ancestors", []))):
                continue
            assert host.body is not None
            scopes.append(CompensationScope(host.body, identity))
        return scopes

    async def _settle_interruption(self, run: ProcessRun, occurrence: ProcessNodeRun, scope: dict[str, str | None],
                                   claim: str, error_code: str | None, *, transaction_cancel: bool = False) -> ProcessRun | None:
        if pending := occurrence.context.get("abort_compensation_pending"):
            if await self._compensation_pending(run.id, pending):
                return None
            current = await self._fenced(run.id, claim)
            return current if current is not None and not current.engine_metadata["native"].get("cancel_requested") else None
        affected = await self._scope_activities(run, occurrence, scope)
        if "terminate_scope" not in occurrence.context:
            await self._begin_scope_interruption(run, occurrence, scope, affected)
        current = await self._stop_scope(run, affected, scope, claim)
        if current is None:
            return None
        scopes: list[CompensationScope] = []
        if requests := occurrence.context.get("multiple_end_interrupt_compensation"):
            graph = local_graph(current, occurrence)
            for request in requests:
                definition = CompensationEvent.model_validate(request)
                explicit = await self._explicit_compensation_scope(current, occurrence, graph, definition.activity)
                scopes.append(replace(explicit, named_activity=definition.activity))
        resume_owner = scope["owner"] if error_code is None and not transaction_cancel else None
        occurrence.context = {**occurrence.context, "return_node": resume_owner}
        if transaction_cancel or error_code is not None:
            scopes.extend(await self._abort_compensation_scopes(current, occurrence, scope, affected, transaction_cancel=transaction_cancel))
        if scopes:
            admitted = await self._admit_compensations(current, occurrence, scopes, error_code=error_code,
                transaction_cancel=transaction_cancel, abandoning=True)
            if admitted:
                occurrence.context = {**occurrence.context, "abort_compensation_pending": admitted}
                await get_db().commit()
                return None
        return current

    async def _cancel_transaction(self, run: ProcessRun, occurrence: ProcessNodeRun, claim: str) -> None:
        scope: dict[str, str | None] | None = occurrence.context.get("terminate_scope")
        owner = occurrence.context.get("return_node") if scope is None else scope["owner"]
        assert owner is not None
        wrapper = await get_db().get(ProcessNodeRun, UUID(owner))
        assert wrapper is not None
        parent = local_graph(run, wrapper)
        boundary = next(flow for flow in parent.outgoing(wrapper.node_key) if parent.node(flow.target).kind == "cancel_boundary")
        if scope is None:
            scope = {"owner": owner, "parallel": None, "boundary": boundary.id, "handler": None}
        current = await self._settle_interruption(run, occurrence, scope, claim, None, transaction_cancel=True)
        if current is None:
            return
        completed_at = now()
        payload = {"transaction": wrapper.node_key, "transaction_occurrence": owner, "source": occurrence.node_key}
        wrapper.status = "cancelled"
        wrapper.finished_at = completed_at
        wrapper.output = payload
        occurrence.status = "success"
        occurrence.finished_at = completed_at
        occurrence.output = payload
        state = deepcopy(current.engine_metadata["native"])
        if state.get("step_root") in {owner, str(occurrence.id)}:
            state.pop("step_root", None)
        state["sequence"] += 1
        current.engine_metadata = {**current.engine_metadata, "native": state}
        context = {key: value for key, value in wrapper.context.items() if key not in {
            "loop", "converged", "boundary_events_armed", "boundary_timers_armed"}}
        enqueue(current, boundary.target, {**context, "incoming_flow": boundary.id, "transaction_cancel": payload},
            predecessors=(wrapper.id,))
        get_db().add(ProcessRunEvent(run_id=run.id, event_id=f"node:{owner}:transaction-cancelled", source="native",
            event_type="node.transaction.cancelled", payload={**payload, "boundary": boundary.target}))
        await get_db().commit()

    async def _interrupting_end(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                                claim: str, error_code: str | None, message: str | None = None, *,
                                payload: dict[str, Any] | None = None) -> None:
        persisted_scope: dict[str, str | None] | None = occurrence.context.get("terminate_scope")
        scope = persisted_scope if persisted_scope is not None else await self._interrupting_scope(run, occurrence, graph, error_code)
        current = await self._settle_interruption(run, occurrence, scope, claim, error_code)
        if current is None:
            return
        if error_code is not None:
            implicit: str | None = occurrence.context.get("propagating_error", {}).get("completion_event")
            failure: dict[str, Any] = {"code": error_code, "message": message or f"BPMN error {error_code}",
                "node_name": implicit or occurrence.node_key}
            if payload is not None:
                failure["payload"] = payload
            emitted = implicit is not None or graph.node(occurrence.node_key).end_event in {"error", "multiple"}
            if handler := scope.get("handler"):
                occurrence.status = "success" if emitted else "error"
                occurrence.finished_at = now()
                occurrence.output = failure
                await self._activate_error_subprocess(current, occurrence, scope, handler, failure)
                return
            if (identity := scope["owner"]) is not None:
                wrapper = await get_db().get(ProcessNodeRun, UUID(identity))
                assert wrapper is not None
                parent_graph = local_graph(current, wrapper)
                boundary = next(flow for flow in parent_graph.outgoing(wrapper.node_key) if flow.id == scope["boundary"])
                wrapper.status = "error"
                wrapper.finished_at = now()
                occurrence.status = "success" if emitted else "error"
                occurrence.finished_at = wrapper.finished_at
                occurrence.output = failure
                values = await self._workspace_values(current, wrapper)
                await self._activate_error_boundary(current, wrapper, boundary, failure, values)
                return
            current.engine_metadata = {**current.engine_metadata, "native": {**current.engine_metadata["native"],
                "status": "error", "error": failure, "bpmn_error": True}}
            if not emitted or implicit is not None:
                occurrence.status = "success" if emitted else "error"
                occurrence.finished_at = now()
                occurrence.output = failure
                await get_db().commit()
                return
            values = {**await self._workspace_values(current, occurrence), "output": failure}
            await self._complete(current, occurrence, graph, values, claim, forward=False)
            return
        if scope["owner"] is None:
            current.engine_metadata = {**current.engine_metadata, "native": {**current.engine_metadata["native"], "terminated": True}}
        values = await self._workspace_values(current, occurrence)
        await self._complete_end(current, occurrence, graph, values, claim)

    async def _activate_error_subprocess(self, run: ProcessRun, occurrence: ProcessNodeRun,
                                         scope: dict[str, str | None], handler: str, error: dict[str, Any]) -> None:
        owner = scope["owner"]
        context: dict[str, Any] = {"body_path": [], "ancestors": [], "forks": [], "values": {"results": {}}}
        if owner is not None:
            wrapper = await get_db().get(ProcessNodeRun, UUID(owner))
            assert wrapper is not None
            body = local_graph(run, wrapper).node(wrapper.node_key).body
            assert body is not None
            frame_query = select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id,
                ProcessNodeRun.context["return_node"].astext == owner,
                ProcessNodeRun.node_key.in_(subprocess_entries(body)))
            if parallel := scope["parallel"]:
                frame_query = frame_query.where(ProcessNodeRun.context["parallel_scopes"].contains([parallel]))
            frame = await get_db().scalar(frame_query.order_by(ProcessNodeRun.admission_order.desc()).limit(1))
            assert frame is not None
            inherited = SCOPE_CONTEXT_FIELDS | {"event_handler_scopes"}
            context.update((key, value) for key, value in frame.context.items() if key in inherited)
        context.update(event_failure=error,
            error_compensation_scope={"owner": owner, "parallel": scope["parallel"], "path": context["body_path"],
                "iteration": context.get("scope_iteration")},
            inactive_error_handlers=[*occurrence.context.get("inactive_error_handlers", []), owner or "root"])
        state = deepcopy(run.engine_metadata["native"])
        if state.get("step_root") == str(occurrence.id):
            state.pop("step_root", None)
        state["sequence"] += 1
        run.engine_metadata = {**run.engine_metadata, "native": state}
        enqueue(run, handler, context, predecessors=(occurrence.id,))
        get_db().add(ProcessRunEvent(run_id=run.id, event_id=f"node:{occurrence.id}:error-caught", source="native",
            event_type="node.error.caught", payload={"node": occurrence.node_key, "occurrence": str(occurrence.id),
                "error": error, "event_subprocess": handler}))
        await get_db().commit()

    async def _has_active_occurrences(self, run_id: UUID, excluding: UUID) -> bool:
        pending = await get_db().scalar(select(ProcessNodeRun.id).where(
            ProcessNodeRun.run_id == run_id, ProcessNodeRun.id != excluding,
            ProcessNodeRun.status.in_(("ready", "waiting", "cancelling"))).limit(1))
        return pending is not None

    async def _has_interrupting_escalation(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                                           escalations: list[tuple[int, EscalationEmission]]) -> bool:
        can_interrupt = False
        for _, emission in escalations:
            target = await self._escalation_handler(run, occurrence, graph, emission.code)
            if target is not None:
                subscription, _, receiver = target
                emission.event_data(receiver)
                can_interrupt |= subscription.interrupting
            else:
                can_interrupt |= has_bpmn_caller(run)
        return can_interrupt

    async def _dispatch_multiple_escalations(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                                             escalations: list[tuple[int, EscalationEmission]]) -> bool:
        interrupted, pending = await self._dispatch_escalations(run, occurrence, graph, occurrence, escalations, complete_origin=True)
        if pending:
            occurrence.context = {**occurrence.context, "multiple_end_pending_escalations": pending}
        return interrupted

    async def _publish_multiple_results(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                                        data: dict[str, Any]) -> bool:
        results = node.multiple_results
        messages = [(result.message.reference, result.operation_ref, outgoing_payload(result.data, data, node=node.id, family="Message"))
            for result in results if isinstance(result, MessageEventAlternative)]
        signals = [(index, result.signal.reference, outgoing_payload(result.data, data, node=node.id, family="Signal"))
            for index, result in enumerate(results) if isinstance(result, SignalEventAlternative)]
        escalations: list[tuple[int, EscalationEmission]] = []
        for index, result in enumerate(results):
            if isinstance(result, MultipleEndEscalation):
                code = result.escalation.code
                assert code is not None
                payload = outgoing_payload(result.data, data, node=node.id, family="Escalation")
                escalations.append((index, EscalationEmission(occurrence=uuid5(occurrence.id, f"escalation:{index}"),
                    code=code, node_name=node.id, payload=payload, item_contract=result.data.contract if result.data is not None else None)))
        # Effect validation can fail before the enclosing occurrence is recorded as failed.
        async with get_db().begin_nested():
            if messages:
                enqueue_message_payloads(run, occurrence, node.id, messages, data)
            emitted_at = now()
            for index, reference, payload in signals:
                await enqueue_signal(run, occurrence, reference, emitted_at, payload, emission_index=index)
            occurrence.context = {**occurrence.context, "multiple_results_published": True}
            if (error := next((result for result in node.end_results if isinstance(result, MultipleEndError)), None)) is not None:
                detail = outgoing_payload(error.data, data, node=node.id, family="Error")
                occurrence.context = {**occurrence.context, "multiple_end_error": {"code": error.error.code,
                    "payload": detail.model_dump(mode="json") if detail is not None else None}}
            requests = [result.compensation for result in results if isinstance(result, MultipleEndCompensation)]
            if requests and (node.cancels_transaction or any(isinstance(result, (MultipleEndError, MultipleEndTerminate))
                    for result in node.end_results)):
                occurrence.context = {**occurrence.context, "multiple_end_interrupt_compensation": [
                    request.model_dump(mode="json") for request in requests]}
                requests = []
            admitted: list[str] = []
            waiting: list[str] = []
            # A synchronous request must retain the receipts when another result targets the same activity.
            for request in sorted(requests, key=lambda item: (not item.wait_for_completion, item.activity is not None)):
                handlers = await self._request_compensation(run, occurrence, graph, request)
                admitted.extend(handlers)
                if request.wait_for_completion:
                    waiting.extend(handlers)
            defer = bool(admitted and escalations) and await self._has_interrupting_escalation(run, occurrence, graph, escalations)
            if defer:
                # An escalation can fence this scope, including handlers scheduled by an asynchronous request.
                occurrence.context = {**occurrence.context, "multiple_end_deferred_escalations": [
                    [index, emission.model_dump(mode="json")] for index, emission in escalations]}
                waiting = admitted
            if waiting:
                occurrence.context = {**occurrence.context, "compensation_waiting": list(dict.fromkeys(waiting))}
            interrupted = False if defer else await self._dispatch_multiple_escalations(run, occurrence, graph, escalations)
        return interrupted

    async def _settle_multiple_results(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                                       node: Node, data: dict[str, Any]) -> bool:
        interrupted = False
        if node.multiple_results and not occurrence.context.get("multiple_results_published"):
            interrupted = await self._publish_multiple_results(run, occurrence, graph, node, data)
        if (compensations := occurrence.context.get("compensation_waiting")) and await self._compensation_pending(run.id, compensations):
            occurrence.status = "waiting"
            occurrence.started_at = occurrence.started_at or now()
            await get_db().commit()
            return False
        if deferred := occurrence.context.get("multiple_end_deferred_escalations"):
            async with get_db().begin_nested():
                escalations = [(index, EscalationEmission.model_validate(emission)) for index, emission in deferred]
                interrupted = await self._dispatch_multiple_escalations(run, occurrence, graph, escalations)
                occurrence.context = {key: value for key, value in occurrence.context.items() if key != "multiple_end_deferred_escalations"}
        if interrupted:
            state = deepcopy(run.engine_metadata["native"])
            if state.get("step_root") == str(occurrence.id):
                state.pop("step_root", None)
            run.engine_metadata = {**run.engine_metadata, "native": state}
            await get_db().commit()
        return not interrupted

    async def _multiple_escalations_accepted(self, run: ProcessRun, occurrence: ProcessNodeRun) -> bool:
        for identity in occurrence.context.get("multiple_end_pending_escalations", []):
            if not await self._escalation_accepted(run.parent_run_id, UUID(identity)):
                occurrence.status = "waiting"
                occurrence.started_at = occurrence.started_at or now()
                await get_db().commit()
                return False
        return True

    async def _multiple_throw(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow, node: Node,
                              values: dict[str, Any], claim: str) -> None:
        current = await self._fenced(run.id, claim)
        if current is None or current.engine_metadata["native"].get("cancel_requested"):
            return
        if (await self._settle_multiple_results(current, occurrence, graph, node, values["data"])
                and await self._multiple_escalations_accepted(current, occurrence)):
            await self._complete(current, occurrence, graph, values, claim)

    async def _end(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                   values: dict[str, Any], claim: str, *, output_names: list[str] | None = None) -> None:
        node = graph.node(occurrence.node_key)
        scope = execution_scope(occurrence.context)
        local_signal_waits = any(item.wait.signal_ref is not None and item.scope == scope for item in scope_messages(run))
        if node.end_results or local_signal_waits:
            current = await self._fenced(run.id, claim)
            if current is None or current.engine_metadata["native"].get("cancel_requested"):
                return
            run = current
            if not await self._settle_multiple_results(current, occurrence, graph, node, values["data"]):
                return
            # Error and Cancel also stop the scope targeted by Terminate. Settle that shared
            # stop once, with the Error propagation or the transaction's cancellation boundary.
            if error := occurrence.context.get("multiple_end_error"):
                await self._interrupting_end(current, occurrence, graph, claim, error["code"], payload=error["payload"])
                return
            if node.cancels_transaction:
                await self._cancel_transaction(current, occurrence, claim)
                return
            if any(isinstance(result, MultipleEndTerminate) for result in node.end_results):
                await self._interrupting_end(current, occurrence, graph, claim, None)
                return
            if not await self._multiple_escalations_accepted(current, occurrence):
                return
        if local_signal_waits:
            if (node.signal is not None and not occurrence.context.get("signal_published") and any(
                    item.scope == scope and item.wait.signal_ref == node.signal.reference for item in scope_messages(run))):
                # A last End Event can wake a subscription in its own scope.
                payload = outgoing_payload(node.signal_data, values["data"], node=node.id, family="Signal")
                await enqueue_signal(run, occurrence, node.signal.reference, now(), payload)
                occurrence.context = {**occurrence.context, "signal_published": True}
            if await has_pending_scope_signal(run, {scope}):
                occurrence.status = "waiting"
                await get_db().commit()
                return
        await self._complete_end(run, occurrence, graph, values, claim, output_names=output_names)

    async def _complete_end(self, run: ProcessRun, occurrence: ProcessNodeRun, graph: Workflow,
                            values: dict[str, Any], claim: str, *, output_names: list[str] | None = None) -> None:
        output = values["data"]
        if not isinstance(output, dict):
            raise ValueError("Process output must be an object")
        values["output"] = output
        if not occurrence.context.get("return_node"):
            pending = await self._has_active_occurrences(run.id, occurrence.id)
            state = deepcopy(run.engine_metadata["native"])
            if graph.typed:
                data = cast(dict[str, Any], output)
                if graph.io_specification is not None:
                    names = graph.outputs
                else:
                    names = graph.node(occurrence.node_key).outputs if output_names is None else output_names
                output = normalize_patch(selected_variables(graph, names),
                    {name: data[name] for name in names if name in data}, path="end.output")
                values["output"] = output
                reached: list[str] = list(dict.fromkeys([*state.get("end_output_names", []), *names]))
                state["end_output_names"] = reached
                if not pending:
                    output = self._process_outputs(run, graph, reached, data)
            ends: dict[str, Any] = {**state.get("end_results", {}), str(occurrence.id): values["output"] if graph.typed else output}
            state["end_results"] = ends
            if not pending:
                state.update(status="success", output=output)
                state.pop("scope_timers", None)
                state.pop("scope_messages", None)
                state.pop("scope_parallel_starts", None)
                if occurrence.context.get("activity_summary"):
                    state["summary"] = occurrence.context["activity_summary"]
            run.engine_metadata = {**run.engine_metadata, "native": state}
        await self._complete(run, occurrence, graph, values, claim, forward=False)

    @staticmethod
    def _process_outputs(run: ProcessRun, graph: Workflow, names: list[str], data: dict[str, Any]) -> dict[str, Any]:
        spec = graph.io_specification
        selected = (spec.available_outputs(data, run.launch_snapshot.get("bpmn_input_set"), "process.output")
            if spec is not None and spec.has_variants else {name: data[name] for name in names if name in data})
        return normalize_patch(selected_variables(graph, names), selected, path="process.output")

    async def _stop_activity_effects(self, record: ProcessRun, occurrences: list[ProcessNodeRun], *,
                                     scoped: bool = False, require_confirmation: bool = False) -> bool:
        from .isolated_code import isolated_code_runner
        from .remote_python import configured_python_runner
        from .code_broker import reconcile_stopping_file_creation
        from .native_actors import execution_agent

        stopped = True
        by_id = {occurrence.id: occurrence for occurrence in occurrences}
        attempts = list(await get_db().scalars(select(ProcessNodeAttempt)
            .where(ProcessNodeAttempt.node_run_id.in_(by_id)).execution_options(populate_existing=True)))
        for occurrence in occurrences:
            stopped = await stop_decision(occurrence) and stopped
            jobs = deepcopy(occurrence.context.get("code_jobs", {}))
            for job in jobs.values():
                if job.get("stopped"):
                    continue
                runner = configured_python_runner() if job.get("runner") else isolated_code_runner()
                if job.get("runner") and getattr(runner, "identity", None) != job["runner"]:
                    runner = None
                if runner is None:
                    stopped = False
                    continue
                try:
                    observation = await runner.cancel(UUID(job["id"]))
                except ProcessEngineError as error:
                    if not error.retryable:
                        raise
                    stopped = False
                    continue
                job.update(stopped=observation.stopped, status=observation.status)
                stopped = stopped and observation.stopped
            occurrence.context = {**occurrence.context, "code_jobs": jobs}
        await get_db().commit()
        for attempt in attempts:
            if attempt.work_id is None:
                occurrence = by_id[attempt.node_run_id]
                graph = local_graph(record, occurrence)
                node = graph.node(occurrence.node_key)
                if (node.tool_activity or decision_activity(node).kind == "task") and not simple_llm(node):
                    prefix = "process-tool" if node.tool_activity else "process-node"
                    admitted = await work_service.get_submission(execution_agent(graph, node, record.launcher_agent_id),
                        f"{prefix}:{attempt.id}")
                    if admitted is not None:
                        attempt.work_id = admitted.id
                        await get_db().commit()
            if attempt.work_id:
                if attempt.status == "started" and (attempt.receipt or {}).get("call"):
                    await reconcile_stopping_file_creation(record.id, attempt.id)
                    await get_db().commit()
                stopped = await work_service.stop_activity_work(attempt.work_id) and stopped
            if attempt.status == "started":
                stopped = False
        # WorkItems may launch processes through MCP as well as call activities.
        # The persisted run lineage is the complete cancellation authority.
        query = select(ProcessRun).where(ProcessRun.parent_run_id == record.id)
        if scoped:
            query = query.where(ProcessRun.caller_node_attempt_id.in_([attempt.id for attempt in attempts]))
        linked = list(await get_db().scalars(query.execution_options(populate_existing=True)))
        for child in linked:
            if (scoped or require_confirmation) and child.engine_metadata.get("remote_may_continue"):
                raise ProcessEngineError("cancel_unsupported", "A child provider could not confirm cancellation")
            if child.status in process_service.TERMINAL_STATUSES:
                continue
            if child.engine_code == self.code:
                child = await self._lock(child.id)
                if child.status in process_service.TERMINAL_STATUSES:
                    await get_db().commit()
                    continue
                child.engine_metadata = {**child.engine_metadata, "native": {
                    **child.engine_metadata.get("native", {}), "cancel_requested": True, "paused": True}}
                await get_db().commit()
            else:
                child = await process_service.cancel_run(child.id)
                if (scoped or require_confirmation) and child.engine_metadata.get("remote_may_continue"):
                    raise ProcessEngineError("cancel_unsupported", "A child provider could not confirm cancellation")
            stopped = stopped and child.status in process_service.TERMINAL_STATUSES
        return stopped

    async def cancel_run(self, run: EngineRunReference) -> EngineRunSnapshot:
        reference = run
        record = await self._lock(reference.id)
        state = deepcopy(record.engine_metadata.get("native", {}))
        state.update(cancel_requested=True, paused=True, status="cancelling")
        record.engine_metadata = {**record.engine_metadata, "native": state}
        await get_db().commit()
        # A worker may be between committed intent and admission receipt. It
        # observes cancellation and releases its claim; a crashed claim expires.
        stopped = not (state.get("lease_until") and datetime.fromisoformat(state["lease_until"]) > now())
        occurrences = list(await get_db().scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == record.id)
            .execution_options(populate_existing=True)))
        stopped = await self._stop_activity_effects(record, occurrences) and stopped
        record = await self._lock(reference.id)
        state = deepcopy(record.engine_metadata.get("native", {}))
        if stopped:
            state["status"] = "error" if state.get("failure") else "cancelled"
            finished_at = now()
            for occurrence in occurrences:
                if occurrence.status not in {"cancelling", "ready", "waiting"}:
                    continue
                if occurrence.status != "cancelling" and not occurrence.context.get("multi_instance_child"):
                    if "loop" not in occurrence.context:
                        continue
                    node = local_graph(record, occurrence).node(occurrence.node_key)
                    if node.kind != "subprocess" and node.multi_instance is None and node.standard_loop is None:
                        continue
                occurrence.status = "cancelled"
                occurrence.finished_at = finished_at
            record.engine_metadata = {**record.engine_metadata, "native": state}
        await get_db().commit()
        if stopped:
            return snapshot(record)
        return EngineRunSnapshot(status="cancelling", engine_run_id=str(record.id),
            error=EngineError(**state["error"]) if state.get("error") else None)
