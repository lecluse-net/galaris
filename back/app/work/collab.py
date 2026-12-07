"""Blocking peer requests for inter-agent collaboration.

There is no dedicated collaboration tool. When an agent sends a private message to another AI
agent through ``messenger_send_message_to_user``, messaging routes the request here. The question
is sent and an awaited child ``S`` is created below the current work item ``T``. ``T`` cannot finish
until every awaited child resolves. It resumes with peer results in context, synthesizes them,
and communicates the outcome to the original requester. The objective remains anchored through
``parent_id`` and ``source_work_id``.

Correlation is robust to conversational chatter. On the requester side, ``S`` stores its peer,
room, and deadline in ``data[AWAIT_KEY]``. On the peer side, the incoming question creates a work item
stamped with ``data[RESOLVES_KEY] = S.id``. Completion of that peer work resolves ``S``; a raw
acknowledgement cannot accidentally close it. Scheduler timeout and fan-in backstops cover silent
peers and concurrent completion races.
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from typing import Any, Optional, Sequence, cast
from uuid import UUID
import json

from loguru import logger
from sqlalchemy import select

from app.agent import objective_blocker
from core.database import get_db
from core.i18n import default_language, is_supported, render_prompt, t

from . import work_service
from .models import Work, WorkStatus
from .schemas import work_outcome

# Centralized keys for ``work.data``.
AWAIT_KEY = "awaiting_reply"        # On S: peer, room, and deadline.
RESOLVES_KEY = "resolves_await"     # On peer work: awaited S UUID.
OPEN_EXCHANGE_KEY = "open_exchange_await"  # On requester input: still-open S UUID.
RESOLVED_BY_KEY = "resolved_by_work_id"  # On S: peer work that resolved it.
COLLAB_CONTEXT_KEY = "collab_context"  # On parent: aggregated prompt context.
ROUNDS_KEY = "collab_rounds"        # On parent: completed collaboration cycles.
FANNED_IN_KEY = "fanned_in"         # On S: result already folded into parent.
TIMED_OUT_KEY = "timed_out_at"      # On S: ISO timeout timestamp.
COMPLEMENT_SENT_KEY = "late_complement_sent"  # On S: late answer already relayed.

_TERMINAL = (WorkStatus.SUCCESS, WorkStatus.ERROR)
# Keep a timed-out child eligible during this window so a late peer answer can be relayed.
LATE_ANSWER_GRACE_SECONDS = 7200  # 2 h


def request_runtime_wait() -> None:
    """Yield at the runtime's next safe boundary after admitting a child request."""
    from app.services.contracts import current_tool_execution

    execution = current_tool_execution()
    if execution is not None:
        execution.wait_for_children = True


def _work_language(work: Work) -> str:
    """Return the durable work language, falling back to the configured default."""

    raw = str(_data(work).get("language") or "").strip().lower()
    return raw if is_supported(raw) else default_language()


def _message(work: Work, key: str, **values: Any) -> str:
    """Render a collaboration message in the work's durable language."""

    return render_prompt(t(f"work_collab.{key}", _work_language(work)), **values)


# ─────────────────────────────────────────────────────────────────────────────
# Typed accessors for work data markers
# ─────────────────────────────────────────────────────────────────────────────

def _data(work: Work) -> dict[str, Any]:
    return work.data if isinstance(work.data, dict) else {}


def await_marker(work: Work) -> Optional[dict[str, Any]]:
    """Return the await marker for child ``S``, or ``None`` for a regular work."""
    marker: Any = _data(work).get(AWAIT_KEY)
    return cast("dict[str, Any]", marker) if isinstance(marker, dict) else None


def _is_fanned_in(work: Work) -> bool:
    """Return whether a coordination child was already folded into its parent."""
    return bool(_data(work).get(FANNED_IN_KEY))


def _is_delegated(work: Work) -> bool:
    """Return whether ``work`` is a delegated child awaited by its creator."""
    return bool(_data(work).get(work_service.DELEGATED_KEY))


def is_coordination_child(work: Work) -> bool:
    """Return whether a parent awaits this child's result before resuming."""
    return await_marker(work) is not None or _is_delegated(work)


