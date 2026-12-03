"""Compare the monthly home dashboard with its historical HTTP contract."""

from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

import httpx
import pytest
from sqlalchemy import delete, select

from app.agent import Agent, AgentTeamModel, Title
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.task.models import Task, TaskStatus
from core.authorize import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user import UserModel, create_access_token
from core.util import month_bounds


@pytest.mark.asyncio
@pytest.mark.parametrize(("zone", "month"), [("Europe/Paris", "2026-01"), ("America/Havana", "2020-11")])
async def test_native_dashboard_matches_monthly_counts_visibility_and_live_role(committed_database, monkeypatch, zone, month):
    from main import app

    monkeypatch.setenv("TZ", zone)
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    _, start, end = month_bounds(month, timezone_name=zone)
    before = start - timedelta(minutes=1)
    in_month = start + timedelta(minutes=30)
    if zone == "America/Havana":
        # Both occurrences of midnight are inside the month, not just fold 1.
        assert in_month.astimezone(ZoneInfo(zone)).fold == 0
        assert (in_month + timedelta(hours=1)).astimezone(ZoneInfo(zone)).fold == 1

    async with committed_database.begin() as writer:
        permission = {p.code: p for p in (await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["DASHBOARD_ACCESS", "AGENT_MANAGE_ALL"],
        )))).all()}
        reader = Role(code="synthetic-dashboard-reader", privileges=[permission["DASHBOARD_ACCESS"]])
        global_role = Role(code="synthetic-dashboard-global", privileges=list(permission.values()))
        no_dashboard = Role(code="synthetic-dashboard-no-access", privileges=[permission["AGENT_MANAGE_ALL"]])
        owner = UserModel(email="synthetic-dashboard-owner@example.test", hashed_password="unused", is_active=True, language="en")
        peer = UserModel(email="synthetic-dashboard-other@example.test", hashed_password="unused", is_active=True)
        empty = UserModel(email="synthetic-dashboard-empty@example.test", hashed_password="unused", is_active=True)
        title = Title(label="Synthetic monthly team", gender="X")
        team = TeamModel(name="Synthetic dashboard dialogue team")
        writer.add_all([reader, global_role, no_dashboard, owner, peer, empty, title, team])
        await writer.flush()
        writer.add_all([Assignment(user_id=owner.id, role_id=reader.id, is_default=True),
                        Assignment(user_id=owner.id, role_id=global_role.id),
                        Assignment(user_id=owner.id, role_id=no_dashboard.id),
                        Assignment(user_id=empty.id, role_id=reader.id, is_default=True)])
        own = Agent(user_id=owner.id, title_id=title.id, code="synthetic-dashboard-own", first_name="  Camille",
                    last_name="Reader  ", avatar=b"synthetic", job_title="Synthetic coordinator")
        idle = Agent(user_id=owner.id, title_id=title.id, code="synthetic-dashboard-idle", first_name="Dorian", last_name="Idle")
        other = Agent(user_id=peer.id, title_id=title.id, code="synthetic-dashboard-other", first_name="Other", last_name="Agent")
        archived = Agent(user_id=owner.id, title_id=title.id, code="synthetic-dashboard-retired", first_name="Archived",
                         last_name="Agent", deleted_at=in_month)
        provider = LLMProvider(name="Synthetic configured provider", base_url="http://unused.example.test", configuration={})
        writer.add_all([own, idle, other, archived, provider])
        await writer.flush()
        ids = own.id, idle.id, other.id, archived.id
        writer.add_all([AgentTeamModel(agent_id=other.id, team_id=team.id), TeamUserModel(user_id=owner.id, team_id=team.id)])
        llm = LLM(llm_provider_id=provider.id, code="synthetic-configured-model", llm_name="configured", label="Synthetic configured model")
        retired_llm = LLM(llm_provider_id=provider.id, code="synthetic-retired-model", llm_name="retired", label="Unlisted name",
                          deleted_at=in_month)
        writer.add_all([llm, retired_llm])
        await writer.flush()

        def task(label, agent, status, *, at=in_month, data=None, deleted=None):
            return Task(label=label, agent_id=agent, status=status, created_at=at, data=data, deleted_at=deleted)

        previous = task("Previous", own.id, TaskStatus.ERROR, at=before)
        success = task("Success", own.id, TaskStatus.SUCCESS, at=start)
        teammate = task("Teammate", other.id, TaskStatus.SUCCESS)
        old = task("Excluded archived task", own.id, TaskStatus.SUCCESS,
                   at=datetime(2018, 1, 1, tzinfo=timezone.utc), deleted=in_month)
        writer.add_all([previous, success, teammate, old,
            task("Missing facts", own.id, TaskStatus.SUCCESS, data={"objective_blocker": "Synthetic blocker"}),
            task("Skipped plan", own.id, TaskStatus.ERROR, data={"plan_skipped": True}),
            task("Current failure", own.id, TaskStatus.ERROR),
            task("Archived agent history", archived.id, TaskStatus.SUCCESS),
            task("Unassigned", None, TaskStatus.ERROR)])
        await writer.flush()

        def call(cost, *, at=in_month, who=None, link=None, configured=None, status="completed", **values):
            return LLMCall(agent_id=who, task_id=link, llm_id=configured, started_at=at, status=status,
                cost=cost, inference_cost=cost + 1, total_tokens=10 * cost, input_tokens=8 * cost,
                output_tokens=2 * cost, duration=999 if status == "running" else 2 * cost + 2, **values)

        writer.add_all([
            call(1, at=before, link=previous.id, status="error"),
            call(2, at=start, link=success.id, configured=llm.id, provider_name="Former name"),
            call(3, who=own.id, status="running", configured=llm.id, provider_name="Other former name"),
            call(4, who=other.id, effective_model="Team-only usage"),
            call(5, requested_model="Unassigned usage"),
            call(6, who=own.id, link=teammate.id, configured=retired_llm.id, error="Synthetic completed with error",
                 requested_model="Retired model fallback", provider_name="Historical provider"),
            call(7, link=old.id, effective_model="Archived-task usage"),
            call(8, who=own.id, deleted_at=in_month, effective_model="Historical deleted call"),
            call(9, who=archived.id, effective_model="Archived-agent usage"),
            call(100, at=end, who=own.id),
            call(0, at=datetime(2019, 6, 15, tzinfo=timezone.utc), who=other.id),
        ])

        def headers(user, role):
            token = create_access_token({"sub": user.email, "user_id": user.id, "auth_version": user.auth_version, "role_id": role.id})
            return {"Authorization": f"Bearer {token}"}

        managed, unrestricted, denied, no_agents = headers(owner, reader), headers(owner, global_role), headers(owner, no_dashboard), headers(empty, reader)
        global_role_id, global_privilege = global_role.id, permission["AGENT_MANAGE_ALL"].id
        dashboard_privilege = permission["DASHBOARD_ACCESS"].id
        retired_model_id = retired_llm.id

    path = "/api/dashboard"
    async with _standalone(settings.POSTGRES_DB) as rust, httpx.AsyncClient(
        transport=httpx.ASGITransport(app=app), base_url="http://localhost",
    ) as python:
        flat = await python.get(path, params={"month": month}, headers=managed)
        assert flat.status_code == 200, flat.text
        local = flat.json()
        assert local["month"] == month and [point["agent_id"] for point in local["agents"]] == list(ids[:2])
        assert local["agents"][0]["agent_name"] == "Camille Reader"
        assert local["agents"][0]["has_avatar"] is True and local["agents"][1]["tasks"] == 0
        assert (local["totals"]["tasks"], local["totals"]["successful_tasks"], local["totals"]["task_errors"]) == (4, 1, 1)
        assert (local["totals"]["llm_calls"], local["totals"]["llm_errors"], local["totals"]["cost"]) == (4, 1, 19.0)
        assert local["totals"]["average_llm_duration"] == pytest.approx((6 + 14 + 18) / 3)
        assert local["previous_totals"]["cost"] == 1.0 and local["previous_totals"]["incidents"] == 2
        assert "2019-06" not in local["available_months"] and "2018-01" not in local["available_months"]
        labels = {row["llm_label"]: row for row in local["daily_usage"]}
        configured = labels["Synthetic configured model"]
        assert configured["provider_name"] == "Synthetic configured provider" and configured["calls"] == 2
        assert configured["date"] == month + "-01"
        assert labels["Retired model fallback"]["llm_key"] == f"llm:{retired_model_id}"
        global_result = (await python.get(path, params={"month": month}, headers=unrestricted)).json()
        assert {row["agent_id"] for row in global_result["agents"]} >= set(ids[:3])
        assert ids[3] not in {row["agent_id"] for row in global_result["agents"]}
        assert global_result["totals"]["cost"] == 44.0 and "2019-06" in global_result["available_months"]

        async def same(headers=None, status=200, **parameters):
            expected = await python.get(path, params=parameters, headers=headers)
            actual = await rust.get(path, params=parameters, headers=headers)
            assert actual.status_code == expected.status_code == status, (actual.text, expected.text)
            assert actual.json() == expected.json()
            return actual.json()

        assert await same(managed, month=month) == local
        assert await same(unrestricted, month=month) == global_result
        absent = await same(no_agents, month="2000-02")
        assert absent["agents"] == absent["daily_usage"] == [] and absent["totals"]["cost"] == 0
        assert "2000-02" in absent["available_months"]
        await same(no_agents)
        await same(None, 401, month=month)
        await same(denied, 403, month=month)
        for value in ("", "2026-13", "2026-1", "0000-01", "9999-12", "２０２６-０１"):
            await same(managed, 422, month=value)
        await same(no_agents, month="２０２６-01")

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == global_role_id, RolePrivilege.privilege_id == global_privilege,
            ))
        assert await same(unrestricted, month=month) == local
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == global_role_id, RolePrivilege.privilege_id == dashboard_privilege,
            ))
        await same(unrestricted, 403, month=month)
