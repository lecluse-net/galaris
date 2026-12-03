"""Exercise the Goal and tracking provisioned by real native HTTP signup."""

import asyncio
from datetime import datetime, timedelta, timezone
from hashlib import sha256
import json
from zoneinfo import ZoneInfo

import httpx
import pytest
from sqlalchemy import func, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.dbadmin import register_dbadmin
from app.agent.models import Agent
from app.connection import Connection
from app.document import Document, DocumentRevision, DocumentSharingIntent
from app.goal import calendar, retrospective
from app.goal.models import Goal, GoalCalendarPlan, GoalCycle, GoalOccurrence, GoalStatus
from app.goal.schemas import GoalRecurrence
from app.share import ShareConfig, ShareEffectiveAccess
from app.skill import AgentSkill
from app.task import Task
from core.database import get_db_session, middleware as database_middleware, run_postgres_command
from core.dbadmin import DbAdminRegistry
from core.dbadmin.orchestrator import _native_environment
from core.http.tests.test_native_http import _standalone
from core.i18n import t
from core.params import Param, Params
from core.settings import settings


_PASSWORD = "Synthetic-weekly-goal-902"


async def _signup(client: httpx.AsyncClient, email: str) -> httpx.Response:
    signup = await client.post("/api/auth/register", json={"email": email, "password": _PASSWORD})
    assert signup.status_code == 201 and "Set-Cookie" not in signup.headers, signup.text
    return signup


async def _login(client: httpx.AsyncClient, email: str) -> dict[str, str]:
    login = await client.post("/api/auth/login-json", json={"email": email, "password": _PASSWORD})
    assert login.status_code == 200, login.text
    return {"Authorization": f"Bearer {login.json()['access_token']}"}


async def _replay() -> bytes:
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    return await run_postgres_command("/usr/local/bin/galaris-runtime", "dbadmin-run-native-data",
                                      {"key": "app.agent.initial_galaris"}, timeout=30,
                                      protected_environment=_native_environment(registry.actions, *registry.data_contributions()))


