"""Reserve a native business run while its selected inputs are collected."""

from copy import deepcopy
import secrets
from typing import Any
from uuid import UUID, uuid4

from sqlalchemy import select

from app.agent import AgentManagementScope, management_scope_for
from core.database import get_db
from core.user import get_user_record
from . import process_service
from .process_service import _append_event as append_event, _transition as transition, _start_response as start_response  # pyright: ignore[reportPrivateUsage]
from .bpmn import Workflow, selected_variables
from .models import ProcessRun, ProcessStartJob
from .native_actors import frozen_conversation_user, resolve_assignments, validate_assignments
from .native_definitions import compile_saved_with_sources
from .native_runs import require_run
from .run_participants import participant_agents
from .schemas import ProcessStartResponse
from .values import initialize_variables, normalize_patch, conversational_patch


def waiting_for_inputs(run: ProcessRun) -> bool:
    return run.status == "waiting" and run.engine_metadata.get("input_preparation", {}).get("status") in {"collecting", "ready"}


def _prepared_data(graph: Workflow, names: list[str], values: dict[str, Any]) -> dict[str, Any]:
    selected = normalize_patch(selected_variables(graph, names), values, path="process.input")
    return initialize_variables(graph.variables, selected)


async def input_run(agent_id: int, identity: UUID) -> ProcessRun:
    run = await require_run(identity, agent_id)
    if run.launcher_agent_id != agent_id or "input_preparation" not in run.engine_metadata:
        raise PermissionError("This run is not the agent's input preparation")
    return run


async def validate_input_run_replay(agent_id: int, identity: UUID, values: dict[str, Any], *, typed_values: bool = False) -> str:
    """Read an existing receipt without re-opening its now possibly unavailable sources."""
    run = await input_run(agent_id, identity)
    if waiting_for_inputs(run):
        raise ValueError("This run still awaits input completion")
    graph = Workflow.model_validate(run.launch_snapshot["definition"]["graph"])
    names = graph.inputs_for_start(run.launch_snapshot.get("start_event_id"))
    checked = conversational_patch(selected_variables(graph, names), values, path="process.input", typed_values=typed_values)
    if any(value != run.input.get(name) for name, value in checked.items()):
        raise ValueError("An already released run cannot accept different input values")
    return run.status


async def _assignment_scope(agent_id: int, requester_user_id: int | None) -> int | AgentManagementScope:
    if requester_user_id is None:
        return agent_id
    user = await get_user_record(requester_user_id)
    if user is None or not user.is_active:
        raise PermissionError("An active human launcher is required")
    scope = await management_scope_for(user, get_db())
    scope.require(agent_id)
    return scope


async def current_input_definition(workflow_id: str, agent_id: int) -> tuple[dict[str, Any], Workflow]:
    record, graph, declared_executable, sources = await compile_saved_with_sources(workflow_id, agent_id)
    if record.archived or declared_executable is False:
        raise PermissionError("This process is no longer available")
    if not graph.typed:
        raise ValueError("Input collection requires a typed native process")
    return {"xml": record.bpmn_xml, "revision": record.revision, "title": record.label, **(sources or {})}, graph


def _definition_snapshot(saved: dict[str, Any], graph: Workflow) -> dict[str, Any]:
    snapshot = {"xml": saved["xml"], "graph": graph.model_dump(mode="json"), "revision": saved["revision"]}
    if "imports" in saved:
        snapshot.update(imports=saved["imports"], location=saved["location"])
    return snapshot


async def _current_preparation(run: ProcessRun, requester_user_id: int | None) -> tuple[Workflow, dict[str, Any]]:
    saved, graph = await current_input_definition(str(run.launch_snapshot["workflow_id"]), run.launcher_agent_id)
    previous = run.launch_snapshot["definition"]
    if previous["revision"] == saved["revision"]:
        graph = Workflow.model_validate(previous["graph"])
    else:
        scope = await _assignment_scope(run.launcher_agent_id, requester_user_id)
        await resolve_assignments(graph, run.launcher_agent_id, scope, run.launch_snapshot.get("actor_assignments"),
            conversation_user_id=frozen_conversation_user(run))
    return graph, {**run.launch_snapshot, "process_label": saved["title"], "definition": _definition_snapshot(saved, graph)}


