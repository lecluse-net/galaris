import asyncio
from datetime import datetime, timedelta, timezone
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from sqlalchemy import select

from core.database import get_db_session
from app.agent.contracts import HarnessCancellationReceipt
from app.work import replacement, scheduler, work_service
from app.work.models import Work, WorkAttempt, WorkStatus


def work(**values):
    return Work(id=uuid4(), label="Report", objective="<p>Prepare report.</p>",
                status=values.pop("status", WorkStatus.CREATE), **values)


@pytest.mark.asyncio
async def test_queued_replacement_is_durable_idempotent_and_preserves_other_holds(committed_database, monkeypatch):
    monkeypatch.setattr(scheduler, "wake", lambda *_: None)
    async with get_db_session() as db:
        original = work(data={"receipt": "delivered"})
        independent = work()
        db.add_all([original, independent])
        await db.flush()
        original_id, revision = original.id, original.revision
    async with get_db_session() as db:
        successor = work()
        accepted = await replacement.prepare_replacement(successor, predecessor_id=original_id,
            expected_revision=revision, action_key="replace-once")
        assert accepted is successor and successor.paused
        successor_id = successor.id
    # A new worker replays the admission, then recovers from the durable queue.
    async with get_db_session() as db:
        replay = await replacement.prepare_replacement(work(), predecessor_id=original_id,
            expected_revision=revision, action_key="replace-once")
        assert replay.id == successor_id
        work_service.suspend(replay, "user")
    async with get_db_session():
        await replacement.reconcile_replacements()
        await replacement.reconcile_replacements()
    async with get_db_session() as db:
        successor = await db.get(Work, successor_id)
        original = await db.get(Work, original_id)
        assert replacement.replacement_state(successor)["state"] == "confirmed"
        assert work_service.pause_reasons(successor) == ["user"]
        assert original.status == WorkStatus.ERROR and original.data["receipt"] == "delivered"
        assert (await db.get(Work, independent.id)).status == WorkStatus.CREATE
        assert len(list(await db.scalars(select(Work)))) == 3


@pytest.mark.asyncio
@pytest.mark.parametrize("change", ["none", "late_child", "new_run", "deleted"])
async def test_coordinated_replacement_waits_for_every_descendant_and_freezes_tree(db, monkeypatch, change):
    monkeypatch.setattr(scheduler, "wake", lambda *_: None)
    run_id, lease = uuid4(), uuid4()
    root = work(status=WorkStatus.PLAN)
    unrelated = work()
    db.add_all([root, unrelated])
    await db.flush()
    child = work(parent_id=root.id, status=WorkStatus.EXEC, lease_token=lease,
        lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=1),
        data={"_agent_run_identity": {"driver_code": "synthetic-remote", "request_run_id": str(run_id)}})
    db.add(child)
    await db.commit()
    successor = await replacement.prepare_replacement(work(), predecessor_id=root.id,
        expected_revision=root.revision, action_key="tree-once", coordinate_descendants=True)
    await db.commit()
    assert child.status == WorkStatus.ERROR and unrelated.status == WorkStatus.CREATE
    remote = AsyncMock(return_value=HarnessCancellationReceipt(run_id=run_id, scope="remote", state="requested"))
    monkeypatch.setattr(replacement, "cancel_agent_run", remote)
    await replacement.reconcile_replacements()
    assert successor.paused
    child.lease_token = child.lease_expires_at = None
    await db.commit()
    await replacement.reconcile_replacements()
    assert successor.paused  # Slot release is insufficient without the remote receipt.
    remote.return_value = HarnessCancellationReceipt(run_id=run_id, scope="remote", state="confirmed")
    if change == "late_child":
        db.add(work(parent_id=root.id))
    elif change == "new_run":
        child.data = {"_agent_run_identity": {"driver_code": "synthetic-remote", "request_run_id": str(uuid4())}}
    elif change == "deleted":
        child.soft_delete()
    await db.commit()
    calls = remote.await_count
    await replacement.reconcile_replacements()
    await db.refresh(successor)
    assert replacement.replacement_state(successor)["state"] == ("confirmed" if change == "none" else "conflict")
    if change != "none":
        assert successor.paused and remote.await_count == calls
    assert unrelated.status == WorkStatus.CREATE


