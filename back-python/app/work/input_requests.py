"""Suspend an existing execution for domain-owned input, without a child work item."""

from typing import Any, cast
from uuid import UUID

from sqlalchemy.orm.attributes import get_history

from core.database import get_db

from . import work_service
from .models import Work, WorkStatus
from .workflow import WorkEvent, transition

INPUT_KEY = "input_request"
INPUT_CONTEXT = "input_context"


async def _owned_work(work_id: UUID, agent_id: int) -> Work:
    work = await work_service.get_by_id(work_id, for_update=True)
    if work is None or work.agent_id != agent_id:
        raise PermissionError("An owned Work is required")
    if work.status in {WorkStatus.SUCCESS, WorkStatus.ERROR} or work.cancel_requested:
        raise ValueError("This work item is no longer awaiting input")
    return work


async def request_work_input(*, work_id: UUID, agent_id: int, request_key: str) -> None:
    """Stage the wait in the caller's transaction with its domain request."""
    work = await _owned_work(work_id, agent_id)
    previous = (work.data or {}).get(INPUT_KEY, {})
    if previous.get("status") == "pending" and previous.get("key") != request_key:
        raise ValueError("This work item already awaits another input")
    run_id = (work.data or {}).get("_agent_run_identity", {}).get("request_run_id")
    work.data = {**(work.data or {}), INPUT_KEY: {"key": request_key, "status": "pending",
        **({"request_run_id": run_id} if run_id else {})}}
    # The current turn still owns its lease until it returns. Pausing EXEC here
    # would make the heartbeat revoke that lease while the tool reply is in flight.
    if work.status != WorkStatus.EXEC:
        work_service.suspend(work, work_service.PAUSE_INPUT)


async def answer_work_input(*, work_id: UUID, agent_id: int, request_key: str, response: str) -> None:
    """Stage a reply and wake only the input suspension, preserving human holds."""
    work = await _owned_work(work_id, agent_id)
    marker: dict[str, Any] = (work.data or {}).get(INPUT_KEY, {})
    if marker.get("key") != request_key:
        raise PermissionError("This is not the expected Work input")
    if marker.get("status") != "pending":
        if marker.get("response") != response:
            raise ValueError("This input already has a different response")
        return
    run_id = marker.get("request_run_id") or (work.data or {}).get("_agent_run_identity", {}).get("request_run_id")
    if run_id:
        marker = {**marker, "request_run_id": run_id}
    previous = str((work.data or {}).get(INPUT_CONTEXT) or "")
    context = "\n\n".join(part for part in (previous, response) if part)
    if len(context.encode("utf-8")) > 2_000_000:
        raise ValueError("Work input context exceeds its 2 MB limit")
    work.data = {**(work.data or {}),
        INPUT_KEY: {**marker, "status": "answered" if work.status == WorkStatus.EXEC else "delivered", "response": response},
        INPUT_CONTEXT: context}
    if work.status != WorkStatus.EXEC:
        work_service.release(work, work_service.PAUSE_INPUT)


async def consume_work_input(*, work_id: UUID, agent_id: int, request_key: str) -> None:
    """The running execution already used a reply that arrived before it finished."""
    work = await _owned_work(work_id, agent_id)
    marker: dict[str, Any] = (work.data or {}).get(INPUT_KEY, {})
    if marker.get("key") == request_key and marker.get("status") in {"answered", "delivered"}:
        work.data = {**(work.data or {}), INPUT_KEY: {**marker, "status": "delivered", "consumed": True}}
        work_service.release(work, work_service.PAUSE_INPUT)


async def replace_legacy_input_wait(*, work_id: UUID, agent_id: int,
                                  request_key: str, wait_work_id: UUID) -> None:
    """Adopt a historical inert wait without resuming or recreating any work."""
    work = await _owned_work(work_id, agent_id)
    wait = await work_service.get_by_id(wait_work_id, for_update=True)
    if (wait is None or wait.parent_id != work_id or wait.source_work_id != work_id
            or wait.agent_id != agent_id or wait.ai or wait.plan is not None
            or wait.lease_token is not None or wait.status != WorkStatus.DISPATCH
            or (wait.data or {}).get("awaiting_reply", {}).get("kind") != "human_input"
            or await work_service.get_children(wait.id)):
        raise ValueError("The historical human input wait cannot be replaced")
    await request_work_input(work_id=work_id, agent_id=agent_id, request_key=request_key)
    await work_service.request_cancellation(wait)
    wait.soft_delete()
    from .collab import is_coordination_child
    others = [child for child in await work_service.get_children(work_id)
        if child.id != wait_work_id and is_coordination_child(child)
        and not (child.data or {}).get("fanned_in")]
    if not others:
        work_service.release(work, work_service.PAUSE_AWAIT)


async def suspend_on_pending_input(work: Work) -> bool:
    """Fold a separately committed tool request/reply before accepting a final result."""
    result = work.get_execution_result()
    result_run_id = result.metadata.get("run_id") if result is not None else None
    # The facade has already applied the driver's result to this ORM instance.
    # Preserve that local delta (including checkpoint/identity removal) while
    # loading replies or user holds committed by another session in the meantime.
    history = get_history(work, "data")
    before = cast(dict[str, Any], history.deleted[0] or {}) if history.deleted else {}
    local = dict(work.data or {})
    removed = set(before) - set(local) if history.has_changes() else set[str]()
    patch = {key: value for key, value in local.items() if key not in before or before[key] != value} if history.has_changes() else {}
    # Non-key updates must coexist with the FK locks held by pending LLM traces.
    await get_db().refresh(work, with_for_update={"key_share": True})
    if removed or patch:
        merged = {key: value for key, value in (work.data or {}).items() if key not in removed}
        work.data = {**merged, **patch}
    marker: dict[str, Any] = (work.data or {}).get(INPUT_KEY, {})
    reconciled_question_turn = (marker.get("status") == "delivered" and not marker.get("consumed")
        and bool(marker.get("request_run_id")) and marker["request_run_id"] == result_run_id)
    if marker.get("status") not in {"pending", "answered"} and not reconciled_question_turn:
        return False
    if work.status == WorkStatus.EXEC:
        transition(work, WorkEvent.INTERRUPT_EXECUTION)
    if marker["status"] == "pending":
        work_service.suspend(work, work_service.PAUSE_INPUT)
    else:
        work.data = {**(work.data or {}), INPUT_KEY: {**marker, "status": "delivered"}}
        work_service.release(work, work_service.PAUSE_INPUT)
    return True
