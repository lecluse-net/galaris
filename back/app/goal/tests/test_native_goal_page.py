"""Compare the browser GoalPage against the original API on one isolated database."""

from datetime import datetime, timezone
from hashlib import sha256
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.document import Document
from app.goal.models import Goal, GoalCategory, GoalCycle, GoalCycleStatus, GoalReferrerType, GoalStatus, GoalVerdict
from app.llm.profile_models import LlmProfile
from app.llm.provider_models import LLM, LLMProvider
from app.task.models import Task, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.database.database import db_session_ctx
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, params_service
from core.settings import settings
from core.storage import resources
from core.user.models import User
from core.user.user_service import encrypt_password
from tests.native_storage import StorageMounts, native_storage_mounts as native_storage_mounts


@pytest.mark.asyncio
async def test_goal_page_filters_the_live_hierarchy_before_pagination_and_costs(
    committed_database: async_sessionmaker[AsyncSession], native_storage_mounts: StorageMounts,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setenv("TZ", "UTC")
    # The ASGI oracle was imported under test-specific resource isolation.
    # Give the real native provider and the Rust process the same mounted bytes.
    monkeypatch.setitem(resources._providers, "native", resources.NativeFileStorage(native_storage_mounts.memory))
    password = "A synthetic goal-page login at noon 542"
    email = "goal-page-reader@example.com"
    fixed = datetime(2092, 8, 20, 2, tzinfo=timezone.utc)
    legacy_tracking = "<p>Synthetic amber needle in the legacy native store.</p>"
    async with committed_database.begin() as writer:
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["GOAL_ACCESS", "AGENT_MANAGE_ALL"],
        )))}
        role = Role(code="synthetic-goal-page-visible", privileges=[privileges["GOAL_ACCESS"]])
        user = User(email=email, hashed_password=encrypt_password(password), is_active=True, language="en")
        outsider = User(email="goal-page-neighbor@example.com", hashed_password=encrypt_password(password),
                        is_active=True, language="en")
        title = Title(label="Synthetic Goal Page", gender="F")
        writer.add_all([role, user, outsider, title])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        zora = Agent(user_id=user.id, title_id=title.id, code="synthetic-page-zora", first_name="Zora", last_name="Synthetic")
        alice = Agent(user_id=user.id, title_id=title.id, code="synthetic-page-alice", first_name="Alice", last_name="Synthetic")
        outside = Agent(user_id=outsider.id, title_id=title.id, code="synthetic-page-other", first_name="Outside", last_name="Synthetic")
        alpha = GoalCategory(label="alpha list", created_by=user.id)
        zeta = GoalCategory(label="Zeta list", created_by=user.id)
        private = GoalCategory(label="Private neighbor list", created_by=outsider.id)
        writer.add_all([zora, alice, outside, zeta, alpha, private])
        await writer.flush()

        async def goal(label: str, agent: Agent, category: GoalCategory | None, *,
                       parent: Goal | None = None, referrer: Agent | None = None,
                       status: GoalStatus = GoalStatus.ACTIVE, retrospective: bool = False,
                       off_row: bool = False, archived: bool = False) -> Goal:
            id, tracking_id, resource_id = uuid4(), uuid4(), uuid4()
            text = legacy_tracking if off_row else f"<p>Synthetic tracking for {label}.</p>"
            if off_row:
                path = native_storage_mounts.memory / str(resource_id)[:2] / str(resource_id)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(text.encode())
            writer.add(Document(id=tracking_id, title=f"Tracking {label}", owner_agent_id=agent.id,
                                provider_code="native", resource_id=str(resource_id),
                                content=None if off_row else text, search_text=text,
                                content_hash=sha256(text.encode()).hexdigest(), size_bytes=len(text.encode()),
                                content_profile_version=1, deletion_protected=True,
                                metadata_={"goal_id": str(id), "goal_document_kind": "tracking"}))
            await writer.flush()
            saved = Goal(id=id, title=label, description="<p>Synthetic goal description.</p>", agent_id=agent.id,
                         tracking_document_id=tracking_id, category_id=category.id if category else None,
                         parent_goal_id=parent.id if parent else None, status=status,
                         referrer_type=GoalReferrerType.AGENT if referrer else None,
                         referrer_agent_id=referrer.id if referrer else None,
                         is_weekly_retrospective=retrospective, deleted_at=fixed if archived else None,
                         schedule_enabled=off_row, schedule=[{"weekdays":[fixed.weekday()],
                                                            "start_time":"09:00", "end_time":"10:00"}] if off_row else [],
                         next_cycle_at=fixed if off_row else None)
            writer.add(saved)
            await writer.flush()
            return saved

        root = await goal("Zeta branch", zora, alpha, referrer=alice, off_row=True)
        child = await goal("Leaf in branch", alice, zeta, parent=root, status=GoalStatus.PAUSED)
        first = await goal("Able root", alice, alpha, status=GoalStatus.COMPLETED)
        secondary = await goal("Secondary root", zora, zeta, status=GoalStatus.ERROR)
        hidden_owner = await goal("Hidden owner", outside, private)
        orphan = await goal("Orphan in view", zora, alpha, parent=hidden_owner)
        weekly = await goal("Weekly journal", alice, None, retrospective=True)
        hidden_referrer = await goal("Hidden referrer", zora, alpha, referrer=outside)
        removed = await goal("Archived objective", zora, alpha, archived=True)

        in_progress = Task(label="Synthetic current Goal task", agent_id=zora.id, status=TaskStatus.EXEC, cost=5.0)
        old = Task(label="Synthetic settled Goal task", agent_id=zora.id, status=TaskStatus.SUCCESS, cost=55.0)
        deleted = Task(label="Synthetic archived Goal task", agent_id=alice.id, status=TaskStatus.SUCCESS,
                       cost=99.0, deleted_at=fixed)
        writer.add_all([in_progress, old, deleted])
        await writer.flush()
        writer.add_all([
            GoalCycle(goal_id=root.id, task_id=old.id, sequence=1, status=GoalCycleStatus.DECIDED,
                      verdict=GoalVerdict.CONTINUE, task_finished_at=fixed, task_cost=2.0, judge_cost=0.75),
            GoalCycle(goal_id=root.id, task_id=in_progress.id, sequence=2, task_cost=90.0, judge_cost=1.25),
            GoalCycle(goal_id=child.id, task_id=deleted.id, sequence=1, task_cost=1.0, judge_cost=0.5),
            GoalCycle(goal_id=hidden_referrer.id, sequence=1, task_cost=123.0, judge_cost=10.0),
        ])
        provider = LLMProvider(name="Synthetic decision provider", base_url="http://127.0.0.1:9/v1", is_active=False)
        writer.add(provider)
        await writer.flush()
        model = LLM(llm_provider_id=provider.id, code="synthetic-goal-page-decision", label="Synthetic decision model",
                    llm_name="synthetic-goal-page-model", primary_capability="chat", service_capabilities=["chat", "decision"])
        writer.add(model)
        await writer.flush()
        profile = LlmProfile(code="synthetic-goal-page-profile", label="Synthetic Goal Page profile", decision_llm_id=model.id)
        writer.add(profile)
        await writer.flush()
        await writer.merge(Param(name=Params.LLM_PROFILE_ID, value=str(profile.id)))
        await writer.merge(Param(name=Params.GOAL_RUNTIME_SETTINGS, value='{"globally_paused": false}'))
        expected = [str(item.id) for item in (first, root, child, secondary, orphan, weekly)]
        archived_id, hidden_id, foreign_id = str(removed.id), str(hidden_referrer.id), str(hidden_owner.id)
        alpha_id, zeta_id, private_id, role_id = alpha.id, zeta.id, private.id, role.id
        alice_id, zora_id, outside_user, delegation_code = alice.id, zora.id, outsider.id, privileges["AGENT_MANAGE_ALL"].id
        model_id, live_task_id = model.id, str(in_progress.id)

    async with committed_database() as db:
        token = db_session_ctx.set(db)
        try:
            await params_service.load_params()
        finally:
            db_session_ctx.reset(token)

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        login = await native.post("/api/auth/login-json", json={"email": email, "password": password})
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
        path = "/api/goals"

        async def same(query: str, status: int = 200) -> dict:
            oracle = await legacy.get(path + query, headers=headers)
            assert oracle.status_code == status, oracle.text
            measured = await native.get(path + query, headers=headers)
            assert measured.status_code == status, (measured.text, oracle.text)
            assert measured.json() == oracle.json(), (measured.text, oracle.text)
            assert "set-cookie" not in measured.headers
            return measured.json()

        # Assert meaningful legacy data before comparing to the Rust mount so
        # the same test gives a clear baseline on an image without the route.
        reference = (await legacy.get(path, headers=headers)).json()
        assert [item["id"] for item in reference["items"]] == expected
        assert reference["summary"] == {"active": 3, "paused": 1, "completed": 1, "errors": 1, "total_cost": 10.5}
        assert reference["tracking_llm_configured"] is True
        page = await same("")
        by_id = {item["id"]: item for item in page["items"]}
        assert by_id[expected[1]]["tracking_content"] == legacy_tracking
        assert by_id[expected[1]]["current_task_id"] == live_task_id
        assert by_id[expected[1]]["next_cycle_at"] == fixed.replace(hour=9).isoformat().replace("+00:00", "Z")
        assert by_id[expected[2]]["category_id"] == zeta_id and by_id[expected[2]]["effective_category_id"] == alpha_id
        assert by_id[expected[4]]["effective_category_id"] is None
        assert {archived_id, hidden_id, foreign_id}.isdisjoint(by_id)
        empty_page = await same("?skip=600&limit=500")
        assert empty_page["items"] == [] and empty_page["total"] == 6 and empty_page["summary"] == page["summary"]
        one = await same("?limit=1&skip=1&sort_by=agent&descending=1")
        assert [item["id"] for item in one["items"]] == [expected[2]] and one["summary"] == page["summary"]
        category = await same(f"?category_id={alpha_id}&uncategorized=true&sort_by=title&descending=yes")
        assert [item["id"] for item in category["items"]] == [expected[1], expected[2], expected[0]]
        assert (await same(f"?category_id={private_id}"))["total"] == 0
        assert (await same("?uncategorized=on"))["total"] == 2
        assert (await same(f"?is_weekly_retrospective=true&agent_id={alice_id}"))["total"] == 1
        assert (await same(f"?status=PAUSED&agent_id={zora_id}"))["total"] == 0
        assert (await same("?status=ERROR&is_weekly_retrospective=false"))["total"] == 1
        found = await same("?q=amber+Alice&limit=1")
        assert [item["id"] for item in found["items"]] == [expected[1]]
        assert found["summary"]["total_cost"] == 9.0
        assert (await same("?q=amber+unrelated"))["total"] == 0

        await same("?skip=-1&limit=501&agent_id=x&status=unknown&category_id=0&uncategorized=x&is_weekly_retrospective=x&sort_by=x&descending=x", 422)
        assert (await native.get(path)).status_code == 401
        async with committed_database.begin() as writer:
            writer.add(RolePrivilege(role_id=role_id, privilege_id=delegation_code))
        global_page = await same("")
        assert global_page["total"] == 8 and global_page["summary"]["total_cost"] == 143.5
        globally_visible = {item["id"]: item for item in global_page["items"]}
        assert globally_visible[foreign_id]["category_id"] is None
        assert globally_visible[foreign_id]["effective_category_id"] is None
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == delegation_code))
            transfer = await writer.get(Agent, alice_id)
            assert transfer is not None
            transfer.user_id = outside_user
            retired_model = await writer.get(LLM, model_id)
            assert retired_model is not None
            retired_model.deleted_at = fixed
        live = await same("")
        assert {item["id"] for item in live["items"]} == {expected[3], expected[4]}
        assert live["tracking_llm_configured"] is False
        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.role_id == role_id))
        assert (await native.get(path, headers=headers)).status_code == 403
