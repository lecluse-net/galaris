"""Broadcast BPMN Signals to the waits and starts subscribed when the event fires."""

from datetime import datetime, timezone
from uuid import UUID

from sqlalchemy import or_, select, tuple_

from core.database import get_db

from .bpmn import compile_bpmn, process_is_executable
from .bpmn_event_data import matches_payload
from .models import BpmnSources, ProcessDefinition, ProcessDefinitionRevision, ProcessNodeRun, ProcessRun, ProcessSignalDelivery, ProcessSignalStartDelivery
from .values import TypedValue
from .wait_events import ProcessSignal, SignalReference, accept_signal, pending_waits, scope_messages, winning_timer_due


def _signal_start_keys(xml: str | None, reference: SignalReference, payload: TypedValue | None,
                       sources: BpmnSources | None) -> list[str]:
    if not xml:
        return []
    try:
        if not process_is_executable(xml):
            return []
        graph = compile_bpmn(xml, sources=sources)
    except ValueError:
        return []
    entries: list[str] = []
    selected_gateways: set[str] = set()
    for entry in graph.signal_starts(reference):
        gateway_flow = graph.instantiating_gateway_flow(entry)
        if gateway_flow is not None:
            if gateway_flow.source in selected_gateways:
                continue
            if entry.signal_data is not None and not matches_payload(payload, entry.signal_data):
                continue
            # A broadcast can match several catches of the same exclusive gateway.
            selected_gateways.add(gateway_flow.source)
        entries.append(entry.id)
    return entries


async def enqueue_signal(run: ProcessRun, occurrence: ProcessNodeRun, reference: SignalReference,
                         emitted_at: datetime, payload: TypedValue | None = None, *, emission_index: int = 0) -> None:
    db = get_db()
    owner = await db.get(ProcessDefinition, run.process_id)
    if owner is None or owner.owner_user_id is None and owner.agent_id is None:
        return
    address = reference.model_dump(mode="json")
    probe = ProcessSignal(event_id=occurrence.id, signal_ref=reference, payload=payload)
    value = payload.model_dump(mode="json") if payload is not None else None
    eligible = select(ProcessRun.id).join(ProcessDefinition, ProcessDefinition.id == ProcessRun.process_id).where(
        ProcessRun.engine_code == "galaris", ProcessRun.status.in_(("running", "waiting")),
        ProcessRun.launcher_agent_id == run.launcher_agent_id,
        ProcessRun.requester_user_id.is_not_distinct_from(run.requester_user_id),
        ProcessDefinition.owner_user_id.is_not_distinct_from(owner.owner_user_id),
        ProcessDefinition.agent_id.is_not_distinct_from(owner.agent_id))
    query = select(ProcessNodeRun).where(ProcessNodeRun.run_id.in_(eligible),
        ProcessNodeRun.status == "waiting", ProcessNodeRun.started_at <= emitted_at,
        ProcessNodeRun.context["wake_receipt"].astext.is_(None),
        ProcessNodeRun.context["pending_waits"].contains([{"signal_ref": address}]),
    )
    for receiver in await db.scalars(query.execution_options(populate_existing=True)):
        waits = pending_waits(receiver)
        if winning_timer_due(waits, emitted_at):
            continue
        candidate = next((wait for wait in waits if wait.matches(probe)), None)
        if candidate is not None:
            db.add(ProcessSignalDelivery(source_occurrence_id=occurrence.id, emission_index=emission_index, target_occurrence_id=receiver.id,
                target_node_key=candidate.node_key, reference=address, payload=value, emitted_at=emitted_at))
    scoped = select(ProcessRun).where(ProcessRun.id.in_(eligible),
        ProcessRun.engine_metadata["native"]["scope_messages"].contains([{"wait": {"signal_ref": address}}]))
    for receiver in await db.scalars(scoped.execution_options(populate_existing=True)):
        for subscription in scope_messages(receiver):
            if subscription.wait.matches(probe) and subscription.armed_at is not None and subscription.armed_at <= emitted_at:
                db.add(ProcessSignalDelivery(source_occurrence_id=occurrence.id, emission_index=emission_index, target_occurrence_id=subscription.anchor,
                    target_node_key=subscription.wait.node_key, target_scope_key=subscription.scope,
                    reference=address, payload=value, emitted_at=emitted_at))
    sources = ProcessDefinitionRevision.current_sources()
    definitions = await db.execute(select(ProcessDefinition.id, ProcessDefinition.bpmn_xml, sources.label("sources")).where(
        ProcessDefinition.archived.is_(False), ProcessDefinition.code.is_not(None),
        ProcessDefinition.owner_user_id.is_not_distinct_from(owner.owner_user_id),
        ProcessDefinition.agent_id.is_not_distinct_from(owner.agent_id),
        or_(ProcessDefinition.bpmn_xml.contains("signalEventDefinition", autoescape=True),
            sources.is_not(None) & ProcessDefinition.bpmn_xml.contains("eventDefinitionRef", autoescape=True)),
        ProcessDefinition.bpmn_xml.contains("isExecutable", autoescape=True)))
    for definition in definitions:
        identity, xml, imported = definition
        for key in _signal_start_keys(xml, reference, payload, imported):
            db.add(ProcessSignalStartDelivery(source_occurrence_id=occurrence.id, emission_index=emission_index, target_process_id=identity,
                target_node_key=key, reference=address, payload=value, emitted_at=emitted_at))