async def sync_input_run(*, agent_id: int, workflow_id: str, invocation_key: str,
                         values: dict[str, Any], missing: list[str], issues: dict[str, str], question: str,
                         identity: UUID | None = None, cancelled: bool = False,
                         expected_revision: int | None = None,
                         start_event_id: str | None = None,
                         actor_assignments: dict[str, int] | None = None,
                         requester_user_id: int | None = None,
                         conversation_user_id: int | None = None,
                         origins: dict[str, dict[str, Any]] | None = None,
                         resource_metadata: dict[str, dict[str, Any]] | None = None) -> ProcessRun:
    """Mutate in the caller's transaction, alongside its conversation dossier/link."""
    if cancelled and identity is None:
        raise ValueError("Cancellation requires an existing input preparation")
    db = get_db()
    if identity is None:
        definition = await process_service.get_for_agent(agent_id, workflow_id)
        if definition is None or definition.code is None:
            raise PermissionError("An assigned native process is required")
        saved, graph = await current_input_definition(workflow_id, agent_id)
        await resolve_assignments(graph, agent_id, await _assignment_scope(agent_id, requester_user_id), actor_assignments,
            conversation_user_id=conversation_user_id)
        names = graph.inputs_for_start(start_event_id)
        data = _prepared_data(graph, names, values)
        snapshot: dict[str, Any] = {"version": 1, "workflow_id": workflow_id,
            "process_label": saved["title"], "service_code": "galaris", "input": values, "files": [],
            "definition": _definition_snapshot(saved, graph)}
        if actor_assignments:
            snapshot["actor_assignments"] = actor_assignments.copy()
        if start_event_id is not None:
            snapshot["start_event_id"] = start_event_id
        snapshot["participant_agents"] = [agent_id]
        run = ProcessRun(id=uuid4(), process_id=definition.id, launcher_agent_id=agent_id, requester_user_id=requester_user_id,
            engine_code="galaris", launch_snapshot=snapshot, input={}, data={},
            engine_metadata={}, execution_state={}, data_revision=1, correlation_id=f"proc-{uuid4().hex}",
            idempotency_key=invocation_key, callback_token=secrets.token_urlsafe(42)[:64], status="waiting")
        db.add(run)
        await append_event(run, "run.created", payload={"workflow_id": workflow_id,
            **({"start_event_id": start_event_id} if start_event_id is not None else {})})
    else:
        await input_run(agent_id, identity)
        run = await db.scalar(select(ProcessRun).where(ProcessRun.id == identity)
            .with_for_update().execution_options(populate_existing=True))
        if run is None or not waiting_for_inputs(run):
            raise ValueError("This input preparation is no longer waiting")
        if expected_revision is not None and run.data_revision != expected_revision:
            from .run_data import RunDataConflictError
            raise RunDataConflictError("Process inputs changed concurrently; read them again before updating")
        if run.launch_snapshot["workflow_id"] != workflow_id:
            raise PermissionError("This input preparation belongs to another process")
        if run.launch_snapshot.get("start_event_id") != start_event_id:
            raise ValueError("This input preparation belongs to a different Start Event")
        if actor_assignments and actor_assignments != run.launch_snapshot.get("actor_assignments"):
            raise ValueError("This input preparation already selected different actor assignments")
        if cancelled:
            await transition(run, "cancelled", event_type="run.inputs.cancelled")
            return run
        graph, snapshot = await _current_preparation(run, requester_user_id if requester_user_id is not None else run.requester_user_id)
        names = graph.inputs_for_start(start_event_id)
        data = _prepared_data(graph, names, values)
    missing = [name for name in names if name not in data]
    changed = {name: value for name, value in data.items() if name in names and run.input.get(name) != value}
    from .input_provenance import record_inputs
    definition_changed = run.launch_snapshot["definition"]["revision"] != snapshot["definition"]["revision"]
    run.launch_snapshot = {**snapshot, "input": data}
    await record_inputs(run, changed, origins=origins, metadata=resource_metadata)
    run.input = data
    if run.data != data or definition_changed:
        run.data = deepcopy(data)
        if identity is not None:
            run.data_revision += 1
    run.engine_metadata = {**run.engine_metadata, "input_preparation": {
        **run.engine_metadata.get("input_preparation", {}),
        "status": "collecting" if missing or issues else "ready", "missing": missing, "names": names,
        "issues": issues, "question": question}}
    await append_event(run, "run.inputs.waiting", payload={"missing": missing})
    return run


async def start_input_run(agent_id: int, identity: UUID, values: dict[str, Any], *,
                          typed_values: bool = False, requester_user_id: int | None = None,
                          expected_revision: int | None = None) -> ProcessStartResponse:
    """Release exactly this run after the existing conversation launch permission."""
    await input_run(agent_id, identity)
    db = get_db()
    run = await db.scalar(select(ProcessRun).where(ProcessRun.id == identity)
        .with_for_update().execution_options(populate_existing=True))
    assert run is not None
    definition = await process_service.get_definition(run.process_id)
    if definition is None:
        raise LookupError("Process definition no longer exists")
    if not waiting_for_inputs(run):
        return await start_response(run, definition, deduplicated=True)
    if expected_revision is not None and run.data_revision != expected_revision:
        from .run_data import RunDataConflictError
        raise RunDataConflictError("Process inputs changed before release; read them again")
    if await process_service.get_for_agent(agent_id, run.launch_snapshot["workflow_id"]) is None:
        raise PermissionError("This process is no longer assigned or available")
    graph, snapshot = await _current_preparation(run, requester_user_id)
    names = graph.inputs_for_start(run.launch_snapshot.get("start_event_id"))
    await validate_assignments(graph, await _assignment_scope(agent_id, requester_user_id))
    from .facade import validate_launch_input_patch
    declarations = [item.model_dump(mode="json") for item in graph.variables if item.name in names]
    supplied = await validate_launch_input_patch(agent_id, declarations, values, typed_values=typed_values)
    data = initialize_variables(graph.variables, supplied, inputs=names)
    snapshot["input"] = data
    snapshot["participant_agents"] = participant_agents(snapshot, agent_id)
    from app.services.facade import register_deferred_dispatch
    permit = await register_deferred_dispatch(snapshot)
    if permit is not None:
        snapshot["authorization_permit"] = str(permit)
    definition_changed = snapshot["definition"]["revision"] != run.launch_snapshot["definition"]["revision"]
    run.launch_snapshot = snapshot
    run.input = data
    if run.data != data or definition_changed:
        run.data = deepcopy(data)
        run.data_revision += 1
    run.requester_user_id = requester_user_id
    await transition(run, "queued", event_type="run.inputs.completed")
    run.engine_metadata = {**run.engine_metadata, "input_preparation": {
        **run.engine_metadata["input_preparation"], "status": "completed", "names": names, "missing": [], "issues": {}}}
    db.add(ProcessStartJob(run_id=run.id))
    await append_event(run, "engine.start.requested", payload={"service_code": run.engine_code})
    await db.flush()
    return await start_response(run, definition, deduplicated=False)
