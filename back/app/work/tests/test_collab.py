from datetime import datetime, timedelta, timezone
import asyncio
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest

from app.work import collab, work_service
from app.work.models import Work, WorkStatus

_TERMINAL = (WorkStatus.SUCCESS, WorkStatus.ERROR)


def _work(**kw: Any) -> Work:
    defaults: dict[str, Any] = {
        "id": uuid4(),
        "label": "Work",
        "objective": "Objective",
        "status": WorkStatus.EXEC,
        "paused": False,
        "ai": False,
        "cost": 0.0,
        "effort": "standard",
        "auto_approve": False,
        "parent_id": None,
        "agent_id": 7,
        "data": None,
    }
    defaults.update(kw)
    return Work(**defaults)


def _await_child(parent_id: Any, peer: str, status: WorkStatus, **kw: Any) -> Work:
    """Build a wait child_work, open and suspended for non-terminal statuses, otherwise resolved."""
    open_ = status not in _TERMINAL
    data: dict[str, Any] = {
        collab.AWAIT_KEY: {"peer_user_id": peer, "peer_display": peer.title(), "room_id": "room-1"}
    }
    if open_:
        data["pause_reasons"] = [work_service.PAUSE_AWAIT]
    return _work(
        parent_id=parent_id,
        status=WorkStatus.DISPATCH if open_ else status,
        paused=open_,
        message_group_id="room-1",
        data=data,
        **kw,
    )


def _await_parent(**kw: Any) -> Work:
    """Requester paused on ``await`` with DISPATCH as its resume point."""
    data: dict[str, Any] = {"pause_reasons": [work_service.PAUSE_AWAIT]}
    data.update(kw.pop("data", None) or {})
    return _work(status=WorkStatus.DISPATCH, paused=True, data=data, **kw)


def test_same_label_results_keep_their_own_work_reference() -> None:
    parent_id = uuid4()
    first = _delegated_child(parent_id, WorkStatus.SUCCESS, label="Shared budget", feedback="First budget")
    second = _delegated_child(parent_id, WorkStatus.SUCCESS, label="Shared budget", feedback="Revised budget")
    for child, other in [(first, second), (second, first)]:
        rendered = collab._render_await_result(child)
        assert f"galaris://work/{child.id}" in rendered
        assert str(other.id) not in rendered
        assert child.feedback in rendered


@pytest.mark.asyncio
@pytest.mark.parametrize("wait_for_approval", [False, True])
async def test_wait_resume_and_finish_consumes_children_before_publishing_parent(db, monkeypatch, wait_for_approval):
    from app.agent import executor_service
    from app.agent.contracts import ExecutionResult
    parent = _work(agent_id=None, label="Coordinate synthetic budgets", plan={"steps": []})
    child = _delegated_child(parent.id, WorkStatus.EXEC, agent_id=None, label="Shared budget")
    db.add(parent)
    await db.flush()
    db.add(child)
    await db.commit()
    monkeypatch.setattr("app.work.runner.go_next", lambda *_args, **_kwargs: None)
    waiting = ExecutionResult(prompt="Coordinate", result="", success=False,
        schema_version="galaris.execution-result/v2",
        disposition="waiting_for_authorization" if wait_for_approval else "waiting_for_children",
        authorization_requests=[uuid4()] if wait_for_approval else [])
    await executor_service._update_work_after_execution(parent, waiting, base_cost=0)
    assert parent.status == WorkStatus.DISPATCH and parent.paused
    assert work_service.is_paused_for(parent, work_service.PAUSE_CHILD)
    assert work_service.is_paused_for(parent, work_service.PAUSE_APPROVAL) == wait_for_approval
    child.status = WorkStatus.SUCCESS
    child.feedback = "Synthetic budget saved."
    await work_service.save(child)
    original_publish = work_service.publish_updated
    async def observe_publish(work):
        if work.id == parent.id and not work.paused:
            # The scheduler sees both the ready parent and its consumed result together.
            await db.refresh(child)
            assert child.data[collab.FANNED_IN_KEY] is True
        await original_publish(work)
    monkeypatch.setattr(work_service, "publish_updated", observe_publish)
    await collab.resume_completed_await_parents()
    await db.refresh(parent)
    if wait_for_approval:
        assert work_service.is_paused_for(parent, work_service.PAUSE_APPROVAL)
        assert not work_service.is_paused_for(parent, work_service.PAUSE_CHILD)
        work_service.release(parent, work_service.PAUSE_APPROVAL)
        await work_service.save(parent)
    assert not parent.paused and parent.status == WorkStatus.DISPATCH
    assert f"galaris://work/{child.id}" in collab.collab_context(parent)
    assert "Synthetic budget saved." in collab.collab_context(parent)
    assert collab.collab_rounds(parent) == 1
    await collab.maybe_fan_in(parent.id)
    assert collab.collab_rounds(parent) == 1
    parent.status = WorkStatus.EXEC
    await work_service.save(parent)
    await executor_service._update_work_after_execution(
        parent, ExecutionResult(prompt="Consolidate", result="Consolidated budget saved.", success=True), base_cost=0,
    )
    assert parent.status == WorkStatus.SUCCESS and not parent.paused


