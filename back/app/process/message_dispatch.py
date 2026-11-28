"""Deliver BPMN Message Flows between runs with a shared collaboration model."""

from collections.abc import Sequence
from datetime import datetime, timedelta, timezone
import json
from typing import TYPE_CHECKING, Any
from uuid import UUID

from pydantic import BaseModel
from sqlalchemy import ColumnElement, and_, func, or_, select
from sqlalchemy.orm import undefer

from core.database import get_db

from .bpmn_collaboration import MessageRoute, ParticipantReference, message_routes
from .bpmn_event_data import matches_payload, outgoing_payload
from .bpmn_imports import snapshot_sources
from .bpmn_xpath import CorrelationScalar, correlate_context, correlate_message
from .models import BpmnSources, ProcessDefinition, ProcessDefinitionRevision, ProcessMessageDispatch, ProcessNodeRun, ProcessRun, ProcessRunEvent
from .values import TypedValue, unwrap
from .wait_events import BpmnEventReference, MessageReference, ProcessSignal, accept_signal, matching_signal_waits

if TYPE_CHECKING:
    from .bpmn import Node, Workflow


type CorrelationValues = dict[str, list[CorrelationScalar]]
type StoredCorrelation = dict[str, list[list[str | bool | int | float]]]


class ConversationStartReceipt(BaseModel):
    event: ProcessSignal
    route: MessageRoute


def frozen_xml(run: ProcessRun) -> str:
    xml = run.launch_snapshot.get("definition", {}).get("xml")
    if not isinstance(xml, str):
        raise ValueError("The run has no saved BPMN document")
    return xml


def _message_keys(route: MessageRoute, payload: TypedValue | None) -> CorrelationValues:
    if not route.correlation_keys:
        return {}
    if payload is None or payload.value is None:
        raise ValueError(f"{route.flow}: BPMN CorrelationKey delivery needs a Message payload")
    try:
        raw = unwrap(payload.model_dump(mode="json"))
        return {key.id: [correlate_message(field.message_path, raw, field.structure) for field in key.fields]
            for key in route.correlation_keys if key.fields}
    except ValueError as error:
        raise ValueError(f"{route.flow}: {error}") from error


def _stored_keys(run: ProcessRun) -> StoredCorrelation:
    return dict((run.execution_state or {}).get("bpmn_correlation", {}))


def _encoded_key(values: list[CorrelationScalar]) -> list[list[str | bool | int | float]]:
    return [[kind, value] for kind, value in values]


def _participant_key(route: MessageRoute, key: str, *, sending: bool = False) -> str:
    namespace = route.source_namespace if sending else route.target_namespace
    return json.dumps([route.definition_namespace, key]) if namespace is not None else key


def _encoded_target_keys(route: MessageRoute, values: CorrelationValues) -> StoredCorrelation:
    return {_participant_key(route, key): _encoded_key(value) for key, value in values.items()}


def _key_agreements(remembered: StoredCorrelation, incoming: StoredCorrelation) -> list[bool]:
    return [remembered[key] == value for key, value in incoming.items() if key in remembered]


def _start_group_key_matches(route: MessageRoute, remembered: StoredCorrelation, incoming: StoredCorrelation) -> list[bool]:
    if route.start_conversation is not None:
        keys = {_participant_key(route, key) for key in route.start_conversation_keys}
        incoming = {key: value for key, value in incoming.items() if key in keys}
    return _key_agreements(remembered, incoming)


async def _lock_message_start_group(route: MessageRoute, agent_id: int, requester: int | None) -> None:
    # Different Messages may carry different subsets of a gateway's keys.
    group = (["bpmn-conversation", route.definition_namespace, route.collaboration, route.target_process,
        route.start_conversation, agent_id, requester] if route.start_conversation is not None else
        ["bpmn-keyed-gateway", route.definition_namespace, route.target_process, route.parallel_gateway, agent_id, requester])
    if route.target_namespace is not None:
        group.append(route.target_namespace)
    if route.target_requires_participant and route.target_pool is not None:
        group.append(route.target_pool.id)
    identity = json.dumps(group)
    await get_db().execute(select(func.pg_advisory_xact_lock(func.hashtextextended(identity, 0))))