@pytest.mark.asyncio
@pytest.mark.parametrize("state", ["requested", "unknown", "confirmed"])
async def test_remote_replacement_requires_confirmed_stop_and_released_lease(db, monkeypatch, state):
    run_id, token = uuid4(), uuid4()
    original = work(status=WorkStatus.EXEC, lease_token=token,
        lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=1),
        data={"_agent_run_identity": {"driver_code": "remote", "request_run_id": str(run_id)}})
    db.add(original)
    await db.commit()
    successor = work()
    await replacement.prepare_replacement(successor, predecessor_id=original.id,
        expected_revision=original.revision, action_key="one")
    await db.commit()
    control = AsyncMock(return_value=HarnessCancellationReceipt(run_id=run_id, scope="remote", state=state))
    monkeypatch.setattr(replacement, "cancel_agent_run", control)
    monkeypatch.setattr(scheduler, "wake", lambda *_: None)
    await replacement.reconcile_replacements()
    assert successor.paused  # A remote receipt alone cannot release the local worker's slot.
    original.lease_token = None
    original.lease_expires_at = None
    await db.commit()
    await replacement.reconcile_replacements()
    await db.refresh(successor)
    assert replacement.replacement_pending(successor) is (state != "confirmed")
    assert successor.paused is (state != "confirmed")


@pytest.mark.asyncio
async def test_hermes_replacement_recovers_remote_stop_after_restart(committed_database, monkeypatch):
    """Real facade, driver, persistence and HTTP client; only the remote server is replaced."""
    from functools import partial
    import httpx
    from app.agent import run_control
    from bridge.hermes import client, executor

    run_id, token = uuid4(), uuid4()
    target = client.HermesTarget("http://synthetic-hermes/v1", "synthetic-key", "test-model")
    checkpoint_target = executor._cancellation_target(target)
    assert checkpoint_target["api_key"] != target.api_key
    remote = {"run_id": "original-remote-run", "status": "running"}
    posts = []

    def handle(request):
        assert request.url.host == "synthetic-hermes"
        assert request.headers["Authorization"] == "Bearer synthetic-key"
        if request.method == "POST":
            posts.append(str(request.url))
            return httpx.Response(200, json={**remote, "status": "stopping"})
        return httpx.Response(200, json=remote)

    monkeypatch.setattr(client.httpx, "AsyncClient", partial(httpx.AsyncClient, transport=httpx.MockTransport(handle)))
    monkeypatch.setattr(scheduler, "wake", lambda *_: None)
    async with get_db_session() as db:
        original = work(status=WorkStatus.EXEC, lease_token=token,
            lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=1), data={
                "_agent_run_identity": {"driver_code": "hermes", "request_run_id": str(run_id)},
                "_agent_run_checkpoint": {"request_run_id": str(run_id), "driver_code": "hermes",
                    "runtime_run_id": remote["run_id"], "status": "running",
                    "data": {"execution_strategy": "direct", "cancellation_target": checkpoint_target}},
            })
        db.add(original)
        await db.flush()
        original_id, revision = original.id, original.revision
    async with get_db_session():
        successor = await replacement.prepare_replacement(work(), predecessor_id=original_id,
            expected_revision=revision, action_key="restart-once")
        successor_id = successor.id
    # No process-local run registration survives. Reconciliation must use the saved endpoint.
    assert run_id not in executor._ACTIVE_RUNS
    async with get_db_session():
        await replacement.reconcile_replacements()
    assert len(posts) == 1
    async with get_db_session() as db:
        original = await db.get(Work, original_id)
        original.lease_token = None
        original.lease_expires_at = None
    remote.update(status="cancelled", execution_stopped=False)
    run_control._receipts.pop(("hermes", run_id), None)
    async with get_db_session():
        await replacement.reconcile_replacements()
    async with get_db_session() as db:
        successor = await db.get(Work, successor_id)
        assert replacement.replacement_pending(successor)
        work_service.suspend(successor, "user")
    remote["execution_stopped"] = True
    run_control._receipts.pop(("hermes", run_id), None)
    async with get_db_session():
        await replacement.reconcile_replacements()
    async with get_db_session() as db:
        successor = await db.get(Work, successor_id)
        assert replacement.replacement_state(successor)["state"] == "confirmed"
        assert work_service.pause_reasons(successor) == ["user"]


