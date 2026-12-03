"""The browser's RUN command wakes the qualified worker without changing a lease."""

import asyncio
from contextlib import aclosing
from dataclasses import replace
from hashlib import sha256
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncEngine, AsyncSession, async_sessionmaker

from app.agent import Agent
from app.document import Document
from app.goal.models import Goal, GoalStatus
from app.skill.models import AgentSkill
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_task_scheduler import arrived, outcome, provider, scheduler, submit
from app.task.tests.test_standalone_task_worker import configure_agent
from core.authorize import Assignment
from core.database import middleware as database_middleware, postgres_notification_stream
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import create_access_token
from core.user.models import User
from tests.authorization_fixtures import grant_privileges


@pytest.mark.asyncio
async def test_manual_run_preserves_the_terminal_and_human_hold_guards(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch, unused_tcp_port: int,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    agent = await configure_agent(committed_database, unused_tcp_port)
    async with committed_database.begin() as writer:
        terminal = Task(label="Synthetic completed report", agent_id=agent.agent, status=TaskStatus.SUCCESS)
        held = Task(label="Synthetic report on human hold", agent_id=agent.agent, status=TaskStatus.CREATE,
            paused=True, data={"pause_reasons": ["user"]})
        writer.add_all([terminal, held])
        await writer.flush()
        terminal_id, held_id = terminal.id, held.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        for id in (terminal_id, held_id):
            path = f"/api/tasks/{id}/run"
            current = await native.post(path, headers=agent.headers)
            reference = await legacy.post(path, headers=agent.headers)
            assert current.status_code == reference.status_code == 400, (current.text, reference.text)
            assert current.json() == reference.json()

        candidate = await submit(native, agent, "Synthetic eligible task without a standing worker.")
        disabled = await native.post(f"/api/tasks/{candidate}/run", headers=agent.headers)
        assert disabled.status_code == 503 and disabled.json()["detail"] == "The native Task scheduler is not enabled."
        async with committed_database() as reader:
            row = await reader.get(Task, candidate)
            assert row is not None and row.status == TaskStatus.CREATE and row.lease_token is None and row.attempt_count == 0


@pytest.mark.asyncio
async def test_manual_run_wakes_only_eligible_work_and_never_steals_another_lease(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch, unused_tcp_port: int,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    busy_agent = await configure_agent(committed_database, unused_tcp_port)
    async with committed_database.begin() as writer:
        reader = User(email="native-run-read-only@example.test", hashed_password="unused", is_active=True, language="fr")
        owner = User(email="native-run-other-owner@example.test", hashed_password="unused", is_active=True, language="fr")
        writer.add_all([reader, owner])
        await writer.flush()
        await grant_privileges(writer, reader.id, "TASK_ACCESS")
        await grant_privileges(writer, owner.id, "TASK_ACCESS", "TASK_EDIT")
        read_token = create_access_token({"sub": reader.email, "user_id": reader.id, "auth_version": reader.auth_version})
        other_role = (await writer.scalars(select(Assignment.role_id).where(Assignment.user_id == owner.id))).one()
        other_token = create_access_token({"sub": owner.email, "user_id": owner.id, "auth_version": owner.auth_version,
            "role_id": other_role})
        # A second owner and Agent may share the same qualified provider profile.
        # Create it that way instead of duplicating models and profile codes.
        first = await writer.get(Agent, busy_agent.agent)
        assert first is not None
        other = Agent(user_id=owner.id, title_id=first.title_id, profile_id=first.profile_id,
            first_name="Synthetic", last_name="Second", code=f"standalone-{uuid4().hex}")
        writer.add(other)
        await writer.flush()
        disabled_skill = (await writer.scalars(select(AgentSkill.skill_id).where(AgentSkill.agent_id == first.id))).one()
        writer.add(AgentSkill(agent_id=other.id, skill_id=disabled_skill, active=False))
        ready_agent = replace(busy_agent, owner=owner.id, agent=other.id, role=other_role,
            headers={**busy_agent.headers, "Authorization": f"Bearer {other_token}"})
        tracking, document_id = "<p>Synthetic coordination goal.</p>", uuid4()
        writer.add(Document(id=document_id, title="Synthetic goal tracking", owner_agent_id=ready_agent.agent,
            provider_code="native", resource_id=uuid4().hex, content=tracking, content_profile_version=1,
            content_hash=sha256(tracking.encode()).hexdigest(), size_bytes=len(tracking.encode())))
        await writer.flush()
        goal = Goal(title="Synthetic held workflow", agent_id=ready_agent.agent, tracking_document_id=document_id,
            status=GoalStatus.PAUSED, pause_reason="synthetic hold")
        writer.add(goal)
        await writer.flush()
        unsupported = Task(label="Synthetic internally suspended root", agent_id=ready_agent.agent,
            status=TaskStatus.DISPATCH, goal_id=goal.id, paused=True, data={"pause_reasons": ["await"], "durable": "keep"})
        writer.add(unsupported)
        await writer.flush()
        child = Task(label="Synthetic unresolved await child", agent_id=ready_agent.agent, parent_id=unsupported.id,
            status=TaskStatus.DISPATCH, paused=True, data={"pause_reasons": ["await"], "awaiting_reply": {"synthetic": True}})
        writer.add(child)
        await writer.flush()
        unsupported_id, child_id, goal_id = unsupported.id, child.id, goal.id
        unsupported_revisions = (unsupported.revision, child.revision, goal.revision)

    db_engine = committed_database.kw["bind"]
    assert isinstance(db_engine, AsyncEngine)
    stream = postgres_notification_stream(db_engine.url, "galaris_task_control")
    assert stream is not None
    async with (
        provider(unused_tcp_port) as wire,
        scheduler() as (_, http),
        aclosing(stream) as notifications,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        try:
            assert await asyncio.wait_for(anext(notifications), 6) is None
            holding_id = await submit(http, busy_agent, "Synthetic request already in flight.")
            await arrived(wire)
            async with committed_database() as reader_db:
                holding = await reader_db.get(Task, holding_id)
                assert holding is not None and holding.lease_token is not None
                held_revision, lease = holding.revision, holding.lease_token

            wanted_id = await submit(http, ready_agent, "Synthetic request selected by the run button.")
            competing_id = await submit(http, busy_agent, "Synthetic competing request.")
            target = f"/api/tasks/{wanted_id}/run"
            for credentials, status in ((None, 401), ({"Authorization": f"Bearer {read_token}"}, 403),
                                        (busy_agent.headers, 404)):
                denied = await http.post(target, headers=credentials)
                assert denied.status_code == status, denied.text
            held = await http.post(f"/api/tasks/{unsupported_id}/run", headers=ready_agent.headers)
            assert held.status_code == 501 and "L’ordonnanceur natif" in held.json()["detail"], held.text
            competing = await http.post(f"/api/tasks/{competing_id}/run", headers=busy_agent.headers)
            assert competing.status_code == 409, competing.text
            async with committed_database.begin() as writer:
                held_task, held_child = await writer.get(Task, unsupported_id), await writer.get(Task, child_id)
                held_goal, holding = await writer.get(Goal, goal_id), await writer.get(Task, holding_id)
                assert held_task is not None and held_child is not None and held_goal is not None and holding is not None
                assert (held_task.revision, held_child.revision, held_goal.revision) == unsupported_revisions
                assert held_task.paused and held_child.paused and held_goal.status == GoalStatus.PAUSED
                assert holding.lease_token == lease and holding.revision == held_revision and not holding.cancel_requested
                assert await writer.scalar(select(TaskAttempt.id).where(TaskAttempt.task_id == competing_id)) is None
                await writer.execute(text("SELECT pg_notify('galaris_task_control', 'synthetic rejected fence')"))
            # A leaked wake from a rejected command would arrive before the sentinel.
            assert await asyncio.wait_for(anext(notifications), 3) == "synthetic rejected fence"

            accepted = await http.post(target, headers=ready_agent.headers)
            baseline = await legacy.post(target, headers=ready_agent.headers)
            assert accepted.status_code == baseline.status_code == 200 and accepted.json() == baseline.json()
            duplicate = await http.post(target, headers=ready_agent.headers)
            assert duplicate.status_code == 200 and duplicate.json() == accepted.json()
            for _ in range(2):
                assert await asyncio.wait_for(anext(notifications), 3) == f"resume:{wanted_id}"
            own_running = await http.post(f"/api/tasks/{holding_id}/run", headers=busy_agent.headers)
            assert own_running.status_code == 200 and own_running.json()["revision"] == held_revision, own_running.text
            assert await asyncio.wait_for(anext(notifications), 3) == f"resume:{holding_id}"
            async with committed_database() as reader_db:
                runnable = await reader_db.get(Task, wanted_id)
                assert runnable is not None and runnable.status == TaskStatus.CREATE and runnable.lease_token is None
                assert runnable.revision == accepted.json()["revision"] and runnable.attempt_count == 0
            assert wire.received == ["Synthetic request already in flight."]
        finally:
            wire.release.set()

        for id in (holding_id, wanted_id, competing_id):
            finished, _ = await outcome(committed_database, id, TaskStatus.SUCCESS)
            assert finished.execution_result and finished.execution_result["result"] == "A synthetic answer"
        assert sorted(wire.received) == sorted([
            "Synthetic request selected by the run button.", "Synthetic request already in flight.", "Synthetic competing request.",
        ])