def _conversation_filter(route: MessageRoute) -> ColumnElement[bool]:
    saved = ProcessRun.launch_snapshot["start_message_route"]
    namespace = func.coalesce(saved["collaboration_namespace"].astext, saved["message_ref"]["namespace"].astext)
    return and_(saved.contains({"start_conversation": route.start_conversation,
        "collaboration": route.collaboration, "target_process": route.target_process}),
        namespace == route.definition_namespace,
        func.coalesce(saved["target_namespace"].astext, namespace) == (route.target_namespace or route.definition_namespace))


async def require_new_message_group(process_id: int, gateway: str | None, agent_id: int, requester: int | None,
                                    signal: ProcessSignal, route: MessageRoute | None, keys: StoredCorrelation, *,
                                    participant: ParticipantReference | None = None) -> None:
    from .process_service import TERMINAL_STATUSES

    db = get_db()
    query = select(ProcessRun).where(ProcessRun.process_id == process_id, ProcessRun.launcher_agent_id == agent_id,
        ProcessRun.requester_user_id.is_not_distinct_from(requester), ProcessRun.status.not_in(TERMINAL_STATUSES))
    if participant is not None:
        query = query.where(ProcessRun.launch_snapshot["bpmn_participant"].contains(participant.model_dump(mode="json")))
    if route is not None and route.start_conversation is not None:
        query = query.where(_conversation_filter(route))
    else:
        assert gateway is not None
        query = query.where(ProcessRun.launch_snapshot["start_parallel_gateway"].astext == gateway)
    if route is None:
        group = ["bpmn-parallel-gateway", process_id, gateway, agent_id, requester, signal.correlation]
        if participant is not None:
            group.extend([participant.namespace, participant.collaboration, participant.id])
        identity = json.dumps(group)
        await db.execute(select(func.pg_advisory_xact_lock(func.hashtextextended(identity, 0))))
        active = await db.scalar(query.with_only_columns(ProcessRun.id).where(
            ProcessRun.launch_snapshot["start_message"]["correlation"].astext == signal.correlation).limit(1)) is not None
    else:
        await _lock_message_start_group(route, agent_id, requester)
        states = await db.scalars(query.with_only_columns(ProcessRun.execution_state).where(
            ProcessRun.launch_snapshot["start_message_route"].astext.is_not(None)))
        active = any(any(_start_group_key_matches(route, state.get("bpmn_correlation", {}), keys)) for state in states)
    if active:
        group = route.start_conversation if route is not None and route.start_conversation is not None else gateway
        raise ValueError(f"{group}: this Message correlation already has an active run")


def _receive_rank(run: ProcessRun, route: MessageRoute, values: CorrelationValues) -> int | None:
    if not route.correlation_keys:
        return 0
    typed = run.launch_snapshot["definition"]["graph"].get("schema_version") == "galaris.bpmn/v2"
    remembered = _stored_keys(run)
    matches_existing = False
    try:
        data: dict[str, Any] | None = None
        for key in route.correlation_keys:
            if key.id not in values:
                continue
            remembered_key = _participant_key(route, key.id)
            if any(field.data_path is not None for field in key.fields):
                if data is None:
                    data = {name: unwrap(value) for name, value in run.data.items()} if typed else run.data
                expected = [correlate_context(field.data_path, data, field.structure)
                    for field in key.fields if field.data_path is not None]
                if expected != values[key.id]:
                    return None
                matches_existing = True
            elif remembered_key in remembered:
                if remembered[remembered_key] != _encoded_key(values[key.id]):
                    return None
                matches_existing = True
    except ValueError:
        # An unpopulated or incompatible process value cannot match a Message.
        return None
    if matches_existing:
        return 1
    return None if any(_participant_key(route, key.id) in remembered for key in route.correlation_keys) else 0


def _remember_key(run: ProcessRun, remembered: StoredCorrelation) -> None:
    if remembered:
        run.execution_state = {**(run.execution_state or {}), "bpmn_correlation": remembered}


