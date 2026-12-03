"""Read an actual native signup Goal and a scoped operating Goal over HTTP."""

from datetime import datetime, timedelta, timezone
from hashlib import sha256
from uuid import uuid4
from zoneinfo import ZoneInfo

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent
from app.document import Document
from app.goal.models import Goal, GoalCategory, GoalCycle, GoalCycleStatus, GoalReferrerType, GoalVerdict
from app.task import Task
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_goal_detail_matches_live_role_tracking_metrics_and_projected_clock(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    zone = ZoneInfo("America/New_York")
    monkeypatch.setenv("TZ", zone.key)
    password = "A synthetic goal among granite hills 70"
    admin_email, reader_email = "native-goal-admin@example.com", "native-goal-reader@example.com"
    path = "/api/goals"
    description = "<p>Synthetic Goal <strong>description</strong>.</p>"
    tracking = "<p>Synthetic committed <em>tracking</em>.</p>"

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert signed.status_code == 200, signed.text
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        async def same(url: str, expected: int, headers: dict[str, str] | None = None) -> httpx.Response:
            rust = await native.get(url, headers=headers)
            python = await legacy.get(url, headers=headers)
            assert rust.status_code == python.status_code == expected, (rust.text, python.text)
            assert rust.json() == python.json(), (rust.text, python.text)
            assert "Set-Cookie" not in rust.headers
            return rust

        signed = await native.post("/api/auth/register", json={"email": admin_email, "password": password})
        assert signed.status_code == 201, signed.text
        admin_id = signed.json()["id"]
        admin = await login(admin_email)
        now = datetime.now(timezone.utc)
        november = datetime(now.year + 2, 11, 1, tzinfo=zone)
        fold_date = november + timedelta(days=(6 - november.weekday()) % 7)
        next_before_open = fold_date.replace(hour=1, minute=10)
        own_schedule = [{"weekdays": [6], "start_time": "01:20", "end_time": "03:00"}]
        global_schedule = [{"weekdays": [6], "start_time": "01:30", "end_time": "02:00"}]

        async with committed_database.begin() as writer:
            active = (await writer.scalars(select(Goal).where(Goal.is_weekly_retrospective))).one()
            active_id = active.id
            admin_agent = await writer.get(Agent, active.agent_id)
            assert admin_agent is not None and admin_agent.user_id == admin_id
            read_code = (await writer.scalars(select(Privilege).where(Privilege.code == "GOAL_ACCESS"))).one()
            global_code = (await writer.scalars(select(Privilege).where(Privilege.code == "AGENT_MANAGE_ALL"))).one()
            selected = Role(code="synthetic-goal-reader", privileges=[read_code])
            unrelated = Role(code="synthetic-unselected-global-manager", privileges=[global_code])
            account = User(email=reader_email, hashed_password=encrypt_password(password), is_active=True)
            category = GoalCategory(label="Synthetic owner-only category", created_by=admin_id)
            writer.add_all([account, selected, unrelated, category])
            await writer.flush()
            selected_id, grant_id, category_id, admin_agent_id = selected.id, global_code.id, category.id, admin_agent.id
            writer.add_all([Assignment(user_id=account.id, role_id=selected.id, is_default=True),
                            Assignment(user_id=account.id, role_id=unrelated.id)])
            agent = Agent(user_id=account.id, title_id=admin_agent.title_id, code="synthetic-goal-owned-agent",
                          first_name="Synthetic", last_name="Goal owner")
            writer.add(agent)
            await writer.flush()
            goal_id, document_id = uuid4(), uuid4()
            writer.add(Document(id=document_id, title="Synthetic tracking", owner_agent_id=agent.id,
                                provider_code="native", resource_id=uuid4().hex, content=tracking,
                                content_hash=sha256(tracking.encode()).hexdigest(), size_bytes=len(tracking.encode()),
                                content_profile_version=1, deletion_protected=True,
                                metadata_={"goal_id": str(goal_id), "goal_document_kind": "tracking"}))
            await writer.flush()  # The Goal-to-Document foreign key is not an ORM relationship.
            goal = Goal(id=goal_id, agent_id=agent.id, title="Synthetic scoped Goal", description=description,
                        tracking_document_id=document_id, category_id=category_id,
                        next_cycle_at=next_before_open, schedule_enabled=True, schedule=own_schedule)
            writer.add(goal)
            await writer.flush()
            task = Task(label="Synthetic live cycle", objective="<p>Inspect a synthetic status.</p>", agent_id=agent.id, goal_id=goal_id, cost=0.5)
            writer.add(task)
            await writer.flush()
            task_id = task.id
            writer.add_all([
                GoalCycle(goal_id=goal_id, sequence=1, task_finished_at=now, task_cost=0.25, judge_cost=0.125,
                          status=GoalCycleStatus.DECIDED, verdict=GoalVerdict.CONTINUE),
                GoalCycle(goal_id=goal_id, sequence=2, task_id=task_id, task_cost=99.0, judge_cost=0.125),
            ])
        configured = await legacy.patch(f"{path}/settings", headers=admin, json={
            "schedule_enabled": True, "schedule": global_schedule,
        })
        assert configured.status_code == 200, configured.text

        initial = (await same(f"{path}/{active_id}", 200, admin)).json()
        assert initial["is_weekly_retrospective"] and initial["tracking_content"] == ""
        assert initial["description"].startswith("<p>") and initial["recurrence"]["timezone"] == zone.key
        reader = await login(reader_email)
        await same(f"{path}/{active_id}", 404, reader)
        await same(f"{path}/{goal_id}", 401)
        await same(f"{path}/{uuid4()}", 404, reader)
        invalid = await native.get(f"{path}/not-a-uuid", headers=reader)
        assert invalid.status_code == 422 and invalid.json()["detail"][0]["loc"] == ["path", "goal_id"]
        assert (await native.get(f"{path}/settings", headers=reader)).status_code == 404

        target = f"{path}/{goal_id}"
        data = (await same(target, 200, reader)).json()
        assert data["description"] == description and data["tracking_content"] == tracking
        assert (data["content_media_type"], data["content_profile"], data["content_profile_version"]) == ("text/html", "rich-text", 1)
        assert data["category_id"] is None and (await same(target, 200, admin)).json()["category_id"] == category_id
        assert (data["cycle_count"], data["task_cost"], data["evaluation_cost"], data["total_cost"]) == (2, 0.75, 0.25, 1.0)
        assert data["current_task_id"] == str(task_id) and data["last_verdict"] is None
        expected = fold_date.replace(hour=1, minute=30, fold=0).astimezone(timezone.utc)
        assert datetime.fromisoformat(data["next_cycle_at"]) == expected

        async with committed_database.begin() as writer:
            current = await writer.get(Goal, goal_id)
            assert current is not None
            current.referrer_type, current.referrer_agent_id = GoalReferrerType.AGENT, admin_agent_id
        await same(target, 404, reader)  # Own Goal, but no authority for its referring Agent.
        authority = (await same(target, 200, admin)).json()
        assert authority["referrer"]["type"] == "AGENT" and authority["referrer"]["agent_id"] == admin_agent_id
        async with committed_database.begin() as writer:
            writer.add(RolePrivilege(role_id=selected_id, privilege_id=grant_id))
        paused = await legacy.patch(f"{path}/settings", headers=admin, json={"goals_paused": True})
        assert paused.status_code == 200, paused.text
        assert (await same(target, 200, reader)).json()["next_cycle_at"] is None
        async with committed_database.begin() as writer:
            pointer = await writer.get(Document, document_id)
            assert pointer is not None
            pointer.content = None  # The remaining historical provider path is not a blank inline document.
        excluded = await native.get(target, headers=reader)
        assert excluded.status_code == 501 and "tracking_content" not in excluded.json()
        async with committed_database.begin() as writer:
            current = await writer.get(Goal, goal_id)
            assert current is not None
            current.deleted_at = now
        await same(target, 404, reader)