@pytest.mark.asyncio
async def test_native_signup_stages_private_tracking_and_a_weekly_local_clock(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    zone = ZoneInfo("America/New_York")
    monkeypatch.setenv("TZ", zone.key)
    async with committed_database.begin() as writer:
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        account = (await _signup(native, "synthetic-goal-owner@example.com")).json()
        headers = await _login(native, account["email"])
        async with get_db_session() as db:
            goal = (await db.scalars(select(Goal).where(Goal.is_weekly_retrospective))).one()
            agent = await db.get(Agent, goal.agent_id)
            assert agent is not None and agent.user_id == account["id"]
            assert goal.title == t("goal_retrospective.title", "fr")
            assert goal.description == f"<p>{t('goal_retrospective.description', 'fr')}</p>"
            assert goal.status == GoalStatus.ACTIVE and goal.referrer_type is None
            assert goal.referrer_max_reminders == 0 and goal.cycle_delay_seconds is None
            assert goal.next_cycle_at is None and goal.manual_run_requested_at is None
            plan = (await db.scalars(select(GoalCalendarPlan).where(GoalCalendarPlan.goal_id == goal.id))).one()
            assert plan.valid_until is None and plan.title == goal.title and plan.config == goal.recurrence
            config = GoalRecurrence.model_validate(plan.config)
            assert config.timezone == zone.key and config.frequency == "WEEKLY"
            assert config.interval == 1 and config.max_lateness_minutes == 1440
            weekday, offset = divmod(agent.id % 35, 7)
            local = plan.valid_from.astimezone(zone)
            expected = (local + timedelta(days=(weekday - local.weekday()) % 7)).replace(
                hour=9 + offset, minute=0, second=0, microsecond=0,
            )
            if expected <= local:
                expected += timedelta(days=7)
            assert config.start_at == expected and config.start_at.utcoffset() == expected.utcoffset()
            assert plan.next_at == expected.astimezone(timezone.utc)
            # Use this persisted configuration as the existing agenda reader
            # does across a DST change, not a synthetic fixed-offset recurrence.
            upcoming_year = expected.year + 1
            winter = calendar.next_passage(config, datetime(upcoming_year, 2, 1, tzinfo=timezone.utc))
            summer = calendar.next_passage(config, datetime(upcoming_year, 7, 1, tzinfo=timezone.utc))
            assert winter is not None and summer is not None
            for passage, shift in ((winter, -5), (summer, -4)):
                wall_time = passage.astimezone(zone)
                assert (wall_time.weekday(), wall_time.hour, wall_time.minute) == (weekday, 9 + offset, 0)
                assert wall_time.utcoffset() == timedelta(hours=shift)

            document = await db.get(Document, goal.tracking_document_id)
            assert document is not None
            assert document.title == f"{goal.title} — Suivi" and document.content == ""
            assert (document.owner_agent_id, document.owner_user_id) == (agent.id, None)
            assert (document.document_format, document.media_type, document.deletion_protected) == ("text", "text/html", True)
            assert document.metadata_ == {"goal_id": str(goal.id), "goal_document_kind": "tracking"}
            assert document.keywords == ["goal", "tracking"] and document.content_hash == sha256(b"").hexdigest()
            revision = (await db.scalars(select(DocumentRevision).where(DocumentRevision.document_id == document.id))).one()
            assert revision.revision == document.revision == 1 and revision.author_agent_id == agent.id
            assert revision.content == "" and revision.content_hash == document.content_hash
            assert revision.resource_id == document.resource_id and revision.document_content_version
            policy = await db.get(ShareConfig, document.share_id)
            assert policy is not None and (policy.global_access, policy.group_access) == (0, 0)
            intent = await db.get(DocumentSharingIntent, document.share_id)
            assert intent is not None and (intent.global_access, intent.group_access, intent.grants) == (0, 0, [])
            access = (await db.scalars(select(ShareEffectiveAccess).where(ShareEffectiveAccess.share_id == document.share_id))).one()
            assert (access.agent_id, access.user_id, access.can_write) == (agent.id, None, True)
            assert await db.scalar(select(GoalOccurrence.id)) is None
            assert await db.scalar(select(GoalCycle.id)) is None
            assert await db.scalar(select(Task.id)) is None
            assert await retrospective.ensure_weekly_retrospective(agent.id) is None
            agent_id, goal_id, document_id = agent.id, goal.id, document.id
            await db.merge(Param(name=Params.ALLOW_USER_REGISTRATION, value="true"))

        agent_card = await native.get(f"/api/agents/{agent_id}", headers=headers)
        assert agent_card.status_code == 200 and agent_card.json()["is_owner"]
        goal_path = f"/api/goals/{goal_id}"
        read = await legacy.get(goal_path, headers=headers)
        assert read.status_code == 200, read.text
        assert read.json()["tracking_content"] == "" and read.json()["is_weekly_retrospective"]
        paused = await legacy.post(f"{goal_path}/pause", headers=headers, json={"expected_revision": read.json()["revision"]})
        assert paused.status_code == 200, paused.text
        member = (await _signup(native, "synthetic-goal-neighbor@example.com")).json()
        unprivileged = await _login(native, member["email"])
        assert (await legacy.get(goal_path, headers=unprivileged)).status_code == 403
        assert json.loads(await _replay()) == {"kind": "reconciler"}
        async with get_db_session() as db:
            saved = (await db.scalars(select(Goal))).one()
            assert (saved.id, saved.tracking_document_id, saved.status) == (goal_id, document_id, GoalStatus.PAUSED)
            assert await db.scalar(select(func.count()).select_from(DocumentRevision)) == 1
            assert await db.scalar(select(func.count()).select_from(GoalCalendarPlan)) == 1


@pytest.mark.asyncio
async def test_native_goal_schedule_failure_leaves_no_partial_proposal_and_replays_once(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("TZ", "Asia/Kathmandu")
    async with committed_database.begin() as writer:
        await writer.execute(text("ALTER TABLE public.goal_calendar_plans ADD CONSTRAINT synthetic_block_schedule CHECK (false)"))

    async with _standalone(settings.POSTGRES_DB) as native:
        account = (await _signup(native, "synthetic-goal-rollback@example.com")).json()
        headers = await _login(native, account["email"])
        with pytest.raises(RuntimeError, match="create initial retrospective Goal and schedule: SQLSTATE 23514"):
            await _replay()
        async with get_db_session() as db:
            # The root account is committed, but both initializations rolled
            # back the Agent, every grant, the private Text and its ACL/revision.
            for model in (Agent, Connection, AgentSkill, Document, DocumentRevision, ShareConfig, ShareEffectiveAccess,
                          Goal, GoalCalendarPlan, Task):
                assert await db.scalar(select(func.count()).select_from(model)) == 0, model.__name__
            assert await db.scalar(select(Param.value).where(Param.name == Params.GALARIS_AGENT_ID)) is None
            await db.execute(text("ALTER TABLE public.goal_calendar_plans DROP CONSTRAINT synthetic_block_schedule"))
            await db.merge(Param(name=Params.ALLOW_USER_REGISTRATION, value="true"))

        retry, replay = await asyncio.gather(_signup(native, "synthetic-goal-retry@example.com"), _replay())
        assert retry.json()["id"] != account["id"] and json.loads(replay) == {"kind": "reconciler"}
        async with get_db_session() as db:
            agent = (await db.scalars(select(Agent))).one()
            assert agent.user_id == account["id"]
            goal = (await db.scalars(select(Goal))).one()
            assert goal.agent_id == agent.id
            plan = (await db.scalars(select(GoalCalendarPlan))).one()
            assert plan.goal_id == goal.id
            config = GoalRecurrence.model_validate(plan.config)
            assert config.timezone == "Asia/Kathmandu" and config.start_at.utcoffset() == timedelta(hours=5, minutes=45)
            assert plan.next_at == config.start_at
            document = (await db.scalars(select(Document))).one()
            assert document.id == goal.tracking_document_id
            assert await db.scalar(select(func.count()).select_from(DocumentRevision)) == 1
            assert await db.scalar(select(Task.id)) is None
            agent_id = agent.id
        current = await native.get(f"/api/agents/{agent_id}", headers=headers)
        assert current.status_code == 200 and current.json()["user"]["id"] == account["id"]
