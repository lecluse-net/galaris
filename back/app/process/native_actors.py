"""Typed workflow assignments and bounded human work receipts."""

from datetime import datetime, timezone
from hashlib import sha256
import json
from typing import Any
from uuid import UUID

from sqlalchemy import select

from app.agent import AgentManagementScope, get_agent_record
from core.database import get_db
from core.user import get_user_record

from .bpmn import (Actor, CONVERSATION_ACTOR, LAUNCHER_ACTOR, MANAGER_ACTOR, Workflow, Node, decision_activity, activity_variables,
    human_activity_variables, normalize_activity_result)
from .models import ProcessRun, ProcessNodeRun, ProcessNodeAttempt
from .process_service import TERMINAL_STATUSES
from .human_directory import list_process_humans


async def human_options(agent_id: int) -> list[dict[str, Any]]:
    """Select active humans from the shared messaging contact directory."""
    options: dict[int, dict[str, Any]] = {}
    for contact in await list_process_humans(agent_id):
        user_id = contact.user_id
        if user_id is None or user_id in options:
            continue
        user = await get_user_record(user_id)
        if user is not None and user.is_active:
            options[user_id] = {"id": user_id, "label": contact.display_name}
    return list(options.values())


def actor_uses(graph: Workflow, inherited: dict[str, Actor] | None = None) -> list[Actor]:
    visible = {**(inherited or {}), **{actor.id: actor for actor in graph.actors}}
    keys = set[str]()
    for node in graph.nodes:
        key = node.config.get("actor")
        if isinstance(key, str) and (actor := visible.get(key)) is not None:
            # Honor fixed execution identities saved by earlier editors.
            if not node.automatic_activity or actor.agent_id is not None or actor.user_id is not None:
                keys.add(key)
    # A standard BPMN performer may select a human role through a process input.
    if any(node.human_performer is not None or
           (task := node.global_user_task) is not None and task.performer is not None and not node.config.get("actor")
           for node in graph.nodes):
        keys.update(actor.id for actor in visible.values() if actor.kind == "human"
            and (actor.id != CONVERSATION_ACTOR or actor.user_id is not None))
    used = [actor for actor in visible.values() if actor.id in keys]
    for node in graph.nodes:
        if node.body is not None:
            used.extend(actor_uses(node.body, visible))
    return used


def unresolved_actors(graph: Workflow) -> list[Actor]:
    return list({actor.id: actor for actor in actor_uses(graph)
        if actor.agent_id is None and actor.user_id is None}.values())


async def resolve_assignments(graph: Workflow, launcher: int, scope: int | AgentManagementScope,
                              assignments: dict[str, int] | None, *, conversation_user_id: int | None = None) -> None:
    supplied = assignments or {}
    unassigned = unresolved_actors(graph)
    if supplied.keys() - {actor.id for actor in unassigned}:
        raise ValueError("Only unassigned roles used by this process can be assigned at launch")
    required = {actor.id for actor in unassigned if actor.kind == "human" and conversation_user_id is None}
    if missing := required - supplied.keys():
        raise ValueError("Provide an assignment for each of these process roles: " + ", ".join(sorted(missing)))
    if any(type(identity) is not int or identity <= 0 for identity in supplied.values()):
        raise ValueError("Process role assignments require positive integer identities")
    allowed_humans: set[int] | None = None
    used = actor_uses(graph)
    selected_kinds: dict[str, str] = {}
    for actor in used:
        if actor.id in supplied and selected_kinds.setdefault(actor.id, actor.kind) != actor.kind:
            raise ValueError(f"Process role {actor.id} has incompatible types across its BPMN scopes")
    for actor in used:
        if actor.agent_id is not None or actor.user_id is not None:
            continue
        identity = supplied.get(actor.id)
        if actor.kind == "agent":
            # Older definitions already chose a process-wide fallback executor.
            if identity is not None or graph.execution_agent_id is None:
                actor.agent_id = identity if identity is not None else launcher
        else:
            if identity is not None:
                if allowed_humans is None:
                    allowed_humans = {item["id"] for item in await human_options(launcher)}
                if identity not in allowed_humans:
                    raise PermissionError("The human assignee must be an active contact of the launching agent")
            actor.user_id = identity if identity is not None else conversation_user_id
    launcher_agent = await get_agent_record(launcher)
    if launcher_agent is None:
        raise ValueError("The launching agent no longer exists")
    graph.actors.extend([
        Actor(id=LAUNCHER_ACTOR, name="Launching agent", kind="agent", agent_id=launcher, color="blue"),
        Actor(id=MANAGER_ACTOR, name="Agent manager", kind="human", user_id=launcher_agent.user_id, color="violet"),
        Actor(id=CONVERSATION_ACTOR, name="Conversation participant", kind="human", user_id=conversation_user_id, color="green"),
    ])
    await validate_assignments(graph, scope)
    if conversation_user_id is None:
        graph.actors = [actor for actor in graph.actors if actor.id != CONVERSATION_ACTOR]


