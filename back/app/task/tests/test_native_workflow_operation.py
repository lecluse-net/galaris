"""Use independent transactions to test workflow-owned Task contexts."""

import asyncio
import json

import pytest
from sqlalchemy import select, text

from app.task import native_outcome, native_scheduler, scheduler, task_service
from app.task.models import Task, TaskAttempt, TaskAttemptStatus, TaskStatus
from app.task.tests.test_budget import _agents
from core.database import NativePostgresError, get_db_session


async def _context_task(db):
    assert native_scheduler.inline_supported() and native_outcome.workflow_supported()
    agent, *_ = await _agents(db)
    task = Task(label="Synthetic workflow Tool context", agent_id=agent.id, status=TaskStatus.DISPATCH,
                ai=False, paused=True, data={"workflow_operation": True, "pause_reasons": ["workflow_operation"],
                                            "metadata": {"keep": True}})
    db.add(task)
    await db.commit()
    return task


@pytest.mark.asyncio
@pytest.mark.parametrize("resumed_before_receipt", [False, True])
async def test_workflow_context_atomically_admits_suspends_and_completes(inference_db, resumed_before_receipt):
    db = inference_db
    task = await _context_task(db)
    task_id, initial_revision = task.id, task.revision
    await db.execute(text("""
        CREATE FUNCTION synthetic_reject_workflow_attempt() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            RAISE EXCEPTION 'synthetic workflow attempt write failure';
        END;
        $$;
    """))
    await db.execute(text("""
        CREATE TRIGGER synthetic_reject_workflow_attempt BEFORE INSERT ON task_attempts
        FOR EACH ROW EXECUTE FUNCTION synthetic_reject_workflow_attempt()
    """))
    await db.commit()
    with pytest.raises(NativePostgresError, match="synthetic workflow attempt write failure"):
        async with task_service.workflow_operation(task_id):
            pytest.fail("A context with no recorded attempt must not dispatch")
    await db.refresh(task)
    assert task.status == TaskStatus.DISPATCH and task.paused and task.revision == initial_revision
    assert task.lease_token is None and task.attempt_count == 0
    await db.execute(text("DROP TRIGGER synthetic_reject_workflow_attempt ON task_attempts"))
    await db.commit()

    async with task_service.workflow_operation(task_id) as admitted:
        assert admitted
        async with get_db_session() as reader:
            active = await reader.get(Task, task_id)
            attempt = await reader.scalar(select(TaskAttempt).where(TaskAttempt.task_id == task_id))
            assert active.status == TaskStatus.EXEC and not active.paused and active.lease_token == attempt.lease_token
            assert active.revision == initial_revision + 1 and attempt.data["inline_execution"]
            assert attempt.phase == TaskStatus.DISPATCH.value
        async with get_db_session():
            async with task_service.workflow_operation(task_id) as duplicate:
                assert not duplicate

        # A hold received during execution survives the authorization wait.
        await task_service.pause_tree(task_id)
        if resumed_before_receipt:
            await task_service.resume_tree(task_id)
            assert task.cancel_requested and not task.paused
        await db.execute(text("""
            CREATE TRIGGER synthetic_reject_workflow_attempt BEFORE UPDATE ON task_attempts
            FOR EACH ROW EXECUTE FUNCTION synthetic_reject_workflow_attempt()
        """))
        await db.commit()
        with pytest.raises(NativePostgresError, match="synthetic workflow attempt write failure"):
            await task_service.suspend_workflow_operation(task_id)
        await db.refresh(task)
        assert task.status == TaskStatus.DISPATCH and task.lease_token == attempt.lease_token
        assert task_service.pause_reasons(task) == ([] if resumed_before_receipt else [task_service.PAUSE_USER])
        await db.execute(text("DROP TRIGGER synthetic_reject_workflow_attempt ON task_attempts"))
        await db.commit()
        await task_service.suspend_workflow_operation(task_id)

    assert task.status == TaskStatus.DISPATCH and task.lease_token is None
    expected_pauses = ["workflow_operation"] if resumed_before_receipt else [task_service.PAUSE_USER, "workflow_operation"]
    assert task_service.pause_reasons(task) == expected_pauses
    assert task.data["metadata"] == {"keep": True}
    if not resumed_before_receipt:
        async with task_service.workflow_operation(task_id) as held:
            assert not held
        task_service.release(task, task_service.PAUSE_USER)
        await db.commit()

    receipt = {"output": "Résultat synthétique"}
    async with task_service.workflow_operation(task_id) as admitted:
        assert admitted
        await task_service.complete_workflow_operation(task_id, receipt)
    terminal_revision = task.revision
    await task_service.complete_workflow_operation(task_id, {}, error="Late worker")
    await task_service.suspend_workflow_operation(task_id)
    assert task.status == TaskStatus.SUCCESS and task.revision == terminal_revision and not task.paused
    assert task.lease_token is None and task.attempt_count == 2
    assert json.loads(task.get_execution_result().result) == receipt
    attempts = list(await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task_id)))
    assert len(attempts) == 2
    assert all(row.finished_at is not None and row.status == TaskAttemptStatus.SUCCESS.value for row in attempts)


@pytest.mark.asyncio
async def test_cancelled_inline_admission_returns_to_workflow_hold(inference_db, monkeypatch):
    db = inference_db
    task = await _context_task(db)
    task_id = task.id
    accepted = asyncio.Event()
    let_host_read = asyncio.Event()
    decode = native_scheduler._reply

    async def hold_ack(process):
        response = await decode(process)
        if response.claim is not None:
            accepted.set()
            await let_host_read.wait()
        return response

    monkeypatch.setattr(native_scheduler, "_reply", hold_ack)

    async def admission():
        async with get_db_session():
            async with task_service.workflow_operation(task_id):
                pytest.fail("Cancelled worker must not be allowed to dispatch")

    worker = asyncio.create_task(admission())
    try:
        await asyncio.wait_for(accepted.wait(), timeout=10)
        await db.refresh(task)
        assert task.status == TaskStatus.EXEC and task.lease_token is not None
        worker.cancel()
    finally:
        let_host_read.set()
    with pytest.raises(asyncio.CancelledError):
        await worker

    await db.refresh(task)
    assert task.status == TaskStatus.DISPATCH and task.lease_token is None
    assert task_service.pause_reasons(task) == ["workflow_operation"]
    saved = await db.scalar(select(TaskAttempt).where(TaskAttempt.task_id == task_id))
    assert saved.status == TaskAttemptStatus.CANCELLED.value and saved.finished_at is not None
    assert await scheduler._claim_specific(task_id, priority=0) is None