@pytest.mark.asyncio
@pytest.mark.parametrize("revised", [False, True])
async def test_concurrent_fan_in_consumes_a_result_only_once(committed_database, monkeypatch, revised):
    from core.database import get_db_session
    parent = _await_parent(agent_id=None)
    child = _delegated_child(parent.id, WorkStatus.EXEC if revised else WorkStatus.SUCCESS,
                             agent_id=None, feedback="Synthetic budget")
    parent_id, child_id = parent.id, child.id
    scheduled = []
    monkeypatch.setattr("app.work.runner.go_next", lambda work_id, **_: scheduled.append(work_id))
    async with get_db_session() as db:
        db.add(parent)
        await db.flush()
        db.add(child)
        await db.commit()
        if revised:
            from app.work.amendment_service import amend_work
            await amend_work(work_id=parent.id, expected_revision=parent.revision,
                instruction="Use the revised budget.", disposition="AMEND_CURRENT", reason=None,
                source_kind="conversation_round", source_id="synthetic-round", idempotency_key="concurrent-amendment")
            child.status = WorkStatus.SUCCESS
    async def consume():
        async with get_db_session():
            await collab.maybe_fan_in(parent_id)
    await asyncio.wait_for(asyncio.gather(consume(), consume()), timeout=10)
    async with get_db_session() as db:
        parent = await db.get(Work, parent_id)
        child = await db.get(Work, child_id)
        assert collab.collab_rounds(parent) == 1
        assert collab.collab_context(parent).count(f"galaris://work/{child_id}") == 1
        assert child.data[collab.FANNED_IN_KEY] is True
        assert not parent.paused
        if revised:
            from app.work.models import WorkAmendment
            from sqlalchemy import select
            amendment = await db.scalar(select(WorkAmendment).where(WorkAmendment.work_id == parent_id))
            assert amendment.applied_at is not None
            assert parent.objective.count("Use the revised budget.") == 1
    assert scheduled == [parent_id]


# Correlation.

@pytest.mark.asyncio
async def test_is_open_exchange_matches_peer(monkeypatch: pytest.MonkeyPatch) -> None:
    parent = _work()
    child = _await_child(parent.id, "lyra", WorkStatus.PAUSE)
    monkeypatch.setattr(collab, "_open_awaits", AsyncMock(return_value=[child]))

    assert await collab.is_open_exchange(agent_id=7, room_id="room-1", peer_user_id="lyra") is True
    assert await collab.is_open_exchange(agent_id=7, room_id="room-1", peer_user_id="bob") is False


@pytest.mark.asyncio
async def test_awaited_for_incoming_returns_await(monkeypatch: pytest.MonkeyPatch) -> None:
    parent = _work()
    child = _await_child(parent.id, "lyra", WorkStatus.PAUSE)
    open_awaits = AsyncMock(return_value=[child])
    monkeypatch.setattr(collab, "_open_awaits", open_awaits)

    found = await collab.awaited_for_incoming(
        sender_agent_id=7,
        connection_id=19,
        room_id="room-1",
        recipient_user_id="lyra",
    )
    assert found is child
    open_awaits.assert_awaited_with(7, "room-1", 19)
    assert await collab.awaited_for_incoming(
        sender_agent_id=7,
        connection_id=19,
        room_id="room-1",
        recipient_user_id="other",
    ) is None


# Resolution when the peer work completes.