@pytest.mark.asyncio
@pytest.mark.parametrize("blocker", ["scope", "revision", "child", "process", "leased_child", "grandchild"])
async def test_replacement_conflict_never_stops_or_creates_work(db, blocker):
    original = work(message_group_id="room-a")
    db.add(original)
    await db.flush()
    if blocker == "child":
        db.add(work(parent_id=original.id))
    if blocker == "leased_child":
        db.add(work(parent_id=original.id, status=WorkStatus.ERROR, lease_token=uuid4()))
    if blocker == "grandchild":
        child = work(parent_id=original.id, status=WorkStatus.SUCCESS)
        db.add(child)
        await db.flush()
        db.add(work(parent_id=child.id))
    if blocker == "process":
        original.data = {"awaiting_reply": {"kind": "process"}}
    await db.commit()
    count = len(list(await db.scalars(select(Work))))
    successor = work(message_group_id="room-b" if blocker == "scope" else "room-a")
    with pytest.raises(work_service.WorkConflictError):
        await replacement.prepare_replacement(successor, predecessor_id=original.id,
            expected_revision=original.revision - (1 if blocker == "revision" else 0), action_key="one")
    assert original.status == WorkStatus.CREATE
    assert len(list(await db.scalars(select(Work)))) == count


@pytest.mark.asyncio
@pytest.mark.parametrize("change", ["scope", "restart", "new_run", "child", "process"])
async def test_replacement_does_not_follow_a_changed_predecessor(db, monkeypatch, change):
    original = work(message_group_id="room-a")
    db.add(original)
    await db.commit()
    successor = await replacement.prepare_replacement(work(message_group_id="room-a"),
        predecessor_id=original.id, expected_revision=original.revision, action_key="one")
    await db.commit()
    if change == "scope":
        original.message_group_id = "room-b"
    elif change == "restart":
        original.status = WorkStatus.CREATE
    elif change == "child":
        db.add(work(parent_id=original.id))
    elif change == "process":
        original.data = {**original.data, "awaiting_reply": {"kind": "process"}}
    else:
        original.data = {**original.data, "_agent_run_identity": {
            "driver_code": "remote", "request_run_id": str(uuid4())}}
    await db.commit()
    control = AsyncMock()
    monkeypatch.setattr(replacement, "cancel_agent_run", control)
    await replacement.reconcile_replacements()
    assert successor.paused
    assert replacement.replacement_state(successor)["state"] == "conflict"
    control.assert_not_called()


@pytest.mark.asyncio
async def test_removing_pause_cannot_bypass_pending_replacement(db, monkeypatch):
    from app.agent.models import Agent, Title
    import app.agent as agent_domain

    title = Title(label="Replacement owner", gender="X")
    db.add(title)
    await db.flush()
    owner = Agent(title_id=title.id, first_name="Queue", last_name="Owner",
                  code=f"replacement-{uuid4().hex}")
    db.add(owner)
    await db.flush()
    original = work(agent_id=owner.id)
    db.add(original)
    await db.commit()
    successor = await replacement.prepare_replacement(work(agent_id=owner.id),
        predecessor_id=original.id, expected_revision=original.revision, action_key="one")
    work_service.clear_pauses(successor)
    successor.status = WorkStatus.DISPATCH
    await db.commit()
    monkeypatch.setattr(agent_domain, "max_parallel_work_items_for_agent", AsyncMock(return_value=None))
    with pytest.raises(scheduler.InlineClaimUnavailable):
        await scheduler.claim_inline_execution(successor.id)
    assert successor.lease_token is None
    assert successor.attempt_count == 0


@pytest.mark.asyncio
async def test_cancelled_worker_waits_for_command_commit_before_recording_stop(committed_database):
    token = uuid4()
    async with get_db_session() as db:
        original = work(status=WorkStatus.ERROR, lease_token=token)
        db.add(original)
        await db.flush()
        identifier = original.id
        attempt = WorkAttempt(work_id=identifier, attempt_number=1, phase="EXEC",
            status="CLAIMED", lease_token=token, worker_id="old")
        db.add(attempt)
    entered = asyncio.Event()
    async def release():
        entered.set()
        await scheduler._release_cancelled_claim(identifier, token)
    async with get_db_session() as db:
        await db.scalar(select(Work).where(Work.id == identifier).with_for_update())
        pending = asyncio.create_task(release())
        await entered.wait()
        await db.commit()
    await asyncio.wait_for(pending, 3)
    async with get_db_session() as db:
        original = await db.get(Work, identifier)
        attempt = await db.scalar(select(WorkAttempt).where(WorkAttempt.work_id == identifier))
        assert original.lease_token is None
        assert attempt.status == "CANCELLED"
        assert attempt.data["local_execution_stopped"] is True


