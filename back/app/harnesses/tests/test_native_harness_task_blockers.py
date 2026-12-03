"""The real Agent editor sees precisely the Tasks that block a Harness change."""

from datetime import UTC, datetime, timedelta
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select

from app.agent.models import Agent
from app.agent.tests.test_standalone_agent_create import login, setup
from app.task.models import Task, TaskStatus
from core.authorize import Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings


@pytest.mark.asyncio
async def test_native_task_blockers_use_the_active_role_and_only_live_root_tasks(
    committed_database, monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    actors, title, *_ = await setup(committed_database)
    when = datetime(2026, 2, 1, tzinfo=UTC)
    async with committed_database.begin() as writer:
        edit = await writer.scalar(select(Privilege).where(Privilege.code == "TASK_EDIT"))
        assert edit is not None
        roles = (await writer.scalars(select(Role).where(
            Role.code.in_(("synthetic-agent-create-local", "synthetic-agent-create-global")),
        ))).all()
        for role in roles:
            await writer.refresh(role, ["privileges"])
            role.privileges.append(edit)
        agent = Agent(code="task-blockers-owner", first_name="Synthetic blockers", last_name="",
                      title_id=title, user_id=actors["local"][1], agent_driver="internal")
        neighbor = Agent(code="task-blockers-neighbor", first_name="Synthetic neighbor", last_name="",
                         title_id=title, user_id=actors["reader"][1], agent_driver="internal")
        writer.add_all([agent, neighbor])
        await writer.flush()
        agent_id, neighbor_id = agent.id, neighbor.id
        paused, active, newer, other = (uuid4() for _ in range(4))
        writer.add_all([
            Task(id=paused, label="Paused root", objective="Synthetic", agent_id=agent_id,
                 status=TaskStatus.CREATE, paused=True, created_at=when, updated_at=when),
            Task(id=active, label="Active root", objective="Synthetic", agent_id=agent_id,
                 status=TaskStatus.CREATE, created_at=when, updated_at=when),
            Task(id=newer, label="Newer active root", objective="Synthetic", agent_id=agent_id,
                 status=TaskStatus.CREATE, created_at=when, updated_at=when + timedelta(days=1)),
            Task(id=uuid4(), label="Deleted root", objective="Synthetic", agent_id=agent_id,
                 status=TaskStatus.CREATE, deleted_at=when),
            Task(id=uuid4(), label="Finished root", objective="Synthetic", agent_id=agent_id,
                 status=TaskStatus.SUCCESS),
            Task(id=uuid4(), label="Unsuccessful root", objective="Synthetic", agent_id=agent_id,
                 status=TaskStatus.ERROR),
            Task(id=other, label="Other manager's root", objective="Synthetic", agent_id=neighbor_id,
                 status=TaskStatus.CREATE),
        ])
        await writer.flush()
        writer.add(Task(id=uuid4(), label="Paused child", objective="Synthetic", agent_id=agent_id,
                        parent_id=active, status=TaskStatus.CREATE, paused=True))

    def path(identity: int) -> str:
        return f"/api/harnesses/agents/{identity}/task-blockers"

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        for client in (legacy, native):
            assert (await client.get(path(agent_id))).status_code == 401
            owner = await login(client, actors["local"][0])
            global_ = await login(client, actors["global"][0])
            reader = await login(client, actors["reader"][0])
            result = await client.get(path(agent_id), headers=owner)
            assert result.status_code == 200, result.text
            assert result.json() == {
                "paused_tasks": [{"id": str(paused), "label": "Paused root"}],
                "active_count": 2,
                "active_tasks": [
                    {"id": str(newer), "label": "Newer active root"},
                    {"id": str(active), "label": "Active root"},
                ],
            }
            assert (await client.get(path(agent_id), headers=reader)).status_code == 403
            assert (await client.get(path(neighbor_id), headers=owner)).status_code == 403
            visible = await client.get(path(neighbor_id), headers=global_)
            assert visible.status_code == 200, visible.text
            assert visible.json() == {
                "paused_tasks": [], "active_count": 1,
                "active_tasks": [{"id": str(other), "label": "Other manager's root"}],
            }