def frozen_conversation_user(run: ProcessRun) -> int | None:
    definition: dict[str, Any] = run.launch_snapshot.get("definition") or {}
    graph: dict[str, Any] = definition.get("graph") or {}
    actors: list[dict[str, Any]] = graph.get("actors", [])
    return next((actor["user_id"] for actor in actors if actor["id"] == CONVERSATION_ACTOR), None)


async def validate_assignments(graph: Workflow, scope: int | AgentManagementScope) -> None:
    actors = actor_uses(graph)
    agent_ids = {actor.agent_id for actor in actors if actor.kind == "agent" and actor.agent_id is not None}
    pending = [graph]
    while pending:
        body = pending.pop()
        if body.execution_agent_id is not None:
            agent_ids.add(body.execution_agent_id)
        pending.extend(node.body for node in body.nodes if node.body is not None)
    for agent_id in agent_ids:
        if isinstance(scope, int):
            if agent_id != scope:
                raise PermissionError("An agent cannot assign another agent's execution")
        else:
            scope.require(agent_id)
        if await get_agent_record(agent_id) is None:
            raise ValueError("The assigned agent no longer exists")
    if any(actor.id == CONVERSATION_ACTOR and actor.user_id is None for actor in actors):
        raise ValueError("This process requires an identified human participant in the launching conversation")
    if any(actor.kind == "human" and actor.user_id is None for actor in actors):
        raise ValueError("Each human actor requires an active assigned user")
    for user_id in {actor.user_id for actor in actors if actor.kind == "human" and actor.user_id is not None}:
        user = await get_user_record(user_id)
        if user is None or not user.is_active:
            raise ValueError("Each human actor requires an active assigned user")


async def validate_execution_access(run: ProcessRun, graph: Workflow) -> None:
    """Recheck sharing and actor scope before a workflow admits a new effect."""
    from app.agent import management_scope_for
    from .native_definitions import get as get_definition

    actor: int | AgentManagementScope = run.launcher_agent_id
    if run.requester_user_id is not None:
        user = await get_user_record(run.requester_user_id)
        if user is None or not user.is_active:
            raise PermissionError("The human workflow launcher is inactive")
        actor = await management_scope_for(user, get_db())
        actor.require(run.launcher_agent_id)
    await get_definition(str(run.launch_snapshot["workflow_id"]), actor)
    await validate_assignments(graph, actor)


def execution_agent(graph: Workflow, node: Node, fallback: int) -> int:
    if node.config.get("actor") == LAUNCHER_ACTOR:
        return fallback
    actor = next((actor for actor in graph.actors if actor.id == node.config.get("actor")), None)
    if actor is not None and actor.kind == "agent" and actor.agent_id is not None:
        return actor.agent_id
    return graph.execution_agent_id if graph.execution_agent_id is not None else fallback


async def human_assignee(graph: Workflow, node: Node, inputs: dict[str, Any]) -> int:
    key = node.config.get("actor")
    if (task := node.global_user_task) is not None:
        if node.human_performer is not None:
            spec = node.call_data.called_specification if node.call_data is not None else None
            key = node.human_performer.select_actor(spec, inputs)
        elif key is None and task.performer is not None:
            key = task.performer.select_actor(task.specification, inputs)
    actor = next((actor for actor in graph.actors if actor.id == key and actor.kind == "human"), None)
    if actor is None or actor.user_id is None:
        raise ValueError(f"{node.id}: the BPMN Human Performer must select a declared human actor")
    if task is not None:
        user = await get_user_record(actor.user_id)
        if user is None or not user.is_active:
            raise ValueError(f"{node.id}: the assigned human actor is inactive")
    return actor.user_id