@pytest.mark.asyncio
@pytest.mark.parametrize("blocker", [None, "The input file is unavailable."])
async def test_resolve_from_peer_work_closes_await_with_result(
    monkeypatch: pytest.MonkeyPatch, blocker: str | None,
) -> None:
    parent_id = uuid4()
    await_id = uuid4()
    await_child = _await_child(parent_id, "lyra", WorkStatus.PAUSE, id=await_id)
    feedback = "Please provide the file." if blocker else "Here is my complete report."
    peer_work = _work(feedback=feedback, status=WorkStatus.SUCCESS,
                      data={collab.RESOLVES_KEY: str(await_id), "objective_blocker": blocker})

    monkeypatch.setattr(collab.work_service, "get_by_id", AsyncMock(return_value=await_child))
    monkeypatch.setattr(collab.work_service, "update", AsyncMock())
    fan_in = AsyncMock()
    monkeypatch.setattr(collab, "maybe_fan_in", fan_in)

    await collab.resolve_from_peer_work(peer_work)

    assert await_child.status == WorkStatus.SUCCESS
    assert await_child.feedback == feedback
    assert (await_child.data or {})[collab.RESOLVED_BY_KEY] == str(peer_work.id)
    rendered = collab._render_await_result(await_child)
    if blocker:
        assert "BLOCKED" in rendered
        assert blocker in rendered
    else:
        assert "SUCCESS" in rendered
    fan_in.assert_awaited_once_with(parent_id)


