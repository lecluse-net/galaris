"""Human tree controls preserve every node with bounded database reads."""

from unittest.mock import AsyncMock

import pytest

from app.task import native_tree, task_service
from app.task.models import Task, TaskStatus
from tests.sql_reads import measured_reads


@pytest.mark.asyncio
async def test_tree_controls_refresh_rows_changed_since_their_first_read(inference_db, monkeypatch):
    from sqlalchemy import update

    assert native_tree.supported()
    db = inference_db
    root = Task(label="Synthetic cached root", status=TaskStatus.PLAN)
    db.add(root)
    await db.flush()
    child = Task(label="Synthetic cached child", parent_id=root.id, status=TaskStatus.DISPATCH)
    db.add(child)
    await db.commit()
    monkeypatch.setattr(task_service.websocket, "emit", AsyncMock())
    # A worker advances revisions while a caller still holds an earlier view.
    await db.execute(update(Task).where(Task.id.in_([root.id, child.id])).values(
        revision=Task.revision + 1, data={"worker_checkpoint": "preserved"},
    ).execution_options(synchronize_session=False))
    await db.commit()
    await task_service.pause_tree(root.id)
    await db.refresh(root)
    await db.refresh(child)
    assert root.paused and child.paused
    assert root.data["worker_checkpoint"] == child.data["worker_checkpoint"] == "preserved"


@pytest.mark.asyncio
async def test_tree_pause_and_resume_keep_other_pause_reasons_with_bounded_reads(inference_db, monkeypatch):
    assert native_tree.supported()
    db = inference_db
    root = Task(label="Synthetic root", status=TaskStatus.PLAN)
    db.add(root)
    await db.flush()
    nodes = [Task(label=f"Synthetic child {index}", parent_id=root.id, status=TaskStatus.DISPATCH,
                  paused=True, data={"pause_reasons": [task_service.PAUSE_AWAIT]}) for index in range(40)]
    db.add_all(nodes)
    await db.flush()
    terminal = Task(label="Synthetic completed child", parent_id=nodes[0].id, status=TaskStatus.SUCCESS)
    db.add(terminal)
    await db.flush()
    root_id, terminal_id = root.id, terminal.id
    identities = {item.id for item in nodes} | {root_id}
    await db.commit()
    db.expunge_all()
    monkeypatch.setattr(task_service.websocket, "emit", AsyncMock())
    monkeypatch.setattr(task_service.websocket, "has_event_interest", lambda *_args: True)
    async with measured_reads(db, "task-tree-pause-42") as reads:
        await task_service.pause_tree(root_id)
    assert len(reads) <= 5
    for identity in identities:
        item = await db.get(Task, identity)
        assert item.paused and task_service.PAUSE_USER in task_service.pause_reasons(item)
    assert not (await db.get(Task, terminal_id)).paused
    async with measured_reads(db, "task-tree-resume-42") as reads:
        await task_service.resume_tree(root_id)
    assert len(reads) <= 5
    for identity in identities - {root_id}:
        item = await db.get(Task, identity)
        assert item.paused and task_service.pause_reasons(item) == [task_service.PAUSE_AWAIT]
    assert not (await db.get(Task, root_id)).paused