async def has_signal_before(occurrence: UUID, deadline: datetime) -> bool:
    return await get_db().scalar(select(ProcessSignalDelivery.id).where(
        ProcessSignalDelivery.target_occurrence_id == occurrence, ProcessSignalDelivery.target_scope_key.is_(None),
        ProcessSignalDelivery.settled_at.is_(None),
        ProcessSignalDelivery.emitted_at < deadline).limit(1)) is not None


def enqueue_completion_signal(run: ProcessRun, occurrence: ProcessNodeRun, activity: UUID,
                              emitted_at: datetime, payload: TypedValue) -> None:
    """Deliver the implicit Signal to the boundary of the emitting activity occurrence."""
    db = get_db()
    probe = ProcessSignal(event_id=occurrence.id, completion_activity=activity, payload=payload)
    for subscription in scope_messages(run):
        if (subscription.anchor == activity and subscription.scope == str(activity)
                and subscription.armed_at is not None and subscription.armed_at <= emitted_at
                and subscription.wait.matches(probe)):
            db.add(ProcessSignalDelivery(source_occurrence_id=occurrence.id, emission_index=0, target_occurrence_id=activity,
                target_node_key=subscription.wait.node_key, target_scope_key=subscription.scope,
                reference={"completion_activity": str(activity)}, payload=payload.model_dump(mode="json"), emitted_at=emitted_at))


async def has_pending_scope_signal(run: ProcessRun, scopes: set[str], *, before: datetime | None = None,
                                   interrupting_only: bool = False) -> bool:
    armed = [(item.scope, item.anchor, item.wait.node_key) for item in scope_messages(run)
        if item.scope in scopes and (item.wait.signal_ref is not None or item.wait.completion_activity is not None)
        and (item.interrupting and not item.parallel_multiple or not interrupting_only)]
    if not armed:
        return False
    query = select(ProcessSignalDelivery.id).where(ProcessSignalDelivery.settled_at.is_(None),
        tuple_(ProcessSignalDelivery.target_scope_key, ProcessSignalDelivery.target_occurrence_id,
            ProcessSignalDelivery.target_node_key).in_(armed))
    if before is not None:
        query = query.where(ProcessSignalDelivery.emitted_at < before)
    return await get_db().scalar(query.limit(1)) is not None


async def _accept_delivery(delivery: ProcessSignalDelivery, target: ProcessRun) -> bool:
    db = get_db()
    source = (await db.execute(select(ProcessRun.id, ProcessRun.process_id, ProcessRun.launcher_agent_id, ProcessRun.requester_user_id)
        .join(ProcessNodeRun, ProcessNodeRun.run_id == ProcessRun.id)
        .where(ProcessNodeRun.id == delivery.source_occurrence_id))).one_or_none()
    if (source is None or source.launcher_agent_id != target.launcher_agent_id
            or source.requester_user_id != target.requester_user_id):
        return False
    owners = {row.id: (row.owner_user_id, row.agent_id) for row in (await db.execute(
        select(ProcessDefinition.id, ProcessDefinition.owner_user_id, ProcessDefinition.agent_id)
        .where(ProcessDefinition.id.in_({source.process_id, target.process_id}))
        .order_by(ProcessDefinition.id).with_for_update(read=True))).all()}
    owner = owners.get(source.process_id)
    if owner in (None, (None, None)) or owner != owners.get(target.process_id):
        return False
    payload = TypedValue.model_validate(delivery.payload) if delivery.payload is not None else None
    if (activity := delivery.reference.get("completion_activity")) is not None:
        if source.id != target.id or activity != str(delivery.target_occurrence_id) or activity != delivery.target_scope_key:
            return False
        signal = ProcessSignal(event_id=delivery.id, completion_activity=delivery.target_occurrence_id, payload=payload)
    else:
        signal = ProcessSignal(event_id=delivery.id, signal_ref=SignalReference.model_validate(delivery.reference), payload=payload)
    try:
        await accept_signal(target, signal, node_key=delivery.target_node_key,
            occurrence_id=delivery.target_occurrence_id, emitted_at=delivery.emitted_at, scope_key=delivery.target_scope_key)
    except ValueError:
        return False
    return True


