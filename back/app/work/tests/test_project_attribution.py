from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent.contracts import AgentContextRequest, AgentSnapshot
from app.work.models import Work
from app.work.project import admit_project_work, project_context
from app.work.tests.test_resource_facade import _agents
from app.work.work_service import apply_requester_lineage


@pytest.mark.asyncio
async def test_delegation_keeps_attribution_without_granting_context_access(db, monkeypatch):
    owner, peer, _ = await _agents(db)
    task = await db.scalar(text("""
        WITH policy AS (
            INSERT INTO share_configs(id,resource_kind)
            VALUES (gen_random_uuid(),'project_task') RETURNING id
        )
        INSERT INTO project_tasks(title,owner_agent_id,share_id,status_id,tracker_id)
        SELECT 'Synthetic workshop', :owner, p.id, s.id, t.id FROM policy p
        CROSS JOIN project_task_status s CROSS JOIN project_trackers t
        WHERE s.is_default AND t.is_default RETURNING id
    """), {"owner": owner.id})
    uri = f"galaris://project_task/{task}"
    visible = {owner.id}

    # Rust is the external Project boundary in the Python-only test stack.
    async def request(agent_id, action, payload):
        if action == "list":
            return {"items": []}
        assert action == "get" and payload == {"id": task}
        if agent_id not in visible:
            raise ValueError("Unavailable")
        return {"id": task, "resource_uri": uri, "title": "Synthetic workshop",
                "status": "NEW", "can_write": agent_id == owner.id}

    monkeypatch.setattr("app.work.project.project_request", request)
    root = Work(id=uuid4(), agent_id=owner.id, label="Synthetic coordination")
    await admit_project_work(root, uri, agent_id=owner.id)
    db.add(root)
    await db.flush()
    await admit_project_work(root, uri, agent_id=owner.id, replay=True)
    child = Work(id=uuid4(), agent_id=peer.id, parent_id=root.id, source_work_id=root.id,
                 label="Synthetic delegation")
    await apply_requester_lineage(child)
    db.add(child)
    await db.flush()
    assert await db.scalar(select(Work.project_task_id).where(Work.id == child.id)) == task
    turn = AgentContextRequest(work_id=child.id, objective="Synthetic",
        agent=AgentSnapshot(id=peer.id, code=peer.code, first_name=peer.first_name,
                            last_name=peer.last_name, driver_code="internal"))
    assert not (await project_context(turn)).shared_context
    visible.add(peer.id)
    assert uri in (await project_context(turn)).shared_context
    with pytest.raises(PermissionError):
        await admit_project_work(Work(agent_id=peer.id), uri, agent_id=peer.id)
    visible.clear()
    assert not (await project_context(turn)).shared_context
    with pytest.raises(PermissionError):
        await admit_project_work(root, uri, agent_id=owner.id, replay=True)
    assert await db.scalar(text("SELECT count(*) FROM project_task_events WHERE task_id=:task"),
                           {"task": task}) == 1
