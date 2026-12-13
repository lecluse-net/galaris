"""Durable, explicit replacement: admission waits for evidence that its predecessor stopped."""

from __future__ import annotations

from datetime import datetime, timezone
from collections.abc import Awaitable, Callable, Sequence
from typing import Any, cast
from uuid import UUID, uuid4

from sqlalchemy import Select, or_, select

from core.database import get_db
from core.i18n import tr
from app.agent import cancel as cancel_agent_run
from app.agent.contracts import HarnessCancellationReceipt

from .models import Work, WorkAttempt, WorkStatus
from . import work_service

REPLACEMENT_KEY = "_replacement"
_SUCCESSOR_KEY = "_replacement_successor"
_TERMINAL = {WorkStatus.SUCCESS, WorkStatus.ERROR}
_blockers: dict[str, Callable[[], Select[tuple[UUID]]]] = {}
_coordinators: dict[str, Callable[[Sequence[UUID]], Awaitable[None]]] = {}


def register_replacement_blocker(key: str, blocked_work_ids: Callable[[], Select[tuple[UUID]]]) -> None:
    """Compose owner-provided coordination evidence without reverse domain imports."""
    _blockers[key] = blocked_work_ids


def register_replacement_coordinator(key: str, coordinator: Callable[[Sequence[UUID]], Awaitable[None]]) -> None:
    """Register the external owner invoked after replacement admission commits."""
    _coordinators[key] = coordinator


def replacement_blockers() -> dict[str, Callable[[], Select[tuple[UUID]]]]:
    return dict(_blockers)


def replacement_coordinators() -> dict[str, Callable[[Sequence[UUID]], Awaitable[None]]]:
    return dict(_coordinators)


def replacement_state(work: Work) -> dict[str, Any]:
    raw = (work.data or {}).get(REPLACEMENT_KEY)
    return dict(cast(dict[str, Any], raw)) if isinstance(raw, dict) else {}


def replacement_pending(work: Work) -> bool:
    state = replacement_state(work)
    return bool(state) and state.get("state") != "confirmed"


def predecessor_matches(predecessor: Work, successor: Work, state: dict[str, Any]) -> bool:
    """A later restart or scope transfer is a new decision, not the requested stop."""
    return (
        predecessor.deleted_at is None
        and predecessor.status in _TERMINAL
        and predecessor.agent_id == successor.agent_id
        and predecessor.messenger_connection_id == successor.messenger_connection_id
        and predecessor.message_group_id == successor.message_group_id
        and (predecessor.data or {}).get("_agent_run_identity") == state.get("run")
        and (predecessor.lease_token is None or str(predecessor.lease_token) == state.get("lease_token"))
    )


async def _has_coordination(work: Work) -> bool:
    if work.goal_id is not None or bool((work.data or {}).get("awaiting_reply")):
        return True
    scope = select(Work.id).where(Work.id == work.id).cte(recursive=True)
    scope = scope.union(select(Work.id).join(scope, Work.parent_id == scope.c.id))
    identifiers = select(scope.c.id)
    child = await get_db().scalar(select(Work.id).where(
        Work.id.in_(identifiers), Work.id != work.id,
        or_(Work.status.not_in(_TERMINAL), Work.lease_token.is_not(None), Work.goal_id.is_not(None)),
    ).limit(1).execution_options(include_historized=True))
    if child is not None:
        return True
    for blocked_ids in _blockers.values():
        blocked = await get_db().scalar(select(Work.id).where(
            Work.id.in_(identifiers), Work.id.in_(blocked_ids()),
        ).limit(1).execution_options(include_historized=True))
        if blocked is not None:
            return True
    return False


async def prepare_replacement(
    successor: Work, *, predecessor_id: UUID, expected_revision: int, action_key: str,
    coordinate_descendants: bool = False,
) -> Work:
    """Stage both WorkItems in the caller's transaction; never dispatch a pending successor."""
    db = get_db()
    predecessor = await db.scalar(select(Work).where(Work.id == predecessor_id)
        .with_for_update().execution_options(populate_existing=True))
    if predecessor is None or predecessor.deleted_at is not None or (
        predecessor.agent_id != successor.agent_id
        or predecessor.parent_id is not None
        or predecessor.messenger_connection_id != successor.messenger_connection_id
        or predecessor.message_group_id != successor.message_group_id
    ):
        raise work_service.WorkEditConflict("Replacement target is unavailable in this conversation.")
    existing_id = (predecessor.data or {}).get(_SUCCESSOR_KEY)
    if existing_id:
        existing = await db.get(Work, UUID(str(existing_id)))
        if existing is not None and replacement_state(existing).get("action_key") == action_key:
            return existing
        raise work_service.WorkEditConflict("This work item already has an explicit successor.")
    if predecessor.revision != expected_revision:
        raise work_service.WorkRevisionConflict("Replacement target revision changed.")
    if await work_service.belongs_to_native_plan(predecessor):
        raise work_service.WorkEditConflict(await tr("work_api.errors.action_running"))
    # Coordination must be resolved by its owner, never silently orphaned by a root stop.
    members = [predecessor]
    if coordinate_descendants:
        from .replacement_tree import stage
        members = await stage(predecessor)
    elif await _has_coordination(predecessor):
        raise work_service.WorkEditConflict("Replacement requires resolved child and external waits.")
    successor.id = successor.id or uuid4()
    successor.source_work_id = predecessor.id
    successor.project_task_id = predecessor.project_task_id
    state: dict[str, Any] = {
        "state": "pending", "action_key": action_key,
        "lease_token": str(predecessor.lease_token) if predecessor.lease_token else None,
        "run": (predecessor.data or {}).get("_agent_run_identity"),
        "completed": predecessor.status == WorkStatus.SUCCESS,
    }
    successor.data = {**(successor.data or {}), REPLACEMENT_KEY: state}
    if coordinate_descendants:
        from .replacement_tree import snapshot
        state["members"] = [snapshot(member) for member in members]
        successor.data = {**(successor.data or {}), REPLACEMENT_KEY: state}
    work_service.suspend(successor, "replacement")
    predecessor.data = {**(predecessor.data or {}), _SUCCESSOR_KEY: str(successor.id)}
    for member in members:
        if member.status not in _TERMINAL:
            await work_service.request_cancellation(member)
    db.add(successor)
    return successor


