"""Human tree controls preserve every node with bounded database reads."""

from unittest.mock import AsyncMock

import pytest

from app.work import work_service
from app.work.models import Work, WorkStatus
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
