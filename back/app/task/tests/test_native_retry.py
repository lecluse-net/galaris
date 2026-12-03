"""Verify explicit retries on committed state, using independent readers."""

from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.task import native_tree, task_service
from app.task.models import Task, TaskStatus
from core.database import NativePostgresError, get_db_session


@pytest.mark.asyncio
async def test_delivery_retry_does_not_commit_its_child_if_resetting_the_root_fails(inference_db):
    assert native_tree.retry_supported()
    child_id = uuid4()
    root = Task(label="Synthetic delivery root", status=TaskStatus.ERROR, last_error="Synthetic failure",
                plan={"steps": [{}], "cursor": 0}, data={"delivery_recovery": {
                    "status": "ready", "child_task_id": str(child_id), "filename": "final/report.html",
                    "destination": "synthetic-room", "tool": "messenger_room_send_file",
                }})
    db = inference_db
    db.add(root)
    await db.flush()
    child = Task(id=child_id, label="Synthetic delivery child", parent_id=root.id, status=TaskStatus.ERROR,
                 data={"_delivery_receipt": {"status": "started"}})
    db.add(child)
    await db.execute(text("""
        CREATE FUNCTION synthetic_reject_delivery_reset() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF OLD.label = 'Synthetic delivery root' AND NEW.last_error IS NULL THEN
                RAISE EXCEPTION 'synthetic root reset rejected';
            END IF;
            RETURN NEW;
        END;
        $$;
    """))
    await db.execute(text("""
        CREATE TRIGGER synthetic_reject_delivery_reset BEFORE UPDATE ON tasks
        FOR EACH ROW EXECUTE FUNCTION synthetic_reject_delivery_reset()
    """))
    await db.commit()
    root_id, revision = root.id, root.revision

    with pytest.raises(NativePostgresError, match="synthetic root reset rejected"):
        await task_service.retry(root_id, revision)
    await db.rollback()
    async with get_db_session() as reader:
        saved = await reader.get(Task, root_id)
        dependent = await reader.get(Task, child_id)
        assert saved.status == dependent.status == TaskStatus.ERROR
        assert saved.revision == revision and saved.data["delivery_recovery"]["status"] == "ready"
        assert dependent.data["_delivery_receipt"] == {"status": "started"}

    await db.execute(text("DROP TRIGGER synthetic_reject_delivery_reset ON tasks"))
    await db.commit()
    retried = await task_service.retry(root_id, revision)
    await db.refresh(child)
    assert retried.status == TaskStatus.PLAN and retried.paused
    assert child.status == TaskStatus.DISPATCH and child.data["_delivery_receipt"] == {"status": "started"}


@pytest.mark.asyncio
async def test_retry_cannot_reopen_failed_work_while_its_attempt_still_owns_a_lease(inference_db):
    assert native_tree.retry_supported()
    db = inference_db
    lease = uuid4()
    task = Task(label="Synthetic not yet settled failure", status=TaskStatus.ERROR,
                lease_token=lease, last_error="Synthetic retryable failure")
    db.add(task)
    await db.commit()
    revision = task.revision
    with pytest.raises(task_service.TaskEditConflict):
        await task_service.retry(task.id, revision)
    await db.refresh(task)
    assert task.status == TaskStatus.ERROR and task.lease_token == lease and task.revision == revision


@pytest.mark.asyncio
async def test_invalid_driver_checkpoint_prevents_reopening_any_part_of_a_plan(inference_db):
    assert native_tree.retry_supported()
    db = inference_db
    root = Task(label="Synthetic plan with newer checkpoint", status=TaskStatus.ERROR,
                plan={"steps": [{}, {}], "cursor": 2})
    db.add(root)
    await db.flush()
    raw = {"driver_code": "internal", "runtime_run_id": "synthetic-old-run", "status": "failed",
           "data": {"version": 5, "effects": [{"tool_name": "file_create", "status": "completed"}]}}
    known = Task(label="Synthetic recognized checkpoint", status=TaskStatus.ERROR, parent_id=root.id,
                 data={"plan_step": 0, "_agent_run_checkpoint": raw}, last_error="Synthetic failure")
    newer = Task(label="Synthetic unsupported checkpoint", status=TaskStatus.ERROR, parent_id=root.id,
                 data={"plan_step": 1, "_agent_run_checkpoint": {**raw, "schema_version": 2}})
    db.add_all([known, newer])
    await db.commit()
    versions = root.revision, known.revision, newer.revision

    with pytest.raises(task_service.TaskEditConflict, match="unsupported execution checkpoint"):
        await task_service.retry(root.id, root.revision)
    for node in (root, known, newer):
        await db.refresh(node)
        assert node.status == TaskStatus.ERROR
    assert (root.revision, known.revision, newer.revision) == versions
    assert root.plan["cursor"] == 2 and known.data["_agent_run_checkpoint"] == raw


@pytest.mark.asyncio
async def test_retry_reports_conflict_while_another_writer_owns_a_descendant(inference_db):
    assert native_tree.retry_supported()
    db = inference_db
    root = Task(label="Synthetic plan pending write", status=TaskStatus.ERROR,
                plan={"steps": [{}], "cursor": 1})
    db.add(root)
    await db.flush()
    child = Task(label="Synthetic pending child", status=TaskStatus.ERROR, parent_id=root.id,
                 data={"plan_step": 0})
    db.add(child)
    await db.commit()
    revision = root.revision
    async with get_db_session() as writer:
        await writer.execute(select(Task.id).where(Task.id == child.id).with_for_update())
        with pytest.raises(task_service.TaskEditConflict):
            await task_service.retry(root.id, revision)
        await db.refresh(root)
        assert root.revision == revision and root.status == TaskStatus.ERROR
    retried = await task_service.retry(root.id, revision)
    assert retried.status == TaskStatus.PLAN and child.status == TaskStatus.DISPATCH