def start_message_keys(xml: str, route: MessageRoute, signal: ProcessSignal, replayed: dict[str, ProcessSignal],
                       replay_routes: dict[str, dict[str, Any]], *, sources: BpmnSources | None = None) -> StoredCorrelation:
    if not matches_message_route(xml, route, sources=sources):
        raise ValueError("The current BPMN revision does not contain the previous Message route")
    remembered = _encoded_target_keys(route, _message_keys(route, signal.payload))
    for target, event in replayed.items():
        raw = replay_routes.get(target)
        if raw is None:
            raise ValueError(f"{target}: the previous correlation route is missing")
        previous = MessageRoute.model_validate(raw)
        if (previous.parallel_gateway != route.parallel_gateway or previous.target_node != target
                or previous.message_ref != event.message_ref or not matches_message_route(xml, previous, sources=sources)):
            raise ValueError(f"{target}: the current BPMN revision cannot replay this correlation route")
        incoming = _encoded_target_keys(previous, _message_keys(previous, event.payload))
        agreements = _key_agreements(remembered, incoming)
        if not all(agreements):
            raise ValueError(f"{target}: a replayed Message conflicts with the initialized correlation")
        remembered.update(incoming)
    return remembered


async def replay_conversation_starts(run: ProcessRun, graph: "Workflow", xml: str, route: MessageRoute, start: ProcessSignal,
                                     keys: StoredCorrelation, sources: BpmnSources | None) -> list[ConversationStartReceipt]:
    original = MessageRoute.model_validate(run.launch_snapshot.get("start_message_route"))
    if original != route or route.start_conversation is None:
        raise ValueError("The saved BPMN revision does not contain the previous start Conversation")
    saved = [ConversationStartReceipt.model_validate(value) for value in run.launch_snapshot.get("start_conversation_replay", [])]
    replayed = {receipt.event.event_id: receipt for receipt in saved}
    rows = await get_db().scalars(select(ProcessRunEvent.payload).where(ProcessRunEvent.run_id == run.id,
        ProcessRunEvent.event_type == "run.signal.received",
        ProcessRunEvent.payload["message_route"]["start_conversation"].astext == route.start_conversation)
        .order_by(ProcessRunEvent.id))
    for payload in rows:
        receipt = ConversationStartReceipt(event=ProcessSignal.model_validate(payload["event"]),
            route=MessageRoute.model_validate(payload["message_route"]))
        if replayed.setdefault(receipt.event.event_id, receipt) != receipt:
            raise ValueError("Conflicting deliveries in the previous start Conversation")
    for event, previous in ((receipt.event, receipt.route) for receipt in replayed.values()):
        if (event.event_id == start.event_id or event.message_ref != previous.message_ref
                or previous.start_conversation != route.start_conversation or previous.collaboration != route.collaboration
                or previous.target_process != route.target_process or previous.definition_namespace != route.definition_namespace
                or previous.target_namespace != route.target_namespace
                or previous.target_pool is not None and route.target_pool is not None and previous.target_pool != route.target_pool
                or not matches_message_route(xml, previous, sources=sources)):
            raise ValueError(f"{previous.target_node}: the saved BPMN revision cannot replay this Message Start")
        entry = graph.message_start(previous.target_node, previous.message_ref)
        if entry.start_event not in {"message", "multiple"} or not matches_payload(event.payload, entry.start_payload_binding(event)):
            raise ValueError(f"{entry.id}: the saved BPMN revision cannot replay these Message data")
        incoming = _encoded_target_keys(previous, _message_keys(previous, event.payload))
        if not any(_start_group_key_matches(previous, keys, incoming)) or not all(_key_agreements(keys, incoming)):
            raise ValueError(f"{entry.id}: a replayed Message conflicts with the start Conversation")
        keys.update(incoming)
    return list(replayed.values())