async def predecessor_stopped(predecessor: Work, state: dict[str, Any]) -> bool:
    if predecessor.lease_token is not None or predecessor.status not in _TERMINAL:
        return False
    run = state.get("run")
    run = cast(dict[str, Any], run) if isinstance(run, dict) else {}
    if state.get("completed") or (not state.get("lease_token") and not run):
        return True
    receipt = state.get("cancellation")
    if isinstance(receipt, dict):
        receipt = HarnessCancellationReceipt.model_validate(receipt)
        if (str(receipt.run_id) == run.get("request_run_id") and receipt.state == "confirmed"
            and (receipt.scope == "remote" or run.get("local_interrupt") is True)):
            return True
    attempt_id = run.get("attempt_id")
    token = state.get("lease_token")
    query = select(WorkAttempt).where(WorkAttempt.work_id == predecessor.id)
    if token:
        query = query.where(WorkAttempt.lease_token == UUID(str(token)))
    elif attempt_id:
        query = query.where(WorkAttempt.id == UUID(str(attempt_id)))
    else:
        return False
    attempt = await get_db().scalar(query)
    if attempt is None or attempt.finished_at is None:
        return False
    data = attempt.data or {}
    if data.get("local_execution_stopped") is True and (not run or run.get("local_interrupt") is True):
        return True
    events = data.get("agent_events")
    if isinstance(events, list):
        for raw_event in cast(list[object], events):
            if not isinstance(raw_event, dict):
                continue
            event = cast(dict[str, Any], raw_event)
            identity = event.get("identity")
            payload = event.get("payload")
            if (event.get("kind") in {"run.completed", "run.failed"}
                and isinstance(identity, dict)
                and isinstance(payload, dict)
                and cast(dict[str, Any], payload).get("execution_stopped") is True
                and cast(dict[str, Any], identity).get("run_id") == run.get("request_run_id")):
                return True
    return False


async def reconcile_replacements() -> None:
    """Resume only explicit successors; pending/unknown cancellation survives worker restarts."""
    db = get_db()
    identifiers = list(await db.scalars(select(Work.id).where(
        Work.status.not_in(_TERMINAL), Work.deleted_at.is_(None),
        Work.data[REPLACEMENT_KEY]["state"].as_string() == "pending",
    ).order_by(Work.updated_at.asc().nullsfirst(), Work.created_at.asc()).limit(20)))
    for identifier in identifiers:
        successor = await db.get(Work, identifier, populate_existing=True)
        if successor is None or successor.source_work_id is None:
            continue
        source_id = successor.source_work_id
        state = replacement_state(successor)
        if isinstance(state.get("members"), list):
            from .replacement_tree import reconcile
            await reconcile(successor, state)
            continue
        run = state.get("run")
        run = cast(dict[str, Any], run) if isinstance(run, dict) else {}
        predecessor = await db.get(Work, source_id, populate_existing=True)
        if predecessor is None:
            continue
        matches = predecessor_matches(predecessor, successor, state)
        stopped = matches and await predecessor_stopped(predecessor, state)
        await db.commit()  # No database lock spans a driver control request.
        if matches and not stopped and run.get("request_run_id") and run.get("driver_code"):
            try:
                receipt = await cancel_agent_run(
                    str(run["driver_code"]), UUID(str(run["request_run_id"])), work_id=source_id,
                )
            except (RuntimeError, ValueError):
                receipt = None
            if receipt is not None:
                state["cancellation"] = receipt.model_dump(mode="json")
        predecessor = await db.scalar(select(Work).where(Work.id == source_id)
            .with_for_update().execution_options(populate_existing=True))
        successor = await db.scalar(select(Work).where(Work.id == identifier)
            .with_for_update().execution_options(populate_existing=True))
        if predecessor is None or successor is None or successor.status in _TERMINAL:
            await db.commit()
            continue
        current = replacement_state(successor)
        if current.get("state") != "pending":
            await db.commit()
            continue
        current["checked_at"] = datetime.now(timezone.utc).isoformat()
        if not predecessor_matches(predecessor, successor, current) or await _has_coordination(predecessor):
            current["state"] = "conflict"
            successor.data = {**(successor.data or {}), REPLACEMENT_KEY: current}
            await db.commit()
            continue
        existing_receipt = current.get("cancellation")
        confirmed = isinstance(existing_receipt, dict) and cast(dict[str, Any], existing_receipt).get("state") == "confirmed"
        if "cancellation" in state and not confirmed:
            current["cancellation"] = state["cancellation"]
        if await predecessor_stopped(predecessor, current):
            current["state"] = "confirmed"
            work_service.release(successor, "replacement")
        successor.data = {**(successor.data or {}), REPLACEMENT_KEY: current}
        await db.commit()
        if current["state"] == "confirmed":
            await work_service.publish_updated(successor)
            from .scheduler import wake
            wake(successor.id)
