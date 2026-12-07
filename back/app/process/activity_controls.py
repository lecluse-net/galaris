"""Work-scoped receipts and human questions for native AI activities."""

from datetime import datetime, timezone
import json
from typing import Any
from uuid import UUID, uuid4

from sqlalchemy import select

from app.work import work_service
from app.work.facade import request_work_input, answer_work_input, consume_work_input
from core.database import get_db
from core.i18n import current_language, render_prompt, t
from core.user import get_user_record

from .bpmn import Node, decision_activity, activity_variables, normalize_activity_result
from .bpmn_calls import MissingCallInputs
from .models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from .native_engine import local_graph
from .native_actors import execution_agent, frozen_conversation_user
from .process_service import TERMINAL_STATUSES
from .values import Variable, external_patch, normalize_reply, validate_declarations, validate_resource_constraints


async def owned_activity(work_id: UUID | None, agent_id: int) -> tuple[ProcessRun, ProcessNodeRun, ProcessNodeAttempt, Node]:
    if work_id is None:
        raise PermissionError("This action requires a native activity Work")
    row = (await get_db().execute(select(ProcessNodeRun.run_id, ProcessNodeAttempt.id)
        .join(ProcessNodeAttempt, ProcessNodeAttempt.node_run_id == ProcessNodeRun.id)
        .where(ProcessNodeAttempt.work_id == work_id))).one_or_none()
    if row is None:
        raise PermissionError("This work item does not belong to a native activity")
    run = await get_db().scalar(select(ProcessRun).where(ProcessRun.id == row.run_id)
        .with_for_update().execution_options(populate_existing=True))
    attempt = await get_db().get(ProcessNodeAttempt, row.id, populate_existing=True)
    assert run is not None and attempt is not None
    occurrence = await get_db().get(ProcessNodeRun, attempt.node_run_id, populate_existing=True)
    assert occurrence is not None
    graph = local_graph(run, occurrence)
    node = decision_activity(graph.node(occurrence.node_key))
    work = await work_service.get_by_id(work_id)
    if (work is None or work.agent_id != agent_id or not graph.typed or node.kind != "task"
            or execution_agent(graph, node, run.launcher_agent_id) != agent_id):
        raise PermissionError("Only the assigned activity Work may use this action")
    if (run.status in TERMINAL_STATUSES or occurrence.stopping or run.engine_metadata.get("native", {}).get("cancel_requested")
            or work_service.has_terminal_outcome(work) or work_service.is_held_by_user(work)
            or attempt.status != "accepted"):
        raise ValueError("This activity is no longer accepting Work actions")
    return run, occurrence, attempt, node


async def submit_result(work_id: UUID | None, agent_id: int, output: dict[str, Any], message: str) -> dict[str, Any]:
    run, occurrence, _, node = await owned_activity(work_id, agent_id)
    if occurrence.context.get("activity_question", {}).get("status") == "pending":
        raise ValueError("Wait for the human answer before completing this activity")
    graph = local_graph(run, occurrence)
    declarations = activity_variables(graph, node)
    result = external_patch(declarations, output, path=f"{node.id}.output")
    result = normalize_activity_result(graph, node, result)
    await validate_resource_constraints(declarations, result, agent_id=agent_id)
    receipt = {"output": result, "message": message}
    previous = occurrence.context.get("activity_result")
    if previous is not None and previous != receipt:
        raise ValueError("This activity already has a different result")
    occurrence.context = {**occurrence.context, "activity_result": receipt}
    question = occurrence.context.get("activity_question", {})
    if question.get("status") == "answered":
        assert work_id is not None
        await consume_work_input(work_id=work_id, agent_id=agent_id, request_key=question["id"])
    await get_db().commit()
    return {"accepted": True}


async def ask_input(work_id: UUID | None, agent_id: int, question: str,
                    variables: list[str] | None, *, question_key: str | None = None) -> dict[str, Any]:
    run, occurrence, _, node = await owned_activity(work_id, agent_id)
    assert work_id is not None
    if occurrence.context.get("activity_result") is not None:
        raise ValueError("The activity already submitted its result")
    question = question.strip()
    if not question or len(question) > 12_000:
        raise ValueError("Provide a nonempty question of at most 12000 characters")
    if question_key is not None and (not question_key.strip() or len(question_key) > 128):
        raise ValueError("Provide a nonempty question_key of at most 128 characters")
    graph = local_graph(run, occurrence)
    registry = {item.name: item for item in graph.variables if item.name in {*node.inputs, *node.outputs}}
    if variables is not None and (len(set(variables)) != len(variables) or set(variables) - registry.keys()):
        raise ValueError("Human questions must reference unique declared process variables")
    declarations = [registry[name] for name in variables] if variables is not None else list(registry.values())
    validate_declarations(declarations, path="question.variables")
    if not declarations:
        raise ValueError("Select the process variables expected from the human answer")
    outputs = [item.model_dump(mode="json") for item in declarations]
    previous = occurrence.context.get("activity_question", {})
    history: list[dict[str, Any]] = occurrence.context.get("activity_question_history", [])
    requested = {item["name"]: item for item in outputs}
    for stored in [previous, *reversed(history)]:
        same_variables = {item["name"]: item for item in stored.get("outputs", [])} == requested
        same_request = question_key is None or stored.get("key") == question_key
        if question_key is not None and same_request and not same_variables:
            raise ValueError("This question_key already identifies different variables")
        if stored.get("status") == "answered" and same_request and same_variables:
            # A retry must keep its receipt even after later questions have opened.
            return {"answered": True, "question": stored["question"], "response": stored["response"],
                "instruction": "Use this received answer to continue the activity, then call process_activity_complete."}
    same_variables = {item["name"]: item for item in previous.get("outputs", [])} == {item["name"]: item for item in outputs}
    same_request = question_key is None or previous.get("key") == question_key
    if previous.get("status") == "pending":
        if not same_variables or not same_request:
            raise ValueError("This activity already has a pending human question")
        return {"waiting_for_human": True}
    user_id = await _activity_requester(run)
    identity = _stage_question(occurrence, user_id, node.title or node.id, question, outputs, question_key=question_key)
    await request_work_input(work_id=work_id, agent_id=agent_id, request_key=str(identity))
    # The domain request and its execution suspension are one durable transaction.
    await get_db().commit()
    return {"waiting_for_human": True, "instruction": "Stop this turn. Resume only after the human reply."}