def resolves_await_id(work: Work) -> Optional[UUID]:
    """Return the awaited UUID that completion of this peer work must resolve."""
    raw = _data(work).get(RESOLVES_KEY)
    if not raw:
        return None
    try:
        return UUID(str(raw))
    except (TypeError, ValueError):
        return None


def collab_context(work: Work) -> str:
    """Return the peer-results block to inject into the resume prompt."""
    return str(_data(work).get(COLLAB_CONTEXT_KEY) or "").strip()


def collab_rounds(work: Work) -> int:
    """Return the number of completed collaboration cycles."""
    try:
        return int(_data(work).get(ROUNDS_KEY, 0) or 0)
    except (TypeError, ValueError):
        return 0


# ─────────────────────────────────────────────────────────────────────────────
# Request dispatch: materialize the await child
# ─────────────────────────────────────────────────────────────────────────────

async def dispatch_question(
    *,
    parent: Work,
    peer_user_id: str,
    peer_display: str,
    room_id: str,
    platform: Optional[str],
    question: str,
    connection_id: int | None = None,
) -> Work:
    """Create awaited child ``S`` after the question has been sent.

    ``S`` remains suspended for reason ``await`` until the peer work finishes or its deadline
    is handled by ``resume_expired_awaits``.
    """
    from .schemas import WorkCreate
    from core.params import runtime_settings

    asked_at = datetime.now(timezone.utc)
    deadline = asked_at + timedelta(
        seconds=runtime_settings.WORK_ASK_AGENT_TIMEOUT_SECONDS
    )
    child = await work_service.create(
        WorkCreate(
            label=_message(
                parent, "request_label", peer=peer_display or peer_user_id
            ),
            objective=question,
            agent_id=parent.agent_id,
            parent_id=parent.id,
            source_work_id=parent.id,
            status=WorkStatus.DISPATCH,
            paused=True,
            ai=False,
            messenger_connection_id=(
                connection_id
                if connection_id is not None
                else parent.messenger_connection_id
            ),
            message_platform=platform,
            message_group_id=room_id,
            data={
                "language": _work_language(parent),
                "pause_reasons": [work_service.PAUSE_AWAIT],
                AWAIT_KEY: {
                    "peer_user_id": str(peer_user_id),
                    "peer_display": str(peer_display or peer_user_id),
                    "room_id": str(room_id),
                    "asked_at": asked_at.isoformat(),
                    "deadline": deadline.isoformat(),
                },
            },
        )
    )
    logger.info(
        "ask_agent: await {} created below {} (peer={}, room={})",
        child.id, parent.id, peer_user_id, room_id,
    )
    return child


async def dispatch_process_wait(
    *,
    parent: Work,
    run_id: UUID,
    process_label: str,
    timeout_seconds: int | None,
) -> Work:
    """Create an opt-in ProcessRun await without creating an LLM execution work."""
    from .schemas import WorkCreate
    asked_at = datetime.now(timezone.utc)
    deadline = asked_at + timedelta(seconds=max(60, timeout_seconds)) if timeout_seconds is not None else None
    language = _work_language(parent)
    label = render_prompt(t("process.await_label", language), label=process_label)
    objective = render_prompt(
        t("process.await_objective", language), label=process_label, run_id=run_id
    )
    child = await work_service.create(WorkCreate(
        label=label,
        objective=objective,
        agent_id=parent.agent_id,
        parent_id=parent.id,
        source_work_id=parent.id,
        status=WorkStatus.DISPATCH,
        paused=True,
        ai=False,
        messenger_connection_id=parent.messenger_connection_id,
        message_platform=parent.message_platform,
        message_group_id=parent.message_group_id,
        data={
            "language": language,
            "pause_reasons": [work_service.PAUSE_AWAIT],
            AWAIT_KEY: {
                "kind": "process",
                "run_id": str(run_id),
                "process_label": process_label,
                "peer_display": process_label,
                "asked_at": asked_at.isoformat(),
                "deadline": deadline.isoformat() if deadline else None,
            },
        },
    ))
    logger.info("process: await {} created below {} for run {}", child.id, parent.id, run_id)
    return child


