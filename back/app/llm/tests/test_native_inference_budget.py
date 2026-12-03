"""Rehearse the two reads used by the browser's Estimation page without an SDK."""

from datetime import datetime, timedelta, timezone
from decimal import Decimal
from typing import Any
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.budget_models import InferenceBudget, InferenceCreditGrant, InferenceCreditRequest
from app.llm.models import LLMCall
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user import create_access_token
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_estimation_budget_reads_preserve_web_acl_decimals_and_live_team_scopes(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic account budget 927 across the hills"
    admin_email, manager_email, member_email, other_email = (
        f"native-budget-{name}@example.com" for name in ("admin", "manager", "member", "other")
    )
    now = datetime.now(timezone.utc)
    session = (now - timedelta(minutes=9)).replace(microsecond=654321)
    url = "/api/llm-budget"
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert signed.status_code == 200, signed.text
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        async def same(path: str, status: int, headers: dict[str, str] | None = None) -> dict[str, Any]:
            candidate, oracle = await native.get(url + path, headers=headers), await legacy.get(url + path, headers=headers)
            assert candidate.status_code == oracle.status_code == status, (candidate.text, oracle.text)
            assert candidate.headers.get("WWW-Authenticate") == oracle.headers.get("WWW-Authenticate")
            received, expected = candidate.json(), oracle.json()
            if status == 422 and isinstance(received["detail"], list) and isinstance(expected["detail"], list):
                # The API contract is the rejected field and validation code.
                # Pydantic's additional raw input/context are not shared by all clients.
                def issues(response: httpx.Response) -> list[tuple[list[str], str]]:
                    return [(item["loc"], item["type"]) for item in response.json()["detail"]]
                assert issues(candidate) == issues(oracle), (received, expected)
            else:
                assert received == expected, (received, expected)
            return received

        await same("/me", 401)
        await same("/managed", 401)
        created = await native.post("/api/auth/register", json={"email": admin_email, "password": password})
        assert created.status_code == 201, created.text
        admin_id = created.json()["id"]
        hashed = encrypt_password(password)
        async with committed_database.begin() as writer:
            own_edit = (await writer.scalars(select(Privilege).where(Privilege.code == "LLM_BUDGET_EDIT_OWN"))).one()
            role = Role(code="synthetic-budget-own-edit", privileges=[own_edit])
            manager = User(email=manager_email, display_name="Synthetic manager", hashed_password=hashed, is_active=True)
            member = User(email=member_email, display_name="", hashed_password=hashed, is_active=True)
            other = User(email=other_email, display_name="Other account", hashed_password=hashed, is_active=True)
            disabled = User(email="native-budget-disabled@example.invalid", hashed_password=hashed, is_active=False)
            writer.add_all([role, manager, member, other, disabled])
            writer.add_all([
                User(email=f"native-budget-page-{n}@example.invalid", hashed_password=hashed, is_active=True)
                for n in range(10)
            ])
            await writer.flush()
            manager_id, member_id, other_id, disabled_id = manager.id, member.id, other.id, disabled.id
            edit = Assignment(user_id=member.id, role_id=role.id, is_default=True)
            active_teams = [TeamModel(name=f"Synthetic management team {n}", manager_user_id=manager.id) for n in range(2)]
            retired = TeamModel(name="Retired synthetic team", manager_user_id=manager.id, deleted_at=now)
            inactive_manager = TeamModel(name="Disabled synthetic manager", manager_user_id=disabled.id)
            writer.add_all([edit, *active_teams, retired, inactive_manager])
            await writer.flush()
            retire_ids = [team.id for team in active_teams]
            assignment_id = edit.id
            writer.add_all([
                *(TeamUserModel(team_id=team.id, user_id=member_id) for team in active_teams),
                TeamUserModel(team_id=active_teams[0].id, user_id=manager_id),
                TeamUserModel(team_id=active_teams[0].id, user_id=disabled_id),
                TeamUserModel(team_id=retired.id, user_id=other_id),
                TeamUserModel(team_id=inactive_manager.id, user_id=other_id),
                InferenceBudget(user_id=member_id, session_started_at=session, weekly_reset_hour=25,
                                session_limit=Decimal("1.500003"), monthly_limit=Decimal("500.000007")),
                InferenceBudget(user_id=manager_id, session_started_at=now - timedelta(hours=5, minutes=1),
                                session_limit=Decimal("0")),
                LLMCall(user_id=member_id, started_at=session, status="error", deleted_at=now,
                        cost=0.1, inference_cost=1.500001),
                LLMCall(user_id=member_id, started_at=session + timedelta(seconds=1), status="completed",
                        cost=0.750004, inference_cost=0.001),
                LLMCall(user_id=member_id, started_at=session - timedelta(microseconds=1), status="completed",
                        cost=10, inference_cost=0),
                LLMCall(user_id=member_id, started_at=session + timedelta(hours=5), status="running",
                        cost=40, inference_cost=0),
                LLMCall(user_id=other_id, started_at=session, status="completed", cost=100, inference_cost=0),
                InferenceCreditGrant(id=uuid4(), user_id=member_id, period="session", window_start=session, amount=Decimal("0.75")),
                InferenceCreditGrant(id=uuid4(), user_id=member_id, period="session", window_start=None, amount=Decimal("99")),
                InferenceCreditGrant(id=uuid4(), user_id=member_id, period="session",
                                     window_start=session - timedelta(hours=8), amount=Decimal("88")),
                InferenceCreditRequest(id=uuid4(), user_id=other_id, period="monthly", amount=Decimal("41"), status="pending"),
                *(InferenceCreditRequest(id=uuid4(), user_id=member_id, period="monthly",
                                         amount=Decimal("2.000001"), status="rejected",
                                         created_at=session - timedelta(seconds=n)) for n in range(27)),
            ])

        admin = await login(admin_email)
        manager = await login(manager_email)
        member = await login(member_email)
        other = await login(other_email)
        stale = create_access_token({"sub": member_email, "user_id": member_id})
        for path in ("/me", "/managed"):
            await same(path, 403, {"Authorization": f"Bearer {stale}"})
        token = await native.post("/api/auth/me/tokens", headers=admin, json={"label": "Synthetic budget API token"})
        assert token.status_code == 201, token.text
        machine = {"Authorization": f"Bearer {token.json()['token']}"}
        for path in ("/me", "/managed"):
            await same(path, 403, machine)

        own = await same("/me", 200, member)
        assert own["can_request_credit"] and own["can_configure_own"]
        account = own["account"]
        assert (account["user_id"], account["label"]) == (member_id, member_email)
        assert len(account["requests"]) == 25
        session_window, weekly, monthly = account["envelopes"]
        assert datetime.fromisoformat(session_window["starts_at"]) == session
        assert datetime.fromisoformat(session_window["resets_at"]) == session + timedelta(hours=5)
        assert session_window["spent"] == "2.250005"
        assert session_window["granted"] == "0.750000"
        assert session_window["limit"] == "1.500003" and session_window["exhausted"]
        weekly_start = datetime.fromisoformat(weekly["starts_at"])
        assert (weekly_start.weekday(), weekly_start.hour) == (1, 1)
        assert datetime.fromisoformat(monthly["starts_at"]).day == 1
        assert weekly["limit"] is None and monthly["limit"] == "500.000007"
        dormant = (await same("/me", 200, manager))["account"]["envelopes"][0]
        assert dormant == {"period": "session", "starts_at": None, "resets_at": None,
                           "granted": "0.000000", "spent": "0.000000", "limit": "0.000000", "exhausted": True}
        isolated = await same("/me", 200, other)
        assert not isolated["can_request_credit"] and not isolated["can_configure_own"]
        assert all(window["limit"] is None for window in isolated["account"]["envelopes"])
        assert (await same("/managed", 200, other)) == {"items": [], "total": 0}
        assert (await same("/managed", 200, manager)) == {
            "items": [{**account, "can_configure": True, "can_manage_credits": True}], "total": 1,
        }
        await same("/managed?configure=true", 403, manager)
        for query in ("page=0", "page_size=9", "page_size=11", "page_size=501", "configure=perhaps"):
            await same(f"/managed?{query}", 422, manager)
        first = await same("/managed?page_size=10&configure=true", 200, admin)
        second = await same("/managed?page=2&page_size=10", 200, admin)
        ids = [row["user_id"] for row in first["items"] + second["items"]]
        assert len(ids) == first["total"] == second["total"] == 13
        assert sorted(set(ids)) == ids and admin_id not in ids and disabled_id not in ids
        assert all(row["can_configure"] and not row["can_manage_credits"] and not row["requests"]
                   for row in first["items"] + second["items"])
        assert await same("/managed?configure=false", 200, admin) == {"items": [], "total": 0}

        async with committed_database.begin() as writer:
            delegated = TeamModel(name="New synthetic admin team", manager_user_id=admin_id)
            writer.add(delegated)
            await writer.flush()
            writer.add(TeamUserModel(team_id=delegated.id, user_id=other_id))
            policy = await writer.get(InferenceBudget, member_id)
            assert policy is not None and policy.session_started_at == session
            assert await writer.get(InferenceBudget, other_id) is None
            assignment = await writer.get(Assignment, assignment_id)
            assert assignment is not None
            assignment.soft_delete()
            for identity in retire_ids:
                team = await writer.get(TeamModel, identity)
                assert team is not None
                team.soft_delete()
        narrowed = await same("/managed?configure=false", 200, admin)
        assert narrowed["total"] == 1
        delegated_account, = narrowed["items"]
        assert delegated_account["user_id"] == other_id and delegated_account["can_manage_credits"]
        assert delegated_account["requests"][0]["amount"] == "41.000000"
        assert await same("/managed", 200, manager) == {"items": [], "total": 0}
        updated = await same("/me", 200, member)
        assert not updated["can_configure_own"] and not updated["can_request_credit"]
        revoked = await login(member_email)
        logged_out = await native.post("/api/auth/logout")
        assert logged_out.status_code == 200, logged_out.text
        await same("/me", 401, revoked)
        await same("/managed", 401, revoked)
