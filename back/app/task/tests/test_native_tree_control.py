"""Verify atomic control of Task trees and fencing of committed stop signals."""

import asyncio
from datetime import datetime, timedelta, timezone
from unittest.mock import Mock
from uuid import uuid4

import pytest
from sqlalchemy import select, text, update

from app.task import native_outcome, native_tree, scheduler, task_service
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_budget import _agents
from core.database import NativePostgresError, get_db_session


@pytest.mark.asyncio
async def test_tree_controls_roll_back_as_a_unit_and_revalidate_observed_assignment(inference_db):
    assert native_tree.supported()
    db = inference_db
    first, _, third = await _agents(db)
    root = Task(label="Synthetic authorized tree", agent_id=first.id, status=TaskStatus.PLAN)
    db.add(root)
    await db.flush()
    child = Task(label="Synthetic rejected child", parent_id=root.id, status=TaskStatus.DISPATCH,
                 data={"durable_receipt": "keep"})
    db.add(child)
    await db.execute(text("""
        CREATE FUNCTION synthetic_reject_pause() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF OLD.label = 'Synthetic rejected child' THEN
                RAISE EXCEPTION 'synthetic descendant write rejected';
            END IF;
            RETURN NEW;
        END;
        $$;
    """))
    await db.execute(text("""
        CREATE TRIGGER synthetic_reject_pause BEFORE UPDATE ON tasks
        FOR EACH ROW EXECUTE FUNCTION synthetic_reject_pause()
    """))
    await db.commit()
    versions = root.revision, child.revision
    with pytest.raises(NativePostgresError, match="synthetic descendant write rejected"):
        await task_service.pause_tree(root.id)
    await db.refresh(root)
    await db.refresh(child)
    assert not root.paused and not child.paused and (root.revision, child.revision) == versions
    await db.execute(text("DROP TRIGGER synthetic_reject_pause ON tasks"))
    await db.commit()

    # A Chat caller must not mutate a Task after its authorized assignment changed.
    async with get_db_session() as reassigned:
        await reassigned.execute(update(Task).where(Task.id == root.id).values(agent_id=third.id))
    assert root.agent_id == first.id
    assert await task_service.pause_tree(root.id, observed=root) is None
    await db.refresh(root)
    assert root.agent_id == third.id and not root.paused
    await task_service.pause_tree(root.id, observed=root)
    await db.refresh(child)
    assert root.paused and child.paused and child.data["durable_receipt"] == "keep"


@pytest.mark.asyncio
async def test_late_pause_signal_does_not_cancel_the_new_worker_after_resume(inference_db, monkeypatch):
    assert native_tree.supported()
    db = inference_db
    agent, *_ = await _agents(db)
    lease = uuid4()
    task = Task(label="Synthetic interrupt race", status=TaskStatus.EXEC, agent_id=agent.id,
                attempt_count=1, lease_token=lease, lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5))
    db.add(task)
    await db.flush()
    db.add(TaskAttempt(task_id=task.id, attempt_number=1, phase=TaskStatus.DISPATCH.value,
                       worker_id="synthetic original worker", lease_token=lease))
    await db.commit()
    task_id = task.id
    stop_committed = asyncio.Event()
    release_ack = asyncio.Event()
    decode = native_tree._reply

    async def hold_pause_ack(process):
        response = await decode(process)
        if response.stops:
            stop_committed.set()
            await release_ack.wait()
        return response

    cancel = Mock(return_value=True)
    monkeypatch.setattr(scheduler, "cancel", cancel)
    monkeypatch.setattr(scheduler, "_running_leases", {task_id: lease})
    monkeypatch.setattr(native_tree, "_reply", hold_pause_ack)

    async def pause():
        async with get_db_session():
            return await task_service.pause_tree(task_id)

    operation = asyncio.create_task(pause())
    try:
        await asyncio.wait_for(stop_committed.wait(), 10)
        await db.refresh(task)
        assert task.paused and task.cancel_requested and task.lease_token == lease
        assert task.status == TaskStatus.DISPATCH
        assert not await scheduler._renew_lease(task_id, lease)
        await task_service.resume_tree(task_id)
        await db.refresh(task)
        assert not task.paused and task.cancel_requested
        assert await scheduler._claim_specific(task_id, priority=0) is None
        # Simulate the old worker acknowledging its stop, then install a new attempt.
        await native_outcome.cancel(task_id, lease)
        claimed = await scheduler._claim_specific(task_id, priority=0)
        assert claimed is not None
        new_lease = claimed[4]
        assert new_lease != lease
        scheduler._running_leases[task_id] = new_lease
    finally:
        release_ack.set()
        await operation
    cancel.assert_not_called()
    await db.refresh(task)
    assert task.lease_token == new_lease and task.attempt_count == 2 and not task.cancel_requested
    assert await db.scalar(select(TaskAttempt.status).where(TaskAttempt.lease_token == lease)) == "CANCELLED"
