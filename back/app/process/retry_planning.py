"""Find a safe continuation boundary in a failed native run."""

from typing import Any
from uuid import UUID

from pydantic import BaseModel
from sqlalchemy import select

from core.database import get_db

from .bpmn import ACTIVITY_KINDS, Node, Workflow
from .models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from .native_access import ProcessActor


class RetryCheckpoint(BaseModel):
    source_run: UUID
    node_key: str
    revision: int
    data: dict[str, Any]
    results: dict[str, Any]


def linear_path(graph: Workflow) -> list[Node]:
    if not graph.typed or graph.io_specification is not None:
        return []
    if any(node.body is not None or node.multi_instance is not None or node.standard_loop is not None
            or node.start_event is not None or node.end_event is not None or node.instantiate or node.global_task is not None
            or node.sends_event_data or node.kind not in {"start", "end", "event_none", *ACTIVITY_KINDS} for node in graph.nodes):
        return []
    starts = [node for node in graph.nodes if node.kind == "start"]
    if len(starts) != 1 or any(flow.condition is not None or flow.compensation_association or flow.loop_return is not None for flow in graph.flows):
        return []
    path = starts.copy()
    visited = {path[0].id}
    while outgoing := graph.outgoing(path[-1].id):
        if len(outgoing) != 1 or outgoing[0].target in visited:
            return []
        path.append(graph.node(outgoing[0].target))
        visited.add(path[-1].id)
    return path if len(path) == len(graph.nodes) and path[-1].kind == "end" else []


async def retry_plan(run: ProcessRun, actor: ProcessActor) -> tuple[list[str], RetryCheckpoint | None]:
    """Use completed occurrences as evidence and admit only unambiguous checkpoints."""
    if run.engine_code != "galaris" or run.status not in {"error", "cancelled"}:
        return [], None
    snapshot = run.launch_snapshot
    definition = snapshot.get("definition", {})
    if not definition.get("graph"):
        return [], None
    previous = Workflow.model_validate(definition["graph"])
    names: dict[str, str] = {}
    scopes = [previous]
    while scopes:
        for node in scopes.pop().nodes:
            if node.kind in {*ACTIVITY_KINDS, "send_task", "message_throw", "signal_throw", "multiple_throw"}:
                names[node.id] = node.title or node.id
            if node.body is not None:
                scopes.append(node.body)
    db = get_db()
    completed = list(await db.scalars(select(ProcessNodeRun.node_key).where(
        ProcessNodeRun.run_id == run.id, ProcessNodeRun.status == "success", ProcessNodeRun.node_key.in_(names))
        .distinct().order_by(ProcessNodeRun.node_key).limit(20))) if names else []
    repeated = [names[key] for key in completed]
    if (run.status != "error" or run.parent_run_id is not None or run.work_id is not None
            or run.error_code == "effect_outcome_unknown" or snapshot.get("files")
            or any(snapshot.get(key) for key in ("bpmn_participant", "start_message", "start_signal", "parallel_start_receipts",
                "called_process", "compensation_source"))):
        return repeated, None
    path = linear_path(previous)
    if not path or len(path) > 500:
        return repeated, None
    occurrences = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id)
        .order_by(ProcessNodeRun.admission_order).limit(len(path) + 1)))
    if not occurrences or len(occurrences) >= len(path) or [row.node_key for row in occurrences] != [node.id for node in path[:len(occurrences)]]:
        return repeated, None
    failed = occurrences[-1]
    failed_index = len(occurrences) - 1
    failed_node = path[failed_index]
    if (failed.status != "error" or not failed.context.get("values")
            or any(row.status != "success" for row in occurrences[:-1])):
        return repeated, None
    if failed_node.kind != "code":
        if not (failed_node.tool_activity or failed_node.kind == "rest"):
            return repeated, None
        # The Service facade's rejected outcome and RestRequestRejected are
        # explicit receipts. A returned HTTP error or an unacknowledged send is not evidence.
        attempts = list(await db.scalars(select(ProcessNodeAttempt).where(
            ProcessNodeAttempt.node_run_id == failed.id).limit(2)))
        if len(attempts) != 1 or attempts[0].status != "failed" or (attempts[0].receipt or {}).get("status") != "rejected":
            return repeated, None
    from .run_data import run_files
    if await run_files(run.id):
        return repeated, None
    effects = [row.id for row, node in zip(occurrences[:-1], path, strict=False) if node.kind in ACTIVITY_KINDS]
    receipts = set(await db.scalars(select(ProcessNodeAttempt.node_run_id).where(
        ProcessNodeAttempt.node_run_id.in_(effects), ProcessNodeAttempt.status == "completed", ProcessNodeAttempt.receipt.is_not(None)))) if effects else set[UUID]()
    if set(effects) - receipts:
        return repeated, None

    from .native_definitions import compile_saved
    try:
        record, current, executable = await compile_saved(str(snapshot["workflow_id"]), actor)
    except (LookupError, ValueError, PermissionError):
        return repeated, None
    replacement = linear_path(current)
    if (record.archived or executable is False or previous.variables != current.variables or len(replacement) <= failed_index
            or (replacement[failed_index].id, replacement[failed_index].kind) != (failed.node_key, failed_node.kind)):
        return repeated, None
    layout = {"x", "y", "diagram_width", "diagram_height"}
    if [node.model_dump(exclude=layout) for node in path[:failed_index]] != [node.model_dump(exclude=layout) for node in replacement[:failed_index]]:
        return repeated, None
    inbound = failed.context["values"]
    return repeated, RetryCheckpoint(source_run=run.id, node_key=failed.node_key, revision=record.revision,
        data=inbound["data"], results=inbound.get("results", {}))
