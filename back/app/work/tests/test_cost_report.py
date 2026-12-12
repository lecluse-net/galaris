from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest

from app.work.models import Work, WorkAttempt, WorkStatus
from app.work.cost_report import cost_report
from app.work.tests.test_resource_facade import _agents
from app.llm.models import LLMCall


@pytest.mark.asyncio
async def test_costs_follow_both_lineage_edges_once_and_exclude_foreign_agents(db):
    owner, peer, _ = await _agents(db)
    root = Work(agent_id=owner.id, label="Synthetic root", cost=999, status=WorkStatus.SUCCESS)
    db.add(root)
    await db.flush()
    child = Work(agent_id=owner.id, label="Synthetic child", parent_id=root.id,
                 source_work_id=root.id, cost=500, status=WorkStatus.ERROR)
    foreign = Work(agent_id=peer.id, label="Synthetic peer", source_work_id=root.id, cost=400)
    db.add_all([child, foreign])
    await db.flush()
    db.add_all([LLMCall(work_id=root.id, cost=.1, inference_cost=.1, cost_estimated=False,
                       status="completed", purpose="agent.planning"),
                LLMCall(work_id=child.id, cost=.2, inference_cost=.2, cost_estimated=False,
                       status="error", purpose="agent.exec"),
                LLMCall(work_id=foreign.id, cost=400, inference_cost=400, cost_estimated=False, status="completed")])
    await db.flush()
    report = await cost_report(root.id, frozenset({owner.id}))
    assert report.summary.recorded_cost == pytest.approx(.3)
    assert report.summary.calls == 2 and report.summary.failed_calls == 1
    assert report.restricted and report.work_items == 2
    assert report.by_purpose["agent.exec"].recorded_cost == .2
    assert report.verified_success is report.cost_per_success is None
    assert report.missing_evidence and report.duration_seconds is None
    start = datetime(2026, 2, 1, tzinfo=timezone.utc)
    for identity, attempt, seconds in [(root.id, 1, 7), (child.id, 1, 3), (child.id, 2, 5), (foreign.id, 1, 800)]:
        db.add(WorkAttempt(work_id=identity, attempt_number=attempt, lease_token=uuid4(), worker_id="synthetic",
                           phase="DISPATCH", status="SUCCESS", started_at=start, finished_at=start+timedelta(seconds=seconds)))
    await db.flush()
    measured = await cost_report(root.id, frozenset({owner.id}))
    assert measured.duration_seconds == 15 and not measured.missing_evidence
    assert measured.summary.inference_cost == pytest.approx(.3)
    assert (await cost_report(root.id, None)).summary.recorded_cost == pytest.approx(400.3)


@pytest.mark.asyncio
async def test_cost_endpoint_requires_work_privileges_and_current_management_scope(client, monkeypatch):
    from sqlalchemy import select
    from core.database import get_db_session
    from app.agent.models import Agent
    from app.agent import AgentManagementScope
    from app.work import router

    assert (await client.get(f"/api/work/{uuid4()}/costs")).status_code in {401, 403}
    credentials = {"email": f"cost-{uuid4().hex}@example.com", "password": "synthetic-cost-password"}
    assert (await client.post("/api/auth/register", json=credentials)).status_code == 201
    login = await client.post("/api/auth/login-json", json=credentials)
    client.headers["Authorization"] = f"Bearer {login.json()['access_token']}"
    async with get_db_session() as setup:
        owner_id = await setup.scalar(select(Agent.id).limit(1))
        root = Work(agent_id=owner_id, label="Synthetic private costs")
        setup.add(root)
        await setup.flush()
        url = f"/api/work/{root.id}/costs"

    async def denied():
        return AgentManagementScope(user_id=0, agent_ids=frozenset())

    async def allowed():
        return AgentManagementScope(user_id=0, agent_ids=frozenset({owner_id}))

    monkeypatch.setattr(router, "current_management_scope", denied)
    assert (await client.get(url)).status_code == 404
    monkeypatch.setattr(router, "current_management_scope", allowed)
    response = await client.get(url)
    assert response.status_code == 200
    assert response.json()["summary"]["total_cost"] is None
