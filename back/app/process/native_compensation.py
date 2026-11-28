"""Order compensation from the persisted dependencies of forward execution."""

from copy import deepcopy
from graphlib import CycleError, TopologicalSorter
from uuid import UUID, uuid4, uuid5

from sqlalchemy import or_, select

from core.database import get_db

from .bpmn import Workflow
from .engine import ProcessEngineError
from .models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun, ProcessRunEvent, ProcessStartJob


async def completed_compensable_calls(occurrence: ProcessNodeRun) -> list[tuple[UUID, str]]:
    rows = await get_db().scalars(select(ProcessRun)
        .join(ProcessNodeAttempt, ProcessRun.caller_node_attempt_id == ProcessNodeAttempt.id)
        .join(ProcessNodeRun, ProcessNodeAttempt.node_run_id == ProcessNodeRun.id)
        .where(ProcessRun.parent_run_id == occurrence.run_id, ProcessRun.engine_code == "galaris", ProcessRun.status == "success",
            ProcessNodeAttempt.child_run_id == ProcessRun.id, ProcessNodeAttempt.status == "completed",
            ProcessNodeRun.run_id == occurrence.run_id, ProcessNodeRun.status == "success",
            or_(ProcessNodeRun.id == occurrence.id,
                (ProcessNodeRun.context["return_node"].astext == str(occurrence.id))
                & ProcessNodeRun.context.has_key("multi_instance_child")))
        .order_by(ProcessNodeRun.finished_at.desc(), ProcessNodeRun.admission_order.desc()))
    children: list[tuple[UUID, str]] = []
    for child in rows:
        graph = Workflow.model_validate(child.launch_snapshot["definition"]["graph"])
        if (handler := graph.compensation_subprocess) is not None:
            children.append((child.id, handler.id))
    return children


async def queue_called_compensation(parent: ProcessRun, occurrence: ProcessNodeRun, source: ProcessRun,
                                    graph: Workflow, expected_handler: str) -> ProcessNodeAttempt:
    """Persist the compensation child, its attempt and its start job atomically."""
    from .native_actors import validate_execution_access

    handler = graph.compensation_subprocess
    if source.status != "success" or handler is None or handler.id != expected_handler:
        raise ProcessEngineError("invalid_called_compensation", "The completed call has no matching compensation handler")
    await validate_execution_access(source, graph)
    db = get_db()
    data = deepcopy(source.data)
    snapshot = {key: deepcopy(source.launch_snapshot[key]) for key in
        ("version", "workflow_id", "process_label", "service_code", "definition", "participant_agents", "called_process", "bpmn_input_set")
        if key in source.launch_snapshot}
    snapshot.update(input=data, files=[],
        compensation_source=str(source.id), compensation_handler=handler.id)
    attempt = ProcessNodeAttempt(id=uuid5(occurrence.id, "called-compensation-attempt"), node_run_id=occurrence.id,
        number=1, status="accepted", input={})
    db.add(attempt)
    await db.flush()
    child = ProcessRun(id=uuid5(occurrence.id, "called-compensation-run"), process_id=source.process_id,
        launcher_agent_id=source.launcher_agent_id, requester_user_id=source.requester_user_id,
        parent_run_id=parent.id, root_run_id=parent.root_run_id or parent.id, caller_node_attempt_id=attempt.id,
        launch_snapshot=snapshot, engine_code=source.engine_code, correlation_id=f"proc-{uuid4().hex}",
        callback_token=uuid4().hex, status="queued", input=data,
        execution_state={key: deepcopy(source.execution_state[key])
            for key in ("bpmn_correlation",) if key in source.execution_state})
    db.add(child)
    await db.flush()
    attempt.child_run_id = child.id
    db.add_all([ProcessStartJob(run_id=child.id),
        ProcessRunEvent(run_id=child.id, event_type="run.created", source="native",
            payload={"workflow_id": snapshot["workflow_id"]}),
        ProcessRunEvent(run_id=child.id, event_type="run.compensation.created", source="native",
            payload={"source_run": str(source.id), "handler": handler.id}),
        ProcessRunEvent(run_id=child.id, event_type="engine.start.requested", source="native", payload={"service_code": source.engine_code})])
    return attempt


def reverse_completion_order(originals: list[str]) -> list[tuple[str, list[str]]]:
    return [(original, originals[index - 1:index] if index else [])
        for index, original in enumerate(originals)]


async def compensation_schedule(run_id: UUID, originals: list[str], *, trace: bool) -> list[tuple[str, list[str]]]:
    if not trace or len(originals) < 2:
        return reverse_completion_order(originals)

    context = ProcessNodeRun.context
    rows = (await get_db().execute(select(ProcessNodeRun.id, context["token_predecessors"], context["data_predecessors"],
        context["return_node"].astext, context["ancestors"]).where(ProcessNodeRun.run_id == run_id))).tuples()
    predecessors: dict[str, list[str]] = {}
    data_sources: dict[str, list[str]] = {}
    scope_owner: dict[str, str | None] = {}
    ancestry: dict[str, list[str]] = {}
    for identity, parents, sources, owner, ancestors in rows:
        if parents is None:
            # An execution started before token provenance was available keeps its existing order.
            return reverse_completion_order(originals)
        occurrence = str(identity)
        predecessors[occurrence] = parents
        scope_owner[occurrence] = owner
        ancestry[occurrence] = ancestors or []
        if sources:
            data_sources[occurrence] = sources

    for reader, sources in data_sources.items():
        predecessors[reader].extend(sources)
        for writer in sources:
            # A subprocess consumes data read by its contents when the writer is outside its scope.
            inside = {writer, *ancestry[writer]}
            owner = scope_owner[reader]
            while owner is not None and owner not in inside:
                predecessors[owner].append(writer)
                owner = scope_owner[owner]

    wait_for: dict[str, list[str]] = {original: [] for original in originals}
    for original in originals:
        pending = predecessors[original].copy()
        seen = {original}
        while pending:
            parent = pending.pop()
            if parent in seen:
                continue
            seen.add(parent)
            if parent in wait_for:
                # Transitive requirements pass through that activity's own compensation.
                wait_for[parent].append(original)
            else:
                pending.extend(predecessors[parent])
    try:
        return [(original, wait_for[original]) for original in TopologicalSorter(wait_for).static_order()]
    except CycleError as error:
        raise ProcessEngineError("compensation_dependency_cycle",
            "The completed activities have mutually dependent compensation handlers") from error