async def deliver_process_signals(*, batch_size: int = 16) -> int:
    db = get_db()
    accepted = 0
    for _ in range(max(1, min(batch_size, 100))):
        delivery = await db.scalar(select(ProcessSignalDelivery).where(ProcessSignalDelivery.settled_at.is_(None))
            .order_by(ProcessSignalDelivery.emitted_at, ProcessSignalDelivery.emission_index, ProcessSignalDelivery.id)
            .limit(1).with_for_update(skip_locked=True))
        if delivery is None:
            await db.commit()
            break
        target = await db.scalar(select(ProcessRun).join(ProcessNodeRun, ProcessNodeRun.run_id == ProcessRun.id)
            .where(ProcessNodeRun.id == delivery.target_occurrence_id)
            .with_for_update(of=ProcessRun).execution_options(populate_existing=True))
        first = await db.scalar(select(ProcessSignalDelivery.id).where(
            ProcessSignalDelivery.settled_at.is_(None), ProcessSignalDelivery.target_occurrence_id == delivery.target_occurrence_id)
            .order_by(ProcessSignalDelivery.emitted_at, ProcessSignalDelivery.emission_index, ProcessSignalDelivery.id).limit(1))
        if first != delivery.id:
            # Another worker has already claimed a preceding emission for this wait.
            await db.commit()
            break
        received = target is not None and await _accept_delivery(delivery, target)
        delivery.accepted = received
        delivery.settled_at = datetime.now(timezone.utc)
        accepted += int(received)
        await db.commit()
    return accepted


async def _start_delivery(delivery: ProcessSignalStartDelivery) -> UUID | None:
    from .process_service import admit_process

    db = get_db()
    sender = await db.scalar(select(ProcessRun).join(ProcessNodeRun, ProcessNodeRun.run_id == ProcessRun.id)
        .where(ProcessNodeRun.id == delivery.source_occurrence_id))
    if sender is None:
        return None
    definitions = {definition.id: definition for definition in await db.scalars(select(ProcessDefinition)
        .where(ProcessDefinition.id.in_({sender.process_id, delivery.target_process_id}))
        .order_by(ProcessDefinition.id).with_for_update(read=True).execution_options(populate_existing=True))}
    source = definitions.get(sender.process_id)
    target = definitions.get(delivery.target_process_id)
    if (source is None or target is None or target.archived or target.code is None
            or (source.owner_user_id, source.agent_id) in {(None, None)}
            or (source.owner_user_id, source.agent_id) != (target.owner_user_id, target.agent_id)):
        return None
    reference = SignalReference.model_validate(delivery.reference)
    result = await admit_process(agent_id=sender.launcher_agent_id, workflow_id=target.code, input_data={},
        requester_user_id=sender.requester_user_id, start_event_id=delivery.target_node_key,
        start_signal=ProcessSignal(event_id=delivery.id, signal_ref=reference,
            payload=TypedValue.model_validate(delivery.payload) if delivery.payload is not None else None), signal_delivery=delivery)
    return result.run_id if result is not None else None


async def deliver_process_signal_starts(*, batch_size: int = 16) -> int:
    db = get_db()
    accepted = 0
    for _ in range(max(1, min(batch_size, 100))):
        delivery = await db.scalar(select(ProcessSignalStartDelivery).where(ProcessSignalStartDelivery.settled_at.is_(None))
            .order_by(ProcessSignalStartDelivery.emitted_at, ProcessSignalStartDelivery.emission_index, ProcessSignalStartDelivery.id)
            .limit(1).with_for_update(skip_locked=True))
        if delivery is None:
            await db.commit()
            break
        identity = delivery.id
        try:
            target = await _start_delivery(delivery)
        except (LookupError, PermissionError, ValueError):
            await db.rollback()
            delivery = await db.scalar(select(ProcessSignalStartDelivery).where(ProcessSignalStartDelivery.id == identity,
                ProcessSignalStartDelivery.settled_at.is_(None)).with_for_update(skip_locked=True))
            if delivery is None:
                await db.commit()
                continue
            target = None
        accepted += int(target is not None or delivery.settled_at is not None)
        if delivery.settled_at is None:
            delivery.target_run_id = target
            delivery.settled_at = datetime.now(timezone.utc)
            await db.commit()
    return accepted