async def human_work(scope: AgentManagementScope, *, page: int, page_size: int) -> dict[str, Any]:
    from sqlalchemy import func
    query = select(ProcessNodeAttempt, ProcessNodeRun, ProcessRun).join(ProcessNodeRun,
        ProcessNodeRun.id == ProcessNodeAttempt.node_run_id).join(ProcessRun, ProcessRun.id == ProcessNodeRun.run_id).where(
        ProcessNodeAttempt.status == "human_waiting", ProcessNodeRun.status == "waiting",
        ProcessRun.status.not_in(TERMINAL_STATUSES),
        ProcessNodeRun.context["human_user_id"].as_integer() == scope.user_id)
    total = await get_db().scalar(select(func.count()).select_from(query.subquery()))
    rows = (await get_db().execute(query.order_by(ProcessNodeRun.started_at, ProcessNodeRun.id)
        .offset((page - 1) * page_size).limit(page_size))).all()
    from .native_engine import local_graph
    items: list[dict[str, Any]] = []
    for attempt, occurrence, run in rows:
        graph = local_graph(run, occurrence)
        original = graph.node(occurrence.node_key)
        node = decision_activity(original)
        items.append({"attempt_id": str(attempt.id), "run_id": str(run.id), "title": occurrence.context["human_title"],
            "instructions": node.human_instructions if graph.typed else attempt.prompt, "input": attempt.input,
            "inputs": [variable.model_dump(mode="json") for variable in human_activity_variables(graph, original, direction="inputs")]
                if graph.typed else None,
            "outputs": [variable.model_dump(mode="json") for variable in human_activity_variables(graph, node)] if graph.typed else None,
            "data_uri": f"galaris://processes/runs/{run.id}/data", "attachments_uri": f"galaris://processes/runs/{run.id}/attachments/"})
    return {"items": items, "total": total or 0, "page": page, "page_size": page_size}


async def complete_human_work(identity: UUID, scope: AgentManagementScope, output: dict[str, Any],
                              *, commit: bool = True, question_id: UUID | None = None) -> dict[str, Any]:
    # Lock in the same order as the scheduler: run, then effect. The durable
    # receipt is the admission identity; a lost reply cannot repeat completion.
    attempt = await get_db().get(ProcessNodeAttempt, identity)
    occurrence = await get_db().get(ProcessNodeRun, attempt.node_run_id) if attempt is not None else None
    if attempt is None or occurrence is None:
        raise PermissionError("Only the assigned human may complete this activity")
    receipt_user = (attempt.receipt or {}).get("global_user_id") if attempt.status == "completed" else None
    from .native_engine import local_graph
    if occurrence.context.get("human_user_id") != scope.user_id:
        previous_run = await get_db().get(ProcessRun, occurrence.run_id) if receipt_user == scope.user_id and question_id is None else None
        if previous_run is None or local_graph(previous_run, occurrence).node(occurrence.node_key).global_user_task is None:
            raise PermissionError("Only the assigned human may complete this activity")
    run = await get_db().scalar(select(ProcessRun).where(ProcessRun.id == occurrence.run_id)
        .with_for_update().execution_options(populate_existing=True))
    attempt = await get_db().scalar(select(ProcessNodeAttempt).where(ProcessNodeAttempt.id == identity)
        .with_for_update().execution_options(populate_existing=True))
    assert run is not None and attempt is not None
    await get_db().refresh(occurrence)
    if question_id is not None:
        from .activity_controls import answer_input
        await answer_input(run, occurrence, question_id=question_id, user_id=scope.user_id, output=output)
        if commit:
            await get_db().commit()
        return {"attempt_id": str(identity), "completed": True}
    user = await get_user_record(scope.user_id)
    if user is None or not user.is_active:
        raise PermissionError("The assigned human is inactive")
    graph = local_graph(run, occurrence)
    node = decision_activity(graph.node(occurrence.node_key))
    digest = None
    if (task := node.global_user_task) is not None:
        output = task.output_values(output)
        digest = sha256(json.dumps(output, sort_keys=True, ensure_ascii=False).encode()).hexdigest()
    elif graph.typed:
        output = normalize_activity_result(graph, node, output)
    if attempt.status == "completed":
        matches = (attempt.receipt or {}).get("global_user_response") == digest if digest is not None else attempt.receipt == output
        if not matches:
            from app.memory import MemoryConflictError
            raise MemoryConflictError("This human activity already has a different result")
        return {"attempt_id": str(identity), "completed": True}
    if (run.status in TERMINAL_STATUSES or occurrence.stopping
            or run.engine_metadata.get("native", {}).get("cancel_requested") or attempt.status != "human_waiting"):
        raise ValueError("This human activity is no longer awaiting a result")
    if not node.human_activity:
        raise PermissionError("This is not a human activity")
    if digest is not None and node.call_data is not None:
        output = node.call_data.output_values(output, node.id, occurrence.context["integration_baseline"],
            attempt.input, graph.io_specification, occurrence.context.get("bpmn_call_input_set", 0))
        output = normalize_activity_result(graph, node, output)
    from .values import validate_resource_constraints
    await validate_resource_constraints(activity_variables(graph, node), output,
        agent_id=execution_agent(graph, node, run.launcher_agent_id))
    attempt.receipt = {"global_user_response": digest, "global_user_id": scope.user_id, "output": output} if digest is not None else output
    attempt.status = "completed"
    attempt.finished_at = datetime.now(timezone.utc)
    if commit:
        await get_db().commit()
    return {"attempt_id": str(identity), "completed": True}