def enqueue_messages(run: ProcessRun, source: ProcessNodeRun, node: "Node", data: dict[str, Any]) -> None:
    """Write every delivery alongside the sending occurrence's completion."""
    assert node.message is not None
    correlation = None
    payload = outgoing_payload(node.message_data, data, node=node.id, family="Message")
    variable = node.config.get("correlation_variable")
    if isinstance(variable, str):
        value = unwrap(data[variable]) if variable in data else None
        if not isinstance(value, str) or not value.strip() or len(value.strip()) > 500:
            raise ValueError(f"{node.id}: the message requires a valid correlation input")
        correlation = value.strip()
    enqueue_message_payload(run, source, node.id, node.message.reference, payload, data, correlation=correlation)


def enqueue_message_payload(run: ProcessRun, source: ProcessNodeRun, source_node: str, reference: MessageReference,
                            payload: TypedValue | None, data: dict[str, Any], *, correlation: str | None = None) -> None:
    enqueue_message_payloads(run, source, source_node, [(reference, None, payload)], data, correlation=correlation)


def enqueue_message_payloads(run: ProcessRun, source: ProcessNodeRun, source_node: str,
                             payloads: Sequence[tuple[MessageReference, BpmnEventReference | None, TypedValue | None]],
                             data: dict[str, Any], *,
                             correlation: str | None = None) -> None:
    """Stage emissions only after every route, payload and correlation has been checked."""
    raw_participant = run.launch_snapshot.get("bpmn_participant")
    participant = ParticipantReference.model_validate(raw_participant) if raw_participant is not None else None
    sources = snapshot_sources(run.launch_snapshot.get("definition", {}))
    routed: list[tuple[int, MessageRoute, TypedValue | None]] = []
    for emission, (reference, operation, payload) in enumerate(payloads):
        routes = message_routes(frozen_xml(run), source_node, reference, sources=sources, source_pool=participant, end_operation=operation)
        if not routes:
            raise ValueError(f"{source_node}: no supported BPMN Message Flow is connected")
        routed.extend((emission, route, payload) for route in routes)
    if correlation is None and any(route.parallel_gateway is not None and not route.correlation_keys for _, route, _ in routed):
        raise ValueError(f"{source_node}: a parallel Event-Based Gateway requires Message correlation")
    dispatches: list[ProcessMessageDispatch] = []
    staged_flows: set[str] = set()
    remembered = _stored_keys(run)
    plain_data: dict[str, Any] | None = None
    for emission, route, payload in routed:
        values = _message_keys(route, payload)
        for key in route.correlation_keys:
            if key.id not in values:
                continue
            if any(field.sender_data_path is not None for field in key.fields):
                if plain_data is None:
                    typed = run.launch_snapshot["definition"]["graph"].get("schema_version") == "galaris.bpmn/v2"
                    plain_data = {name: unwrap(entry) for name, entry in data.items()} if typed else data
                expected = [correlate_context(field.sender_data_path, plain_data, field.structure)
                    for field in key.fields if field.sender_data_path is not None]
                matches = expected == values[key.id]
            else:
                encoded = _encoded_key(values[key.id])
                matches = remembered.setdefault(_participant_key(route, key.id, sending=True), encoded) == encoded
            if not matches:
                raise ValueError(f"{route.flow}: BPMN Message conflicts with initialized CorrelationKey {key.id}")
        flow_key = json.dumps([route.definition_namespace, route.flow]) if route.source_namespace is not None else route.flow
        if flow_key in staged_flows:
            # Each result can send over the same flow while retaining a separate delivery receipt.
            flow_key = json.dumps([route.definition_namespace, route.flow, emission])
        staged_flows.add(flow_key)
        dispatches.append(ProcessMessageDispatch(source_occurrence_id=source.id, flow_key=flow_key,
            route=route.model_dump(mode="json"), correlation=None if route.parallel_gateway and route.correlation_keys else correlation,
            payload=payload.model_dump(mode="json") if payload is not None else None))
    get_db().add_all(dispatches)
    _remember_key(run, remembered)