@pytest.mark.asyncio
async def test_resolve_from_peer_work_marks_error_on_peer_failure(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    await_id = uuid4()
    await_child = _await_child(uuid4(), "lyra", WorkStatus.PAUSE, id=await_id)
    peer_work = _work(status=WorkStatus.ERROR, lease_token=uuid4(),
                      data={collab.RESOLVES_KEY: str(await_id)})

    monkeypatch.setattr(collab.work_service, "get_by_id", AsyncMock(return_value=await_child))
    monkeypatch.setattr(collab.work_service, "update", AsyncMock())
    monkeypatch.setattr(collab, "maybe_fan_in", AsyncMock())

    await collab.resolve_from_peer_work(peer_work)
    assert await_child.status == WorkStatus.DISPATCH and await_child.paused
    assert collab.RESOLVED_BY_KEY not in (await_child.data or {})

    # A failed attempt cannot answer the peer while a scheduler retry is possible.
    peer_work.lease_token = None
    await collab.resolve_from_peer_work(peer_work)
    assert await_child.status == WorkStatus.ERROR


@pytest.mark.asyncio
async def test_resolve_from_peer_work_noop_without_stamp(monkeypatch: pytest.MonkeyPatch) -> None:
    get_by_id = AsyncMock()
    monkeypatch.setattr(collab.work_service, "get_by_id", get_by_id)
    await collab.resolve_from_peer_work(_work(status=WorkStatus.SUCCESS))
    get_by_id.assert_not_awaited()


# ── Fan-in ───────────────────────────────────────────────────────────────────

@pytest.mark.asyncio
@pytest.mark.parametrize("pending_status", [WorkStatus.PAUSE, WorkStatus.ERROR])
async def test_maybe_fan_in_waits_until_all_terminal(
    monkeypatch: pytest.MonkeyPatch, pending_status: WorkStatus,
) -> None:
    parent = _await_parent()
    done = _await_child(parent.id, "lyra", WorkStatus.SUCCESS, feedback="CR Lyra")
    pending = _await_child(parent.id, "bob", pending_status,
                           lease_token=uuid4() if pending_status == WorkStatus.ERROR else None)
    monkeypatch.setattr(collab.work_service, "get_by_id", AsyncMock(return_value=parent))
    monkeypatch.setattr(collab.work_service, "get_children", AsyncMock(return_value=[done, pending]))
    update = AsyncMock()
    monkeypatch.setattr(collab.work_service, "update", update)

    await collab.maybe_fan_in(parent.id)
    assert parent.paused is True  # One wait remains open, so the parent stays paused.
    update.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("status", [WorkStatus.SUCCESS, WorkStatus.ERROR])
async def test_maybe_fan_in_never_reopens_terminal_parent(
    monkeypatch: pytest.MonkeyPatch,
    status: WorkStatus,
) -> None:
    parent = _work(
        status=status,
        paused=True,
        data={"pause_reasons": [work_service.PAUSE_AWAIT]},
    )
    get_children = AsyncMock()
    monkeypatch.setattr(collab.work_service, "get_by_id", AsyncMock(return_value=parent))
    monkeypatch.setattr(collab.work_service, "get_children", get_children)
    monkeypatch.setattr(collab.work_service, "update", AsyncMock())

    await collab.maybe_fan_in(parent.id)

    assert parent.status == status
    assert parent.paused is True
    get_children.assert_not_awaited()


@pytest.mark.asyncio
async def test_maybe_fan_in_reexecutes_and_counts_round(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("app.work.amendment_service.apply_pending_amendments", AsyncMock(return_value=False))
    parent = _await_parent(data={collab.ROUNDS_KEY: 1, "language": "en"})
    c1 = _await_child(parent.id, "lyra", WorkStatus.SUCCESS, feedback="CR Lyra")
    c2 = _await_child(parent.id, "bob", WorkStatus.ERROR, feedback="no response")
    monkeypatch.setattr(collab.work_service, "get_by_id", AsyncMock(return_value=parent))
    monkeypatch.setattr(collab.work_service, "get_children", AsyncMock(return_value=[c1, c2]))
    monkeypatch.setattr(collab.work_service, "update", AsyncMock())
    recorder = _CallRecorder()
    monkeypatch.setattr("app.work.runner.go_next", recorder)

    await collab.maybe_fan_in(parent.id)

    assert parent.status == WorkStatus.DISPATCH
    assert parent.paused is False  # Folded wait releases the suspension.
    assert parent.data is not None
    ctx = parent.data[collab.COLLAB_CONTEXT_KEY]
    assert "CR Lyra" in ctx
    assert "⚠️" in ctx  # Bob's failure is reported as a problem.
    assert "Do not repeat or delegate requests" in ctx
    assert parent.data[collab.ROUNDS_KEY] == 2
    assert recorder.called_with == parent.id


# ── Filets scheduler ─────────────────────────────────────────────────────────

@pytest.mark.asyncio
async def test_resume_expired_awaits_fails_stale_and_fans_in(monkeypatch: pytest.MonkeyPatch) -> None:
    parent_id = uuid4()
    past = (datetime.now(timezone.utc) - timedelta(minutes=1)).isoformat()
    future = (datetime.now(timezone.utc) + timedelta(hours=1)).isoformat()
    expired = _await_child(parent_id, "lyra", WorkStatus.PAUSE)
    expired.data = {collab.AWAIT_KEY: {"peer_display": "Lyra", "deadline": past}}
    fresh = _await_child(uuid4(), "bob", WorkStatus.PAUSE)
    fresh.data = {collab.AWAIT_KEY: {"peer_display": "Bob", "deadline": future}}

    monkeypatch.setattr(collab, "_open_await_children", AsyncMock(return_value=[expired, fresh]))
    monkeypatch.setattr(collab.work_service, "update", AsyncMock())
    fan_in = AsyncMock()
    monkeypatch.setattr(collab, "maybe_fan_in", fan_in)

    await collab.resume_expired_awaits()

    assert expired.status == WorkStatus.ERROR
    assert "Lyra" in (expired.feedback or "")
    assert collab.TIMED_OUT_KEY in (expired.data or {})  # Timestamped for late catch-up.
    assert fresh.paused is True  # Not expired, so it remains suspended.
    fan_in.assert_awaited_once_with(parent_id)


# Late response from a peer after expiration.

@pytest.mark.asyncio
async def test_timed_out_await_for_late_reply_matches_within_grace(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    now = datetime.now(timezone.utc)

    def _s(**data_extra: Any) -> Work:
        data = {collab.AWAIT_KEY: {"peer_user_id": "lyra", "peer_display": "Lyra"}}
        data.update(data_extra)
        return _work(message_group_id="room-1", data=data)

    recent = _s(**{collab.TIMED_OUT_KEY: now.isoformat()})
    too_old = _s(**{collab.TIMED_OUT_KEY: (now - timedelta(
        seconds=collab.LATE_ANSWER_GRACE_SECONDS + 60)).isoformat()})
    already_done = _s(**{collab.TIMED_OUT_KEY: now.isoformat(), collab.COMPLEMENT_SENT_KEY: True})
    not_expired = _await_child(uuid4(), "lyra", WorkStatus.PAUSE)  # Open, without timed_out.

    rows = [too_old, already_done, not_expired, recent]
    result = SimpleNamespace(scalars=lambda: SimpleNamespace(all=lambda: rows))
    monkeypatch.setattr(collab, "get_db", lambda: SimpleNamespace(execute=AsyncMock(return_value=result)))

    found = await collab.timed_out_await_for_late_reply(
        agent_id=7, room_id="room-1", peer_user_id="lyra")
    assert found is recent  # Only a recent, expired, incomplete wait matches.
    other = await collab.timed_out_await_for_late_reply(
        agent_id=7, room_id="room-1", peer_user_id="bob")
    assert other is None  # Different peer.


@pytest.mark.asyncio
async def test_relay_late_answer_notifies_requester_once(monkeypatch: pytest.MonkeyPatch) -> None:
    parent = _work(message_group_id="nicolas-room", message_platform="talk")
    s = _work(parent_id=parent.id, objective="Are you joining us for lunch?",
              data={collab.AWAIT_KEY: {"peer_user_id": "lyra"}, collab.TIMED_OUT_KEY: "x"})
    monkeypatch.setattr(collab.work_service, "get_by_id", AsyncMock(return_value=parent))
    update = AsyncMock()
    monkeypatch.setattr(collab.work_service, "update", update)

    sent: list[tuple[str, str]] = []

    class _Msgr:
        async def send_to_room(self, room: str, text: str) -> None:
            sent.append((room, text))

    import app.messenger as messenger_mod
    monkeypatch.setattr(messenger_mod, "resolve_work_messaging",
                        AsyncMock(return_value=(_Msgr(), "self")))

    await collab.relay_late_answer(s, "Yes, I am coming!", "Lyra")

    assert sent and sent[0][0] == "nicolas-room"           # Relayed to the requester's room.
    assert "Lyra" in sent[0][1] and "Yes, I am coming" in sent[0][1]
    assert (s.data or {}).get(collab.COMPLEMENT_SENT_KEY) is True  # anti-double
    update.assert_awaited()

    # A deleted parent prevents relaying.
    sent.clear()
    gone = _work(message_group_id="nicolas-room", message_platform="talk")
    gone.soft_delete()
    monkeypatch.setattr(collab.work_service, "get_by_id", AsyncMock(return_value=gone))
    await collab.relay_late_answer(s, "answer", "Lyra")
    assert sent == []


# Fast-peer race: the wait resolves before the initial run ends.

def _fanned(child: Work) -> Work:
    child.data = {**(child.data or {}), collab.FANNED_IN_KEY: True}
    return child


@pytest.mark.asyncio
async def test_has_unsynthesized_children_covers_resolved_but_unfanned(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    parent = _work()
    # An open wait is not synthesized.
    monkeypatch.setattr(
        collab.work_service, "get_children",
        AsyncMock(return_value=[_await_child(parent.id, "lyra", WorkStatus.PAUSE)]),
    )
    assert await collab.has_unsynthesized_children(parent.id) is True
    # A resolved but not-yet-folded wait from a fast peer is still not synthesized. This is the
    # exact case that has_pending_awaits previously missed.
    monkeypatch.setattr(
        collab.work_service, "get_children",
        AsyncMock(return_value=[_await_child(parent.id, "lyra", WorkStatus.SUCCESS)]),
    )
    assert await collab.has_unsynthesized_children(parent.id) is True
    # A resolved and folded wait is synthesized, leaving nothing blocked.
    monkeypatch.setattr(
        collab.work_service, "get_children",
        AsyncMock(return_value=[_fanned(_await_child(parent.id, "lyra", WorkStatus.SUCCESS))]),
    )
    assert await collab.has_unsynthesized_children(parent.id) is False


# Delegated work_run child_work_items using the call-stack model.

def _delegated_child(parent_id: Any, status: WorkStatus, **kw: Any) -> Work:
    """A delegated work_run child_work has delegated but no await_marker."""
    return _work(parent_id=parent_id, status=status,
                 data={work_service.DELEGATED_KEY: True}, **kw)


@pytest.mark.asyncio
async def test_suspend_on_pending_children_uses_child_reason(monkeypatch: pytest.MonkeyPatch) -> None:
    parent = _work(status=WorkStatus.EXEC)
    child = _delegated_child(parent.id, WorkStatus.EXEC)
    monkeypatch.setattr(collab.work_service, "get_children", AsyncMock(return_value=[child]))

    suspended = await collab.suspend_on_pending_children(parent)

    assert suspended is True
    assert parent.status == WorkStatus.DISPATCH  # Resume by re-executing.
    assert work_service.is_paused_for(parent, work_service.PAUSE_CHILD) is True
    assert work_service.is_paused_for(parent, work_service.PAUSE_AWAIT) is False


@pytest.mark.asyncio
async def test_suspend_on_pending_children_recovers_parent_after_stream_failure(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    parent = _work(status=WorkStatus.EXEC, feedback="Client disconnected during streaming")
    await_child = _await_child(parent.id, "orion", WorkStatus.SUCCESS, feedback="vert fluo")
    delegated_child = _delegated_child(
        parent.id,
        WorkStatus.SUCCESS,
        feedback="color not provided",
    )
    monkeypatch.setattr(
        collab.work_service,
        "get_children",
        AsyncMock(return_value=[await_child, delegated_child]),
    )

    suspended = await collab.suspend_on_pending_children(parent)

    assert suspended is True
    assert parent.status == WorkStatus.DISPATCH
    assert work_service.is_paused_for(parent, work_service.PAUSE_AWAIT) is True
    assert work_service.is_paused_for(parent, work_service.PAUSE_CHILD) is True


@pytest.mark.asyncio
async def test_maybe_fan_in_resumes_on_delegated_child(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("app.work.amendment_service.apply_pending_amendments", AsyncMock(return_value=False))
    parent = _work(status=WorkStatus.DISPATCH, paused=True, data={"pause_reasons": ["child"]})
    child = _delegated_child(parent.id, WorkStatus.SUCCESS, feedback="deliverable ready")
    monkeypatch.setattr(collab.work_service, "get_by_id", AsyncMock(return_value=parent))
    monkeypatch.setattr(collab.work_service, "get_children", AsyncMock(return_value=[child]))
    monkeypatch.setattr(collab.work_service, "update", AsyncMock())
    recorder = _CallRecorder()
    monkeypatch.setattr("app.work.runner.go_next", recorder)

    await collab.maybe_fan_in(parent.id)

    assert parent.status == WorkStatus.DISPATCH
    assert parent.paused is False  # Child suspension released; the work item is runnable.
    assert parent.data is not None
    assert "deliverable ready" in parent.data[collab.COLLAB_CONTEXT_KEY]
    assert collab._is_fanned_in(child) is True
    assert recorder.called_with == parent.id


@pytest.mark.asyncio
async def test_maybe_fan_in_marks_awaits_and_is_idempotent(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr("app.work.amendment_service.apply_pending_amendments", AsyncMock(return_value=False))
    parent = _await_parent()
    child = _await_child(parent.id, "lyra", WorkStatus.SUCCESS, feedback="CR Lyra")
    monkeypatch.setattr(collab.work_service, "get_by_id", AsyncMock(return_value=parent))
    monkeypatch.setattr(collab.work_service, "get_children", AsyncMock(return_value=[child]))
    monkeypatch.setattr(collab.work_service, "update", AsyncMock())
    recorder = _CallRecorder()
    monkeypatch.setattr("app.work.runner.go_next", recorder)

    await collab.maybe_fan_in(parent.id)

    # First pass: re-execute and stamp the folded wait.
    assert parent.status == WorkStatus.DISPATCH
    assert parent.paused is False
    assert collab._is_fanned_in(child) is True
    assert recorder.called_with == parent.id

    # Second pass for the backstop/fast-peer case: it is suspended again, but the wait is already
    # folded, so there is no new execution.
    work_service.suspend(parent, work_service.PAUSE_AWAIT)
    recorder.called_with = None
    await collab.maybe_fan_in(parent.id)
    assert parent.paused is True
    assert recorder.called_with is None


class _CallRecorder:
    def __init__(self) -> None:
        self.called_with: Any = None

    def __call__(self, work_id: Any, *args: Any, **kwargs: Any) -> None:
        self.called_with = work_id
