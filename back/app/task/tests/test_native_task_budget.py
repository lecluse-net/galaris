"""Exercise the browser's read-only budget on PostgreSQL and the native HTTP listener."""

from datetime import datetime, timedelta, timezone
from typing import Any
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent
from app.goal.models import Goal
from app.llm.models import LLMCall
from app.task.models import Task, TaskAttempt, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import runtime_settings
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_task_budget_counts_physical_attempt_calls_and_live_reservations_without_mutating(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A synthetic budget beyond the hills 70"
    admin_email, reader_email = "native-task-budget-admin@example.com", "native-task-budget-reader@example.com"
    now = datetime.now(timezone.utc)
    root_time, earliest = now - timedelta(minutes=2), now - timedelta(minutes=4)
    root_id, target_id, foreign_id, cohort_id, historic_id, expired_id, missing_id = (uuid4() for _ in range(7))
    target_lease, historical_lease = uuid4(), uuid4()
    defaults = {"TASK_ROOT_MAX_TOKENS": "0", "TASK_ROOT_MAX_COST": "0", "TASK_ROOT_MAX_SECONDS": "0",
                "TASK_ROOT_RESERVE_TOKENS": "200", "TASK_ROOT_RESERVE_COST": "0.125", "TASK_BUDGET_SHARE_GOAL": "false"}
    for key in defaults:
        # The hybrid write updates its process-local settings as well as Postgres.
        monkeypatch.setattr(runtime_settings, key, getattr(runtime_settings, key))

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email: str) -> dict[str, str]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        async def same(task_id: UUID, status_code: int, auth: dict[str, str] | None = None,
                       started_at: datetime | None = None) -> dict[str, Any]:
            url = f"/api/tasks/{task_id}/budget"
            rust = await native.get(url, headers=auth)
            python = await legacy.get(url, headers=auth)
            assert rust.status_code == python.status_code == status_code, (rust.text, python.text)
            assert "Set-Cookie" not in rust.headers
            assert rust.headers.get("WWW-Authenticate") == python.headers.get("WWW-Authenticate")
            candidate, reference = rust.json(), python.json()
            if started_at is not None:
                for observed in (candidate, reference):
                    moment = datetime.fromisoformat(observed.pop("observed_at"))
                    elapsed = observed.pop("elapsed_seconds")
                    assert elapsed == pytest.approx((moment - started_at).total_seconds(), abs=0.000002)
                    remaining = observed.pop("remaining_seconds")
                    assert remaining == (None if observed["max_seconds"] is None else
                                         pytest.approx(max(0, observed["max_seconds"] - elapsed)))
            assert candidate == reference
            return candidate

        registered = await native.post("/api/auth/register", json={"email": admin_email, "password": password})
        assert registered.status_code == 201, registered.text
        admin_id = registered.json()["id"]
        admin = await login(admin_email)

        async def configure(values: dict[str, str]) -> None:
            for key, value in values.items():
                updated = await legacy.put(f"/api/params/{key}", headers=admin, json={"value": value})
                assert updated.status_code == 200, updated.text

        await configure(defaults)
        async with committed_database.begin() as writer:
            weekly = (await writer.scalars(select(Goal).where(Goal.is_weekly_retrospective))).one()
            platform = await writer.get(Agent, weekly.agent_id)
            assert platform is not None and platform.user_id == admin_id
            read_grant = (await writer.scalars(select(Privilege).where(Privilege.code == "TASK_ACCESS"))).one()
            role = Role(code="synthetic-task-budget-owner", privileges=[read_grant])
            user = User(email=reader_email, hashed_password=encrypt_password(password), is_active=True, language="fr")
            writer.add_all([role, user])
            await writer.flush()
            owned = Agent(title_id=platform.title_id, user_id=user.id, code="synthetic-budget-local-agent",
                          first_name="Synthetic", last_name="Budget owner")
            assignment = Assignment(user_id=user.id, role_id=role.id, is_default=True)
            writer.add_all([assignment, owned])
            await writer.flush()
            owner_id, assignment_id = owned.id, assignment.id
            writer.add_all([
                Task(id=root_id, label="Synthetic budget root", agent_id=owner_id, goal_id=weekly.id,
                     created_at=root_time, status=TaskStatus.PLAN, cost=99.0),
                Task(id=cohort_id, label="Synthetic separate cycle", agent_id=platform.id, goal_id=weekly.id,
                     created_at=earliest, status=TaskStatus.EXEC, lease_token=uuid4(), lease_expires_at=now + timedelta(minutes=5)),
                Task(id=foreign_id, label="Synthetic unrelated scope", agent_id=platform.id, created_at=root_time),
            ])
            await writer.flush()
            writer.add_all([
                Task(id=target_id, label="Synthetic viewed child", agent_id=owner_id, parent_id=root_id,
                     source_task_id=cohort_id, created_at=now, status=TaskStatus.EXEC, lease_token=target_lease,
                     attempt_count=2, lease_expires_at=now + timedelta(minutes=5)),
                Task(id=historic_id, label="Synthetic archived delegation", agent_id=platform.id, source_task_id=root_id,
                     created_at=now, deleted_at=now, status=TaskStatus.ERROR, lease_token=historical_lease),
                Task(id=expired_id, label="Synthetic expired phase", agent_id=owner_id, parent_id=root_id,
                     created_at=now, status=TaskStatus.EXEC, lease_token=uuid4(), lease_expires_at=now - timedelta(seconds=1)),
            ])
            await writer.flush()
            attempt1 = TaskAttempt(task_id=target_id, attempt_number=1, phase="EXEC", status="RETRY", worker_id="synthetic-old",
                                   lease_token=uuid4(), cost=100.0)
            attempt2 = TaskAttempt(task_id=target_id, attempt_number=2, phase="EXEC", worker_id="synthetic-current",
                                   lease_token=target_lease, cost=200.0)
            writer.add_all([attempt1, attempt2])
            await writer.flush()
            writer.add_all([
                LLMCall(task_id=root_id, status="completed", total_tokens=100, cost=0.125),
                LLMCall(task_id=target_id, task_attempt_id=attempt1.id, status="failed", total_tokens=125, cost=0.125),
                LLMCall(task_id=target_id, task_attempt_id=attempt2.id, status="running", total_tokens=75, cost=0.125),
                LLMCall(task_id=historic_id, status="failed", total_tokens=50, cost=0.125, deleted_at=now),
                LLMCall(task_id=cohort_id, status="completed", total_tokens=500, cost=0.25),
                LLMCall(task_id=foreign_id, status="completed", total_tokens=999, cost=9.0),
            ])

        reader = await login(reader_email)
        await same(target_id, 401)
        absent = await same(missing_id, 404, reader)
        assert await same(foreign_id, 404, reader) == absent
        assert await same(historic_id, 404, reader) == absent
        disabled = await same(target_id, 200, reader, root_time)
        assert disabled == {"enabled": False, "scope": "task_tree", "provider_hard_cap": False,
            "recorded_tokens": 350, "recorded_cost": 0.5, "active_phases": 2, "reserved_tokens": 0, "reserved_cost": 0.0,
            "max_tokens": None, "max_cost": None, "max_seconds": None, "remaining_tokens": None, "remaining_cost": None}
        await configure({"TASK_ROOT_MAX_TOKENS": "1000", "TASK_ROOT_MAX_COST": "1.625", "TASK_ROOT_MAX_SECONDS": "900"})
        live = await same(target_id, 200, reader, root_time)
        assert (live["active_phases"], live["reserved_tokens"], live["remaining_tokens"]) == (2, 400, 250)
        assert (live["reserved_cost"], live["remaining_cost"]) == (.25, .875)
        async with committed_database.begin() as writer:
            target = await writer.get(Task, target_id)
            assert target is not None and target.lease_token == target_lease and target.attempt_count == 2
            assert target.revision == 1 and target.status == TaskStatus.EXEC
            target.lease_expires_at = now - timedelta(seconds=1)
        expired = await same(target_id, 200, reader, root_time)
        assert (expired["recorded_tokens"], expired["reserved_tokens"], expired["active_phases"]) == (350, 200, 1)
        await configure({"TASK_BUDGET_SHARE_GOAL": "true"})
        total = await same(target_id, 200, reader, earliest)
        assert (total["scope"], total["recorded_tokens"], total["recorded_cost"]) == ("goal", 850, .75)
        assert (total["active_phases"], total["remaining_tokens"], total["remaining_cost"]) == (2, 0, .625)

        async with committed_database.begin() as writer:
            owner = await writer.get(Agent, owner_id)
            assert owner is not None
            owner.user_id = admin_id
        assert await same(target_id, 404, reader) == absent
        await same(target_id, 200, admin, earliest)
        async with committed_database.begin() as writer:
            assignment = await writer.get(Assignment, assignment_id)
            assert assignment is not None
            assignment.deleted_at = now
        await same(target_id, 403, reader)