async def resolve_process_await(
    *,
    await_work_id: UUID,
    process_label: str,
    run_id: UUID,
    status: str,
    output: dict[str, Any] | None,
    error: str | None,
) -> None:
    """Resolve an await linked to a process run, then reuse collaboration fan-in."""
    child = await work_service.get_by_id(await_work_id)
    marker = await_marker(child) if child is not None else None
    if child is None or marker is None or marker.get("kind") != "process":
        return
    if child.status in _TERMINAL:
        # A previous delivery may have committed the child before parent fan-in.
        await maybe_fan_in(child.parent_id)
        return
    from app.work.workflow import WorkEvent, transition
    if status == "success":
        transition(child, WorkEvent.COORDINATION_SUCCEEDED)
        child.feedback = render_prompt(
            t("process.await_success", _work_language(child)),
            label=process_label,
            run_id=run_id,
            status=status,
            output=json.dumps(output or {}, ensure_ascii=False, default=str),
        )
    else:
        transition(child, WorkEvent.COORDINATION_FAILED)
        child.feedback = render_prompt(
            t("process.await_error", _work_language(child)),
            label=process_label,
            run_id=run_id,
            status=status,
            error=error or status,
        )
    child.data = {**_data(child), RESOLVED_BY_KEY: f"process:{run_id}"}
    work_service.clear_pauses(child)
    await work_service.save(child)
    await maybe_fan_in(child.parent_id)


# ─────────────────────────────────────────────────────────────────────────────
# Correlation of open awaits for an agent and room
# ─────────────────────────────────────────────────────────────────────────────

async def _open_awaits(
    agent_id: int, room_id: str, connection_id: int | None = None
) -> list[Work]:
    """Return open suspended await children for an agent in a room."""
    db = get_db()
    query = (
        select(Work)
        .where(
            Work.agent_id == agent_id,
            Work.message_group_id == room_id,
            Work.paused.is_(True),
        )
        .order_by(Work.created_at.asc())
    )
    if connection_id is not None:
        query = query.where(Work.messenger_connection_id == connection_id)
    rows: Sequence[Work] = (await db.execute(Work.histo_filter(query))).scalars().all()
    return [t for t in rows if await_marker(t) is not None]


async def open_exchange_await(
    *,
    agent_id: int,
    room_id: str,
    peer_user_id: str,
    connection_id: int | None = None,
) -> Optional[Work]:
    """Return an open await from ``agent_id`` to a peer in a room, when present.

    The requester uses this to annotate an incoming turn. The dispatcher still decides whether
    to process the message, while peer work completion resolves the await.
    """
    for work in await _open_awaits(agent_id, room_id, connection_id):
        marker = await_marker(work) or {}
        if str(marker.get("peer_user_id")) == peer_user_id:
            return work
    return None


async def is_open_exchange(
    *,
    agent_id: int,
    room_id: str,
    peer_user_id: str,
    connection_id: int | None = None,
) -> bool:
    """Return whether an agent has an open await for a peer in a room."""
    return await open_exchange_await(
        agent_id=agent_id,
        room_id=room_id,
        peer_user_id=peer_user_id,
        connection_id=connection_id,
    ) is not None


async def awaited_for_incoming(
    *,
    sender_agent_id: int,
    room_id: str,
    recipient_user_id: str,
    connection_id: int | None = None,
    platform: str | None = None,
) -> Optional[Work]:
    """Return the await answered by an incoming peer work, or ``None``."""
    for work in await _open_awaits(sender_agent_id, room_id, connection_id):
        if platform is not None and work.message_platform != platform:
            continue
        marker = await_marker(work) or {}
        if str(marker.get("peer_user_id")) == recipient_user_id:
            return work
    return None


# ─────────────────────────────────────────────────────────────────────────────
# Late-answer recovery after an await deadline
# ─────────────────────────────────────────────────────────────────────────────