@pytest.mark.asyncio
async def test_work_heartbeat_cannot_resurrect_an_expired_owner(db):
    token = uuid4()
    expired = datetime.now(timezone.utc) - timedelta(seconds=1)
    original = work(lease_token=token, lease_expires_at=expired)
    db.add(original)
    await db.commit()
    assert not await scheduler._renew_lease(original.id, token)
    await db.refresh(original)
    assert original.lease_expires_at == expired


@pytest.mark.asyncio
@pytest.mark.parametrize("accepted_terminal", [False, True])
async def test_a_failed_run_event_is_not_itself_stop_evidence(db, monkeypatch, accepted_terminal):
    run_id, attempt_id = uuid4(), uuid4()
    original = work(status=WorkStatus.ERROR, data={"_agent_run_identity": {
        "driver_code": "remote-test", "request_run_id": str(run_id), "attempt_id": str(attempt_id)}})
    db.add(original)
    await db.flush()
    db.add(WorkAttempt(id=attempt_id, work_id=original.id, attempt_number=1, phase="EXEC",
        status="ERROR", worker_id="old", lease_token=uuid4(), finished_at=datetime.now(timezone.utc),
        data={"agent_events": [{"kind": "run.failed", "identity": {"run_id": str(run_id)},
            "payload": {"execution_stopped": True} if accepted_terminal else {}}]}))
    await db.commit()
    successor = await replacement.prepare_replacement(work(), predecessor_id=original.id,
        expected_revision=original.revision, action_key="one")
    await db.commit()
    monkeypatch.setattr(replacement, "cancel_agent_run", AsyncMock(return_value=HarnessCancellationReceipt(
        run_id=run_id, scope="remote", state="requested")))
    monkeypatch.setattr(scheduler, "wake", lambda *_: None)
    await replacement.reconcile_replacements()
    assert successor.paused is (not accepted_terminal)


@pytest.mark.asyncio
async def test_local_successor_waits_for_cleanup_and_survives_worker_restart(committed_database, monkeypatch):
    token, run_id, attempt_id = uuid4(), uuid4(), uuid4()
    entered, cleaning, finish_cleanup = asyncio.Event(), asyncio.Event(), asyncio.Event()
    async def action(*_):
        entered.set()
        try:
            await asyncio.Event().wait()
        finally:
            cleaning.set()
            await finish_cleanup.wait()
    monkeypatch.setattr(scheduler, "_run_action", action)
    monkeypatch.setattr(scheduler, "wake", lambda *_: None)
    control = AsyncMock(return_value=HarnessCancellationReceipt(run_id=run_id, scope="local", state="unknown"))
    monkeypatch.setattr(replacement, "cancel_agent_run", control)
    async with get_db_session() as db:
        original = work(status=WorkStatus.EXEC, lease_token=token,
            lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=1),
            data={"_agent_run_identity": {"driver_code": "embedded-test", "local_interrupt": True,
                  "request_run_id": str(run_id), "attempt_id": str(attempt_id)}})
        db.add(original)
        await db.flush()
        original_id = original.id
        db.add(WorkAttempt(id=attempt_id, work_id=original_id, attempt_number=1,
            phase="EXEC", status="CLAIMED", lease_token=token, worker_id="local"))
    worker = asyncio.create_task(scheduler._run_claimed_action(original_id, WorkStatus.EXEC, token))
    monkeypatch.setitem(scheduler._running, original_id, worker)
    try:
        await asyncio.wait_for(entered.wait(), 3)
        async with get_db_session() as db:
            original = await db.get(Work, original_id)
            successor = await replacement.prepare_replacement(work(), predecessor_id=original_id,
                expected_revision=original.revision, action_key="once")
            successor_id = successor.id
        await asyncio.wait_for(cleaning.wait(), 3)
        async with get_db_session() as db:
            await replacement.reconcile_replacements()
            assert (await db.get(Work, successor_id)).paused
        finish_cleanup.set()
        with pytest.raises(asyncio.CancelledError):
            await asyncio.wait_for(worker, 3)
        # No live registry or process-local cancellation receipt is needed for recovery.
        async with get_db_session() as db:
            await replacement.reconcile_replacements()
            successor = await db.get(Work, successor_id)
            assert not successor.paused
            assert replacement.replacement_state(successor)["state"] == "confirmed"
            assert (await db.get(WorkAttempt, attempt_id)).data["local_execution_stopped"] is True
    finally:
        finish_cleanup.set()
        worker.cancel()
        await asyncio.gather(worker, return_exceptions=True)