async def _receiving_runs(sender: ProcessRun, route: MessageRoute, signal: ProcessSignal,
                          keys: CorrelationValues, at: datetime) -> list[UUID] | None:
    from .process_service import TERMINAL_STATUSES

    db = get_db()
    source = await db.get(ProcessDefinition, sender.process_id)
    if source is None or source.owner_user_id is None and source.agent_id is None:
        return []
    expected = {"message_ref": route.message_ref.model_dump(mode="json"), "correlation": signal.correlation}
    if not route.waiting_targets:
        expected["node_key"] = route.target_node
    query = select(ProcessRun).join(ProcessDefinition, ProcessRun.process_id == ProcessDefinition.id).where(
            ProcessRun.id != sender.id, ProcessRun.engine_code == "galaris",
            ProcessRun.launcher_agent_id == sender.launcher_agent_id,
            ProcessRun.requester_user_id.is_not_distinct_from(sender.requester_user_id),
            ProcessDefinition.owner_user_id.is_not_distinct_from(source.owner_user_id),
            ProcessDefinition.agent_id.is_not_distinct_from(source.agent_id))
    participant = route.target_pool.model_dump(mode="json") if route.target_pool is not None else None
    if route.target_requires_participant and participant is not None:
        query = query.where(ProcessRun.launch_snapshot["bpmn_participant"].contains(participant))
    if route.start_conversation is not None:
        query = query.where(ProcessRun.status.not_in(TERMINAL_STATUSES), _conversation_filter(route))
    elif route.parallel_gateway is not None:
        query = query.where(ProcessRun.status.not_in(TERMINAL_STATUSES),
            ProcessRun.launch_snapshot["start_parallel_gateway"].astext == route.parallel_gateway)
        if route.correlation_keys:
            query = query.where(ProcessRun.launch_snapshot["start_message_route"].astext.is_not(None))
        else:
            query = query.where(ProcessRun.launch_snapshot["start_message"]["correlation"].astext == signal.correlation)
    else:
        scoped_wait = ProcessRun.engine_metadata["native"]["scope_messages"].contains([{"wait": expected}])
        ordinary_wait = select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == ProcessRun.id, ProcessNodeRun.status == "waiting",
            ProcessNodeRun.context["pending_waits"].contains([expected]),
            ProcessNodeRun.context["wake_receipt"].astext.is_(None)).exists()
        wait = or_(scoped_wait, ordinary_wait) if route.waiting_targets else scoped_wait if route.scope_message else ordinary_wait
        query = query.where(ProcessRun.status.in_(("waiting", "running")), wait)
    recipient: UUID | None = None
    ambiguous = False
    best_rank = -1
    scanned = 0
    if not route.correlation_keys:
        query = query.limit(100)
    candidates = await db.stream_scalars(query.order_by(ProcessRun.id).execution_options(yield_per=32, populate_existing=True))
    group_keys = (_encoded_target_keys(route, keys)
        if route.parallel_gateway is not None or route.start_conversation is not None else {})
    try:
        async for candidate in candidates:
            scanned += 1
            if (selected_pool := candidate.launch_snapshot.get("bpmn_participant")) is not None and selected_pool != participant:
                continue
            sources = snapshot_sources(candidate.launch_snapshot.get("definition", {}))
            if group_keys:
                remembered = _stored_keys(candidate)
                agreements = _start_group_key_matches(route, remembered, group_keys)
                if not any(agreements):
                    continue
                if not matches_message_route(frozen_xml(candidate), route, sources=sources):
                    if route.start_conversation is not None:
                        return None
                    continue
                if not all(_key_agreements(remembered, group_keys)):
                    return None
                rank = 1
            else:
                rank = _receive_rank(candidate, route, keys)
                if rank is None or rank < best_rank or not matches_message_route(frozen_xml(candidate), route, sources=sources):
                    continue
            if rank < best_rank:
                continue
            wait_count = 1
            if route.waiting_targets:
                ordinary, scoped = await matching_signal_waits(candidate, signal, at=at, node_keys=route.waiting_targets)
                wait_count = len(ordinary) + len(scoped)
                if wait_count == 0:
                    continue
            if rank > best_rank:
                best_rank = rank
                recipient = None
            ambiguous = wait_count > 1 or recipient is not None
            recipient = candidate.id
            if ambiguous and (rank == 1 or not route.correlation_keys):
                break
    finally:
        await candidates.close()
    if ambiguous or not route.correlation_keys and scanned == 100:
        return None
    return [recipient] if recipient is not None else []


