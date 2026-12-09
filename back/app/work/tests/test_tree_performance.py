"""Tree controls preserve every node with bounded database reads."""

import asyncio
from unittest.mock import AsyncMock

import pytest
from sqlalchemy import func, select

from app.work import work_service
from app.work.models import Work, WorkStatus
from core.database import get_db_session
from tests.sql_reads import measured_reads


@pytest.mark.asyncio
async def test_tree_controls_refresh_rows_changed_since_their_first_read(db, monkeypatch):
    from sqlalchemy import update

    root = Work(label="Synthetic cached root", status=WorkStatus.PLAN)
    db.add(root)
    await db.flush()
    child = Work(label="Synthetic cached child", parent_id=root.id, status=WorkStatus.DISPATCH)
    db.add(child)
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())
    # A worker advances revisions while a caller still holds an earlier view.
    await db.execute(update(Work).where(Work.id.in_([root.id, child.id])).values(
        revision=Work.revision + 1, data={"worker_checkpoint": "preserved"},
    ).execution_options(synchronize_session=False))
    await db.commit()
    await work_service.pause_tree(root.id)
    await db.refresh(root)
    await db.refresh(child)
    assert root.paused and child.paused
    assert root.data["worker_checkpoint"] == child.data["worker_checkpoint"] == "preserved"


@pytest.mark.asyncio
async def test_tree_pause_and_resume_keep_other_pause_reasons_with_bounded_reads(db, monkeypatch):
    root = Work(label="Synthetic root", status=WorkStatus.PLAN)
    db.add(root)
    await db.flush()
    nodes = [Work(label=f"Synthetic child {index}", parent_id=root.id, status=WorkStatus.DISPATCH,
                  paused=True, data={"pause_reasons": [work_service.PAUSE_AWAIT]}) for index in range(40)]
    db.add_all(nodes)
    await db.flush()
    terminal = Work(label="Synthetic completed child", parent_id=nodes[0].id, status=WorkStatus.SUCCESS)
    db.add(terminal)
    await db.flush()
    root_id, terminal_id = root.id, terminal.id
    identities = {item.id for item in nodes} | {root_id}
    db.expunge_all()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())
    async with measured_reads(db, "work-tree-pause-42") as reads:
        await work_service.pause_tree(root_id)
    assert len(reads) <= 5
    for identity in identities:
        item = await db.get(Work, identity)
        assert item.paused and work_service.PAUSE_USER in work_service.pause_reasons(item)
    assert not (await db.get(Work, terminal_id)).paused
    async with measured_reads(db, "work-tree-resume-42") as reads:
        await work_service.resume_tree(root_id)
    assert len(reads) <= 5
    for identity in identities - {root_id}:
        item = await db.get(Work, identity)
        assert item.paused and work_service.pause_reasons(item) == [work_service.PAUSE_AWAIT]
    assert not (await db.get(Work, root_id)).paused


@pytest.mark.asyncio
@pytest.mark.parametrize("action", ["stop", "pause"])
async def test_tree_control_includes_delegation_committed_while_locking_descendants(
    committed_database, monkeypatch, action,
):
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())
    async with get_db_session() as db:
        source = Work(label="Synthetic origin", status=WorkStatus.PLAN)
        db.add(source)
        await db.flush()
        root = Work(label="Synthetic delegated work", parent_id=source.id, status=WorkStatus.PLAN)
        sibling = Work(label="Synthetic sibling", parent_id=source.id, status=WorkStatus.DISPATCH)
        db.add_all([root, sibling])
        await db.flush()
        child = Work(label="Synthetic running source", parent_id=root.id, status=WorkStatus.DISPATCH)
        db.add(child)
        await db.flush()
        source_id, root_id, child_id, sibling_id = source.id, root.id, child.id, sibling.id

    writer_pid = None

    async def control():
        nonlocal writer_pid
        async with get_db_session() as db:
            writer_pid = await db.scalar(select(func.pg_backend_pid()))
            if action == "pause":
                await work_service.pause_tree(root_id, actor_agent_id=1)
            else:
                target = await work_service.get_by_id(root_id, for_update=True)
                assert target is not None
                await work_service.stop_agent_tree(target, "Synthetic stop")

    async with asyncio.TaskGroup() as tasks:
        async with get_db_session() as admission:
            # Match peer admission: lock the source until the new descendant is committed.
            assert await work_service.get_by_id(child_id, for_update=True) is not None
            tasks.create_task(control())
            async with asyncio.timeout(10):
                while writer_pid is None or not await admission.scalar(
                    select(func.cardinality(func.pg_blocking_pids(writer_pid))),
                ):
                    await asyncio.sleep(0.02)
            new_child = Work(label="Synthetic in-flight delegation", parent_id=child_id, status=WorkStatus.DISPATCH)
            admission.add(new_child)
            await admission.flush()
            new_child_id = new_child.id

    async with get_db_session() as db:
        for work_id in (root_id, child_id, new_child_id):
            item = await db.get(Work, work_id)
            assert item is not None
            if action == "pause":
                assert item.paused
            else:
                assert item.status == WorkStatus.ERROR
        for work_id in (source_id, sibling_id):
            untouched = await db.get(Work, work_id)
            assert untouched is not None and not untouched.paused and untouched.status != WorkStatus.ERROR