async def timed_out_await_for_late_reply(
    *,
    agent_id: int,
    room_id: str,
    peer_user_id: str,
    connection_id: int | None = None,
) -> Optional[Work]:
    """Return a recent timed-out await eligible for one late peer response."""
    from core.params import runtime_settings

    db = get_db()
    now = datetime.now(timezone.utc)
    grace_cutoff = now - timedelta(seconds=LATE_ANSWER_GRACE_SECONDS)
    # Bound the query by creation time, timeout duration, and a generous grace margin.
    created_cutoff = now - timedelta(
        seconds=runtime_settings.WORK_ASK_AGENT_TIMEOUT_SECONDS + LATE_ANSWER_GRACE_SECONDS + 3600
    )
    query = (
        select(Work)
        .where(
            Work.agent_id == agent_id,
            Work.message_group_id == room_id,
            Work.created_at > created_cutoff,
        )
        .order_by(Work.created_at.desc())
    )
    if connection_id is not None:
        query = query.where(Work.messenger_connection_id == connection_id)
    rows: Sequence[Work] = (await db.execute(Work.histo_filter(query))).scalars().all()
    for s in rows:
        marker = await_marker(s)
        if marker is None or str(marker.get("peer_user_id")) != peer_user_id:
            continue
        data = _data(s)
        if data.get(COMPLEMENT_SENT_KEY):
            continue  # Late answer already relayed.
        raw = data.get(TIMED_OUT_KEY)
        if not raw:
            continue  # Not expired through the timeout path.
        try:
            expired_at = datetime.fromisoformat(str(raw))
        except (TypeError, ValueError):
            continue
        if expired_at < grace_cutoff:
            continue  # Outside the grace window.
        return s
    return None


async def relay_late_answer(s: Work, answer_text: str, peer_display: str) -> None:
    """Relay a late peer answer to the original requester exactly once.

    This recovery path is defensive: failures are logged and never break message processing.
    """
    try:
        answer = (answer_text or "").strip()
        if not answer or s.parent_id is None:
            return
        parent = await work_service.get_by_id(s.parent_id)
        if parent is None or parent.deleted_at is not None or not parent.message_group_id:
            return

        from app.messenger import resolve_work_messaging

        messenger, _self_id = await resolve_work_messaging(parent)
        if messenger is None:
            return
        question = str(s.objective or "").strip()
        key = "late_complement_with_question" if question else "late_complement"
        text = _message(
            parent,
            key,
            peer=peer_display,
            question=question[:120],
            answer=answer,
        )
        await messenger.send_to_room(parent.message_group_id, text)
        s.data = {**_data(s), COMPLEMENT_SENT_KEY: True}
        await work_service.save(s)
        logger.info("ask_agent: late peer answer relayed to requester (await {})", s.id)
    except Exception:
        logger.exception(
            "ask_agent: failed to relay late peer answer (await {})", getattr(s, "id", "?")
        )


# ─────────────────────────────────────────────────────────────────────────────
# Peer work completion resolves the await
# ─────────────────────────────────────────────────────────────────────────────

async def resolve_from_peer_work(peer_work: Work) -> None:
    """Resolve an await from peer work completion and attempt parent fan-in."""
    if not work_service.has_terminal_outcome(peer_work):
        return
    await_id = resolves_await_id(peer_work)
    if await_id is None:
        return
    child = await work_service.get_by_id(await_id)
    if child is None or await_marker(child) is None or child.status in _TERMINAL:
        return
    data = {**_data(child), RESOLVED_BY_KEY: str(peer_work.id)}
    if peer_work.status == WorkStatus.ERROR:
        from app.work.workflow import WorkEvent, transition

        transition(child, WorkEvent.COORDINATION_FAILED)
        child.feedback = _message(child, "peer_failed")
    else:
        from app.work.workflow import WorkEvent, transition

        transition(child, WorkEvent.COORDINATION_SUCCEEDED)
        blocker = objective_blocker(peer_work.data)
        if blocker:
            data["objective_blocker"] = blocker
        child.feedback = (peer_work.feedback or "").strip() or blocker or _message(
            child, "empty_response"
        )
    child.data = data
    work_service.clear_pauses(child)  # A terminal await is no longer suspended.
    await work_service.save(child)
    logger.info("ask_agent: await {} resolved by peer work {}", child.id, peer_work.id)
    await maybe_fan_in(child.parent_id)


async def resolve_external_await(
    await_work_id: UUID,
    response: str,
    *,
    failed: bool = False,
) -> bool:
    """Resolve a non-agent await and reuse the regular collaboration fan-in path."""

    child = await work_service.get_by_id(await_work_id)
    if child is None or await_marker(child) is None or child.status in _TERMINAL:
        return False
    from app.work.workflow import WorkEvent, transition

    transition(
        child,
        WorkEvent.COORDINATION_FAILED if failed else WorkEvent.COORDINATION_SUCCEEDED,
    )
    child.feedback = response.strip()
    work_service.clear_pauses(child)
    await work_service.save(child)
    await maybe_fan_in(child.parent_id)
    return True