def matches_message_route(xml: str | None, route: MessageRoute, *,
                          starting: bool = False, sources: BpmnSources | None = None) -> bool:
    if not xml:
        return False
    try:
        routes = message_routes(xml, route.source_node, route.message_ref, receiving=True, starting=starting, sources=sources,
            source_namespace=route.source_namespace or route.definition_namespace, source_pool=route.source_pool,
            collaboration_scope=(route.definition_namespace, route.collaboration), end_operation=route.source_operation_ref)
        for candidate in routes:
            if route.source_pool is None and route.target_pool is None and not candidate.target_requires_participant:
                candidate = candidate.model_copy(update={"source_pool": None, "target_pool": None})
            if route.start_conversation is None and candidate.start_conversation is not None:
                candidate = candidate.model_copy(update={"start_conversation": None, "start_conversation_keys": []})
            if candidate == route:
                return True
        return False
    except ValueError:
        return False


async def _start_receiving_process(sender: ProcessRun, route: MessageRoute, dispatch: ProcessMessageDispatch,
                                   signal: ProcessSignal) -> bool:
    from .process_service import admit_process

    db = get_db()
    source = await db.get(ProcessDefinition, sender.process_id)
    if source is None or source.owner_user_id is None and source.agent_id is None:
        return False
    if route.target_requires_participant and route.target_pool is None:
        return False
    sources_column = ProcessDefinitionRevision.current_sources()
    query = select(ProcessDefinition.id, ProcessDefinition.bpmn_xml, sources_column).where(
            ProcessDefinition.archived.is_(False),
            ProcessDefinition.code.is_not(None), ProcessDefinition.owner_user_id.is_not_distinct_from(source.owner_user_id),
            ProcessDefinition.agent_id.is_not_distinct_from(source.agent_id),
            ProcessDefinition.bpmn_xml.contains(route.target_namespace or route.definition_namespace, autoescape=True),
            ProcessDefinition.bpmn_xml.contains(route.target_node, autoescape=True))
    if not route.target_requires_participant:
        query = query.where(ProcessDefinition.id != source.id)
    rows = list(await db.execute(query.order_by(ProcessDefinition.id).limit(100)))
    if len(rows) == 100:
        return False
    candidates = [identity for identity, xml, sources in rows if matches_message_route(xml, route, starting=True, sources=sources)]
    if len(candidates) != 1:
        return False
    definitions = {definition.id: (definition, sources) for definition, sources in await db.execute(select(ProcessDefinition, sources_column)
        .options(undefer(ProcessDefinition.bpmn_xml)).where(ProcessDefinition.id.in_({source.id, candidates[0]}))
        .order_by(ProcessDefinition.id).with_for_update(read=True).execution_options(populate_existing=True))}
    source, _ = definitions.get(sender.process_id, (None, None))
    target, sources = definitions.get(candidates[0], (None, None))
    if (source is None or target is None or target.code is None or target.archived
        or (source.owner_user_id, source.agent_id) in {(None, None)}
        or (source.owner_user_id, source.agent_id) != (target.owner_user_id, target.agent_id)
        or not matches_message_route(target.bpmn_xml, route, starting=True, sources=sources)):
        return False
    await admit_process(agent_id=sender.launcher_agent_id, workflow_id=target.code, input_data={},
        requester_user_id=sender.requester_user_id, start_event_id=route.target_node, start_message=signal,
        bpmn_participant=route.target_pool if route.target_requires_participant else None,
        message_dispatch=dispatch, start_message_route=route if route.correlation_keys else None)
    return dispatch.delivered_at is not None