async def _activity_requester(run: ProcessRun) -> int:
    from .human_directory import process_requester
    user_id = (frozen_conversation_user(run) or run.requester_user_id
        or await process_requester(run.root_run_id or run.id, run.launcher_agent_id))
    user = await get_user_record(user_id) if user_id is not None else None
    if user is None or not user.is_active:
        raise ValueError("This process has no active authenticated human requester")
    return user.id


def _stage_question(occurrence: ProcessNodeRun, user_id: int, title: str, question: str,
                    outputs: list[dict[str, Any]], *, question_key: str | None = None) -> UUID:
    previous = occurrence.context.get("activity_question", {})
    history: list[dict[str, Any]] = occurrence.context.get("activity_question_history", [])
    if previous.get("status") == "answered":
        history = [*history, previous]
        if len(json.dumps(history, ensure_ascii=False).encode("utf-8")) > 2_000_000:
            raise ValueError("Activity question history exceeds its 2 MB limit")
    identity = uuid4()
    pending = {"id": str(identity), "question": question, "outputs": outputs,
        "user_id": user_id, "status": "pending", **({"key": question_key} if question_key is not None else {})}
    occurrence.context = {**occurrence.context, "activity_question": pending,
        "activity_question_history": history,
        "human_user_id": user_id, "human_title": title,
        "human_request_sent": None, "human_request_delivery": None, "human_request_retry_at": None, "human_request_closed": None}
    return identity


async def request_call_inputs(run: ProcessRun, occurrence: ProcessNodeRun, attempt: ProcessNodeAttempt,
                              missing: MissingCallInputs) -> None:
    user_id = await _activity_requester(run)
    language = await current_language(user_id=user_id)
    question = render_prompt(t("process.human.call_inputs", language), title=missing.title,
        fields=", ".join(variable.label or variable.name for variable in missing.variables))
    _stage_question(occurrence, user_id, missing.title, question,
        [variable.model_dump(mode="json") for variable in missing.variables])
    attempt.status = "accepted"


async def answer_input(run: ProcessRun, occurrence: ProcessNodeRun, *, question_id: UUID,
                       user_id: int, output: dict[str, Any]) -> None:
    pending: dict[str, Any] = occurrence.context.get("activity_question", {})
    if pending.get("id") != str(question_id):
        history: list[dict[str, Any]] = occurrence.context.get("activity_question_history", [])
        pending = next((item for item in history if item.get("id") == str(question_id)), dict[str, Any]())
    if pending.get("id") != str(question_id) or pending.get("user_id") != user_id:
        raise PermissionError("This reply does not match the current human question")
    user = await get_user_record(user_id)
    if user is None or not user.is_active:
        raise PermissionError("The human requester is inactive")
    declarations = [Variable.model_validate(item) for item in pending["outputs"]]
    result = normalize_reply(declarations, output, path="question.output")
    if pending["status"] == "answered":
        if pending["response"] != result:
            raise ValueError("This question already has a different answer")
        return
    if run.status in TERMINAL_STATUSES or occurrence.stopping or run.engine_metadata.get("native", {}).get("cancel_requested"):
        raise ValueError("This process is no longer awaiting human input")
    graph = local_graph(run, occurrence)
    node = decision_activity(graph.node(occurrence.node_key))
    agent_id = execution_agent(graph, node, run.launcher_agent_id)
    await validate_resource_constraints(declarations, result, agent_id=agent_id)
    attempt = await get_db().scalar(select(ProcessNodeAttempt).where(
        ProcessNodeAttempt.node_run_id == occurrence.id, ProcessNodeAttempt.status == "accepted"))
    if attempt is None or (attempt.work_id is None and not node.direct_call):
        raise ValueError("This activity no longer has an active execution")
    if attempt.work_id is not None:
        if pending.get("wait_work_id"):
            from app.work.facade import replace_legacy_input_wait
            await replace_legacy_input_wait(work_id=attempt.work_id, agent_id=agent_id,
                request_key=str(question_id), wait_work_id=UUID(pending["wait_work_id"]))
            pending = {key: value for key, value in pending.items() if key != "wait_work_id"}
        await answer_work_input(work_id=attempt.work_id, agent_id=agent_id,
            request_key=str(question_id), response=json.dumps({"question_id": str(question_id),
                "question": pending["question"], "response": result}, ensure_ascii=False))
    occurrence.context = {**occurrence.context, "activity_question": {**pending,
        "status": "answered", "response": result, "answered_at": datetime.now(timezone.utc).isoformat()}}