# ─────────────────────────────────────────────────────────────────────────────
# Fan-in: resume the parent once every coordination child is terminal.
# ─────────────────────────────────────────────────────────────────────────────

async def has_unsynthesized_children(parent_id: UUID) -> bool:
    """Return whether a parent has a coordination child not yet synthesized.

    This covers both collaboration awaits and delegated children, including a child that
    finishes before its parent's initial run ends.
    """
    for child in await work_service.get_children(parent_id):
        if is_coordination_child(child) and not _is_fanned_in(child):
            return True
    return False


async def suspend_on_pending_children(work: Work) -> bool:
    """Suspend an executing parent when coordination children still need fan-in.

    The resume point is DISPATCH and pause reasons identify collaboration or delegation. This
    call-stack model prevents the work item from becoming terminal until children return, including
    when the last LLM call failed after creating them. Resumption synthesizes results without
    replaying tool effects.
    """
    children = await work_service.get_children(work.id, refresh=True)
    fresh = [c for c in children if is_coordination_child(c) and not _is_fanned_in(c)]
    if not fresh:
        return False
    from app.work.workflow import WorkEvent, transition

    # An authorization wait can already have moved this run to its resume phase.
    if work.status != WorkStatus.DISPATCH:
        transition(work, WorkEvent.INTERRUPT_EXECUTION)
    if any(await_marker(c) is not None for c in fresh):
        work_service.suspend(work, work_service.PAUSE_AWAIT)
    if any(_is_delegated(c) for c in fresh):
        work_service.suspend(work, work_service.PAUSE_CHILD)
    return True


async def maybe_fan_in(parent_id: Optional[UUID]) -> None:
    """Resume a parent once all of its coordination children are terminal.

    Results are injected into ``data[COLLAB_CONTEXT_KEY]`` before the parent returns to DISPATCH
    without invoking the planner again. Markers make repeated online and backstop fan-in safe.
    """
    if parent_id is None:
        return
    parent = await work_service.get_by_id(parent_id, for_update=True)
    # Resume only internal awaits. A human-held or deleted parent must remain untouched.
    if (
        parent is None
        or parent.deleted_at is not None
        # Legacy rows can carry stale internal pause markers even after completion. The
        # scheduler backstop must treat a terminal phase as authoritative and never reopen it.
        or parent.status in _TERMINAL
        or not (
            work_service.is_paused_for(parent, work_service.PAUSE_AWAIT)
            or work_service.is_paused_for(parent, work_service.PAUSE_CHILD)
        )
        or work_service.is_held_by_user(parent)
    ):
        return
    children = await work_service.get_children(parent_id, refresh=True)
    coord = [c for c in children if is_coordination_child(c)]
    if not coord or any(not work_service.has_terminal_outcome(c) for c in coord):
        return  # At least one coordination child is still open.
    fresh = [c for c in coord if not _is_fanned_in(c)]
    if not fresh:
        return  # Everything was folded during an earlier cycle.

    from .amendment_service import apply_pending_amendments
    try:
        await apply_pending_amendments(parent)
    except work_service.WorkEditConflict as error:
        # Keep both the instructions and contributions pending when an uncertain
        # effect/checkpoint prevents safe rebase; never resume the obsolete objective.
        diagnostic = f"Pending instruction cannot yet be applied: {error}"
        if parent.last_error != diagnostic:
            parent.last_error = diagnostic
            await work_service.save(parent)
        return

    block = _message(parent, "resume_prompt") + "\n\n" + "\n\n".join(
        _render_await_result(c) for c in fresh
    )
    data = dict(_data(parent))
    prior = str(data.get(COLLAB_CONTEXT_KEY) or "").strip()
    data[COLLAB_CONTEXT_KEY] = f"{prior}\n\n{block}".strip() if prior else block
    data[ROUNDS_KEY] = collab_rounds(parent) + 1
    parent.data = data
    from app.work.workflow import WorkEvent, transition

    transition(parent, WorkEvent.RESUME_COLLABORATION)
    transition(parent, WorkEvent.ROUTE_TO_EXECUTION)
    work_service.release(parent, work_service.PAUSE_AWAIT)  # Clear internal suspension.
    work_service.release(parent, work_service.PAUSE_CHILD)
    # Publish the parent and consumed-result markers in one transaction. A scheduler may
    # execute the parent as soon as save publishes its new phase.
    for child in fresh:
        child.data = {**_data(child), FANNED_IN_KEY: True}
    await work_service.save(parent)

    from app.work.runner import go_next

    logger.info("ask_agent: all awaits for {} resolved; resuming (cycle {})",
                parent.id, data[ROUNDS_KEY])
    go_next(parent.id, fast=True)