async def _deliver(dispatch: ProcessMessageDispatch, at: datetime) -> bool:
    db = get_db()
    sender = await db.scalar(select(ProcessRun).join(ProcessNodeRun, ProcessNodeRun.run_id == ProcessRun.id)
        .where(ProcessNodeRun.id == dispatch.source_occurrence_id))
    if sender is None:
        return False
    route = MessageRoute.model_validate(dispatch.route)
    signal = ProcessSignal(event_id=dispatch.id, message_ref=route.message_ref, correlation=dispatch.correlation,
        payload=TypedValue.model_validate(dispatch.payload) if dispatch.payload is not None else None)
    keys = _message_keys(route, signal.payload)
    grouped = route.parallel_gateway is not None or route.start_conversation is not None
    if route.instantiates and not grouped:
        return await _start_receiving_process(sender, route, dispatch, signal)
    if grouped:
        if route.correlation_keys:
            await _lock_message_start_group(route, sender.launcher_agent_id, sender.requester_user_id)
        elif signal.correlation is None:
            return False
    candidates = await _receiving_runs(sender, route, signal, keys, at)
    if candidates == [] and grouped:
        return await _start_receiving_process(sender, route, dispatch, signal)
    if candidates is None or len(candidates) != 1:
        return False
    target = await db.scalar(select(ProcessRun).where(ProcessRun.id == candidates[0])
        .with_for_update().execution_options(populate_existing=True))
    if target is None:
        return False
    remembered = _stored_keys(target)
    if grouped and route.correlation_keys:
        incoming = _encoded_target_keys(route, keys)
        if not any(_start_group_key_matches(route, remembered, incoming)) or not all(_key_agreements(remembered, incoming)):
            return False
    elif _receive_rank(target, route, keys) is None:
        return False
    owners = {row.id: (row.owner_user_id, row.agent_id) for row in (await db.execute(
        select(ProcessDefinition.id, ProcessDefinition.owner_user_id, ProcessDefinition.agent_id)
        .where(ProcessDefinition.id.in_({sender.process_id, target.process_id}))
        .order_by(ProcessDefinition.id).with_for_update(read=True))).all()}
    source_owner = owners.get(sender.process_id)
    if source_owner in {None, (None, None)} or source_owner != owners.get(target.process_id):
        return False
    try:
        if route.start_conversation is not None:
            from .native_engine import NativeProcessEngine

            occurrence = await NativeProcessEngine.accept_conversation_start(target, signal, route)
            if occurrence is not None:
                await db.flush()
        else:
            receipt = await accept_signal(target, signal, node_key=None if route.waiting_targets else route.target_node,
                node_keys=route.waiting_targets or None,
                message_route=dispatch.route if route.parallel_gateway and route.correlation_keys else None)
            occurrence = UUID(receipt["occurrence_id"])
    except ValueError:
        return False
    for key in route.correlation_keys:
        if key.id in keys and (grouped or not any(field.data_path is not None for field in key.fields)):
            remembered[_participant_key(route, key.id)] = _encoded_key(keys[key.id])
    _remember_key(target, remembered)
    dispatch.target_occurrence_id = occurrence
    if grouped:
        dispatch.target_run_id = target.id
    dispatch.delivered_at = at
    return True


async def deliver_process_messages(*, batch_size: int = 16) -> int:
    """Claim and settle each delivery atomically, or defer until its wait exists."""
    db = get_db()
    delivered = 0
    for _ in range(max(1, min(batch_size, 100))):
        at = datetime.now(timezone.utc)
        dispatch = await db.scalar(select(ProcessMessageDispatch)
            .where(ProcessMessageDispatch.delivered_at.is_(None), ProcessMessageDispatch.available_at <= at)
            .order_by(ProcessMessageDispatch.available_at, ProcessMessageDispatch.id).limit(1).with_for_update(skip_locked=True))
        if dispatch is None:
            await db.commit()
            break
        identity = dispatch.id
        try:
            accepted = await _deliver(dispatch, at)
        except (LookupError, PermissionError, ValueError):
            await db.rollback()
            dispatch = await db.scalar(select(ProcessMessageDispatch).where(ProcessMessageDispatch.id == identity,
                ProcessMessageDispatch.delivered_at.is_(None)).with_for_update(skip_locked=True))
            if dispatch is None:
                await db.commit()
                continue
            accepted = False
        if accepted:
            delivered += 1
        else:
            dispatch.attempts = min(dispatch.attempts + 1, 7)
            dispatch.available_at = at + timedelta(seconds=min(120, 2 ** dispatch.attempts))
        await db.commit()
    return delivered
