"""Semantic operational state derived from durable Work data and children."""

from __future__ import annotations
from core.util import visible_text


from typing import Any, Literal, NotRequired, Sequence, TypedDict, cast

from .models import Work, WorkStatus
from .access import is_peer_delegated_child


OperationalState = Literal["QUEUED", "RUNNING", "WAITING", "PAUSED", "TERMINAL"]
WaitKind = Literal[
    "AGENT_REPLY",
    "HUMAN_REPLY",
    "PROCESS",
    "DELEGATED_WORK",
    "PLAN_STEP",
    "CLARIFICATION",
]


class WorkWait(TypedDict):
    kind: WaitKind
    status: Literal["PENDING"]
    coordination_work_id: NotRequired[str]
    response_work_id: NotRequired[str | None]
    question: NotRequired[str]
    peer_user_id: NotRequired[str]
    peer_display: NotRequired[str]
    target_agent_id: NotRequired[int]
    room_id: NotRequired[str]
    asked_at: NotRequired[str]
    deadline: NotRequired[str]
    process_run_id: NotRequired[str]
    process_label: NotRequired[str]


class WorkOperationalSnapshot(TypedDict):
    operational_state: OperationalState
    resume_phase: str
    pause_reasons: list[str]
    waits: list[WorkWait]
    amendable: bool
    amend_blocker: str | None
    amendment_application: NotRequired[Literal["immediate", "after_children"]]
    replacement: NotRequired[dict[str, Any]]


_TERMINAL = (WorkStatus.SUCCESS, WorkStatus.ERROR)


def has_active_delegations(children: Sequence[Work]) -> bool:
    return any(bool(_data(child).get("delegated")) and child.status not in _TERMINAL for child in children)


def _data(work: Work) -> dict[str, Any]:
    return work.data if isinstance(work.data, dict) else {}


def _pause_reasons(work: Work) -> list[str]:
    raw = _data(work).get("pause_reasons")
    if not isinstance(raw, list):
        return []
    return [str(reason) for reason in cast(list[Any], raw)]


def _await_wait(child: Work, marker: dict[str, Any]) -> WorkWait:
    marker_kind = str(marker.get("kind") or "").strip()
    if marker_kind == "process":
        kind: WaitKind = "PROCESS"
    elif marker_kind == "goal_referrer":
        kind = "HUMAN_REPLY"
    else:
        kind = "AGENT_REPLY"
    wait: WorkWait = {
        "kind": kind,
        "status": "PENDING",
        "coordination_work_id": str(child.id),
        "response_work_id": None,
        "question": visible_text(child.objective or ""),
    }
    peer_user_id = marker.get("peer_user_id")
    peer_display = marker.get("peer_display")
    room_id = marker.get("room_id")
    asked_at = marker.get("asked_at")
    deadline = marker.get("deadline")
    process_run_id = marker.get("run_id")
    process_label = marker.get("process_label")
    if peer_user_id not in (None, ""):
        wait["peer_user_id"] = str(peer_user_id)
    if peer_display not in (None, ""):
        wait["peer_display"] = str(peer_display)
    if room_id not in (None, ""):
        wait["room_id"] = str(room_id)
    if asked_at not in (None, ""):
        wait["asked_at"] = str(asked_at)
    if deadline not in (None, ""):
        wait["deadline"] = str(deadline)
    if process_run_id not in (None, ""):
        wait["process_run_id"] = str(process_run_id)
    if process_label not in (None, ""):
        wait["process_label"] = str(process_label)
    resolved_by = _data(child).get("resolved_by_work_id")
    if resolved_by:
        wait["response_work_id"] = str(resolved_by)
    return wait


def _active_waits(work: Work, children: Sequence[Work]) -> list[WorkWait]:
    waits: list[WorkWait] = []
    own_marker = _data(work).get("awaiting_reply")
    if isinstance(own_marker, dict) and work.status not in _TERMINAL:
        waits.append(_await_wait(work, cast(dict[str, Any], own_marker)))
    for child in children:
        if child.status in _TERMINAL:
            continue
        child_data = _data(child)
        marker = child_data.get("awaiting_reply")
        if isinstance(marker, dict):
            waits.append(_await_wait(child, cast(dict[str, Any], marker)))
        elif bool(child_data.get("delegated")):
            wait: WorkWait = {
                "kind": "DELEGATED_WORK",
                "status": "PENDING",
                "coordination_work_id": str(child.id),
                "response_work_id": None,
                "question": visible_text(child.objective or ""),
            }
            if child.agent_id is not None:
                wait["target_agent_id"] = child.agent_id
            waits.append(wait)

    reasons = _pause_reasons(work)
    data = _data(work)
    if "clarify" in reasons and not any(wait["kind"] == "CLARIFICATION" for wait in waits):
        questions = data.get("clarification_questions")
        question = (
            "\n".join(str(value) for value in cast(list[Any], questions))
            if isinstance(questions, list)
            else ""
        )
        waits.append({"kind": "CLARIFICATION", "status": "PENDING", "question": question})
    if "plan" in reasons and not any(wait["kind"] == "PLAN_STEP" for wait in waits):
        waits.append({"kind": "PLAN_STEP", "status": "PENDING"})
    return waits


def operational_snapshot(work: Work, children: Sequence[Work] = ()) -> WorkOperationalSnapshot:
    """Return a stable, agent-readable semantic view with resume diagnostics."""

    from .work_service import is_held_by_user

    reasons = _pause_reasons(work)
    waits = _active_waits(work, children)
    if work.status in _TERMINAL:
        state: OperationalState = "TERMINAL"
    elif work.paused and is_held_by_user(work):
        state = "PAUSED"
    elif work.paused or waits:
        state = "WAITING"
    elif work.lease_token is not None:
        state = "RUNNING"
    else:
        state = "QUEUED"

    blocker: str | None = None
    if work.parent_id is not None and not is_peer_delegated_child(work):
        blocker = "Only root or peer-delegated WorkItems can be amended."
    elif work.status in _TERMINAL:
        blocker = "Terminal WorkItems cannot be amended."
    elif work.plan is not None:
        blocker = "A work item with a materialized plan cannot be amended safely."
    elif any(
        child.plan is not None and not bool(_data(child).get("delegated"))
        for child in children
        if child.status not in _TERMINAL
    ):
        blocker = "A work item with active delegated or planned children cannot be amended safely."

    from .replacement import replacement_state, replacement_pending
    replacement = replacement_state(work)
    if replacement_pending(work):
        blocker = "A replacement is waiting for its predecessor to stop."
    if blocker is None:
        from app.agent import objective_amendment_blocker

        blocker = objective_amendment_blocker(
            _data(work), execution_active=work.lease_token is not None,
        )
    snapshot: WorkOperationalSnapshot = {
        "operational_state": state,
        "resume_phase": work.status.value,
        "pause_reasons": reasons,
        "waits": waits,
        "amendable": blocker is None,
        "amend_blocker": blocker,
        "amendment_application": "after_children" if has_active_delegations(children) else "immediate",
    }
    if replacement:
        snapshot["replacement"] = {"state": replacement.get("state"),
            "predecessor_uri": f"galaris://work/{work.source_work_id}"}
    return snapshot


async def inspect_operational_state(work: Work) -> WorkOperationalSnapshot:
    """Load direct children and derive the operational snapshot."""

    from . import work_service

    return operational_snapshot(work, await work_service.get_children(work.id))


__all__ = [
    "OperationalState",
    "WorkOperationalSnapshot",
    "WorkWait",
    "inspect_operational_state",
    "operational_snapshot",
]