def _render_await_result(child: Work) -> str:
    """Render one peer result with its status for the resume context."""
    marker = await_marker(child) or {}
    who = str(marker.get("peer_display") or child.label)
    outcome = work_outcome(child.status, child.data)
    heading = f"### {who} (galaris://work/{child.id}, {outcome})"
    if child.status == WorkStatus.ERROR:
        return f"{heading}\n⚠️ {(child.feedback or _message(child, 'no_response')).strip()}"
    if outcome == "BLOCKED" and (blocker := objective_blocker(child.data)):
        return f"{heading}\n{blocker}\n\n{(child.feedback or '').strip()}"
    return f"{heading}\n{(child.feedback or _message(child, 'empty_response')).strip()}"


# ─────────────────────────────────────────────────────────────────────────────
# Scheduler timeout and fan-in backstops
# ─────────────────────────────────────────────────────────────────────────────

async def resume_expired_awaits() -> None:
    """Fail expired open awaits and resume their parents.

    The generous deadline allows long peer plans while preventing permanent suspension.
    """
    now = datetime.now(timezone.utc)
    expired_parents: set[UUID] = set()
    for work in await _open_await_children():
        marker = await_marker(work) or {}
        deadline_raw = str(marker.get("deadline") or "")
        if not deadline_raw:
            continue
        try:
            deadline = datetime.fromisoformat(deadline_raw)
        except ValueError:
            deadline = now
        if deadline > now:
            continue
        peer = str(
            marker.get("peer_display")
            or marker.get("peer_user_id")
            or _message(work, "peer")
        )
        from app.work.workflow import WorkEvent, transition

        transition(work, WorkEvent.COORDINATION_FAILED)
        if marker.get("kind") == "process":
            work.feedback = render_prompt(
                t("process.await_timeout", _work_language(work)),
                label=marker.get("process_label") or peer,
                run_id=marker.get("run_id") or "?",
            )
        else:
            work.feedback = _message(work, "timeout", peer=peer)
        # Retain the expiration timestamp so a late answer can be relayed during the grace window.
        work.data = {**_data(work), TIMED_OUT_KEY: now.isoformat()}
        work_service.clear_pauses(work)  # Preserve timeout data while clearing pause reasons.
        await work_service.save(work)
        logger.info("ask_agent: await {} expired without a peer answer", work.id)
        if work.parent_id is not None:
            expired_parents.add(work.parent_id)

    for parent_id in expired_parents:
        await maybe_fan_in(parent_id)


async def resume_completed_await_parents() -> None:
    """Retry fan-in for suspended parents after concurrent completion races.

    Scanning suspended work_items is safe because ``maybe_fan_in`` is idempotent and
    ignores work_items without fresh awaits or with a human hold.
    """
    db = get_db()
    query = select(Work.id).where(
        Work.paused.is_(True),
        Work.status == WorkStatus.DISPATCH,
    )
    rows = (await db.execute(Work.histo_filter(query))).all()
    for (parent_id,) in rows:
        await maybe_fan_in(parent_id)


async def _open_await_children() -> list[Work]:
    """Return open suspended await children among live work_items."""
    db = get_db()
    query = select(Work).where(
        Work.paused.is_(True),
        Work.plan.is_(None),
        Work.parent_id.is_not(None),
    )
    rows: Sequence[Work] = (await db.execute(Work.histo_filter(query))).scalars().all()
    return [t for t in rows if await_marker(t) is not None]
