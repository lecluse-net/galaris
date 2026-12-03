"""Verify the front-end's password provisioning action on the standalone API."""

import asyncio
from datetime import datetime
from typing import Any
from uuid import uuid4

import httpx
import jwt
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.profile_models import LlmProfile
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel
from core.user import create_access_token
from core.user.models import User

USERS = "/api/auth/users"
PASSWORD = "Synthetic account beyond the hills 927"
ADMIN_LOCK = 20_042_655_670_612


@pytest.mark.asyncio
async def test_native_admin_creation_preserves_the_frontend_transaction_and_live_authority(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    admin_email = "synthetic-creation-admin@example.com"
    creator_email = "synthetic-creation-limited@example.com"
    global_share, team_share = uuid4(), uuid4()
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        native.timeout = httpx.Timeout(15)

        async def login(email: str) -> tuple[dict[str, str], str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
            assert signed.status_code == 200, signed.status_code
            bearer = signed.json()["access_token"]
            return {"Authorization": f"Bearer {bearer}"}, bearer

        async def reject(
            headers: dict[str, str], data: dict[str, Any], status: int, *,
            oracle: bool = True, detail_parity: bool = True,
        ) -> None:
            response = await native.post(USERS, headers=headers, json=data)
            assert response.status_code == status, (response.status_code, response.text)
            assert PASSWORD not in response.text
            if oracle:
                reference = await legacy.post(USERS, headers=headers, json=data)
                assert reference.status_code == response.status_code
                if detail_parity:
                    assert response.json() == reference.json()

        registered = await native.post(
            "/api/auth/register", json={"email": admin_email, "password": PASSWORD},
        )
        assert registered.status_code == 201, registered.text
        admin_id = registered.json()["id"]
        admin, _ = await login(admin_email)

        async with committed_database.begin() as writer:
            create_privilege = (await writer.scalars(
                select(Privilege).where(Privilege.code == "CREATE_USER")
            )).one()
            creator_role = Role(code="synthetic-new-user-creator", privileges=[create_privilege])
            first_role = Role(code="synthetic-new-user-first")
            default_role = Role(code="synthetic-new-user-default")
            teams = [
                TeamModel(name="Native team for account provision"),
                TeamModel(name="Partner team for account provision"),
                TeamModel(name="Isolated reference team"),
            ]
            profile = LlmProfile(code="synthetic-new-user-model-profile", label="Local synthetic selection")
            writer.add_all([creator_role, first_role, default_role, *teams, profile])
            await writer.flush()
            creator_role_id, first_role_id, default_role_id = creator_role.id, first_role.id, default_role.id
            team_id, second_team_id, reference_team_id = (team.id for team in teams)
            profile_id = profile.id
            await writer.execute(text("""
                INSERT INTO public.share_configs (id, resource_kind, global_access)
                  VALUES (:global_share, 'document', 1), (:team_share, 'document', 0);
            """), {"global_share": global_share, "team_share": team_share})
            await writer.execute(text("""
                INSERT INTO public.documents
                    (id, title, provider_code, resource_id, content_hash, owner_user_id, share_id, share_kind)
                  VALUES (:doc1, 'Synthetic global note', 'native', 'synthetic', 'synthetic', :owner, :global_share, 'document'),
                         (:doc2, 'Synthetic team note', 'native', 'synthetic', 'synthetic', :owner, :team_share, 'document');
            """), {"doc1": uuid4(), "doc2": uuid4(), "owner": admin_id,
                   "global_share": global_share, "team_share": team_share})
            await writer.execute(text("""
                INSERT INTO public.share_grants (id, share_id, team_id, can_write)
                  VALUES (:id, :share, :team, true)
            """), {"id": uuid4(), "share": team_share, "team": team_id})

        created_creator = await native.post(USERS, headers=admin, json={
            "email": creator_email, "password": PASSWORD, "role_ids": [creator_role_id],
        })
        assert created_creator.status_code == 201, created_creator.text
        creator_id = created_creator.json()["id"]
        creator, _ = await login(creator_email)
        async with committed_database() as reader:
            creator_assignment_id = (await reader.scalars(select(Assignment.id).where(
                Assignment.user_id == creator_id, Assignment.role_id == creator_role_id,
            ))).one()

        async def footprint() -> tuple[int, ...]:
            async with committed_database() as reader:
                result = await reader.execute(text("""
                    SELECT (SELECT count(*) FROM public.users),
                           (SELECT count(*) FROM public.assignments),
                           (SELECT count(*) FROM public.team_users),
                           (SELECT count(*) FROM public.team_audit),
                           (SELECT count(*) FROM public.user_llm_preferences),
                           (SELECT count(*) FROM public.share_effective_access WHERE user_id IS NOT NULL)
                """))
                return tuple(result.one())

        before = await footprint()
        blocked = {"email": "synthetic-provision-blocked@example.com", "password": PASSWORD}
        await reject({}, blocked, 401)
        token = await native.post("/api/auth/me/tokens", headers=admin, json={"label": "Synthetic machine token"})
        assert token.status_code == 201, token.status_code
        await reject({"Authorization": f"Bearer {token.json()['token']}"}, blocked, 403)
        historic = create_access_token({"sub": admin_email, "user_id": admin_id})
        await reject({"Authorization": f"Bearer {historic}"}, {**blocked, "team_ids": [team_id]}, 403)
        await reject(creator, {**blocked, "role_ids": [first_role_id]}, 403)
        await reject(creator, {**blocked, "team_ids": [team_id]}, 403)
        await reject(creator, {**blocked, "settings": {"models": {}}}, 403)
        await reject(admin, {**blocked, "role_ids": [2147483647]}, 404)
        await reject(admin, {
            **blocked, "role_ids": [first_role_id], "team_ids": [team_id, 2147483647],
        }, 404)
        await reject(admin, {
            **blocked, "role_ids": [first_role_id], "team_ids": [team_id],
            "settings": {"unregistered": {}},
        }, 400, detail_parity=False)
        await reject(admin, {
            **blocked, "is_active": False, "team_ids": [team_id], "managed_team_ids": [team_id],
        }, 400)
        await reject(admin, {"email": blocked["email"], "invite": True, "team_ids": [team_id]}, 501, oracle=False)
        assert await footprint() == before

        # Revocation must win after the preflight when the writer is queued
        # behind the real administrator-change fence.
        async with asyncio.TaskGroup() as workers:
            async with committed_database.begin() as gate:
                await gate.execute(text("SELECT pg_advisory_xact_lock(:key)"), {"key": ADMIN_LOCK})
                pending = workers.create_task(native.post(USERS, headers=creator, json=blocked))
                async with asyncio.timeout(8):
                    while True:
                        async with committed_database() as reader:
                            waiting = await reader.scalar(text("""
                                SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_locks
                                  WHERE locktype='advisory' AND NOT granted AND objsubid=1
                                    AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
                                    AND classid::bigint=:high AND objid::bigint=:low)
                            """), {"high": ADMIN_LOCK >> 32, "low": ADMIN_LOCK & 0xFFFF_FFFF})
                        if waiting:
                            break
                        assert not pending.done(), "the request must reach the administrator fence"
                        await asyncio.sleep(.025)
                assignment = await gate.get(Assignment, creator_assignment_id)
                assert assignment is not None
                assignment.soft_delete()
        refused = pending.result()
        assert refused.status_code == 403, refused.text
        assert await footprint() == before

        manual = {
            "email": "synthetic-provision-target@EXAMPLE.COM",
            "password": PASSWORD, "display_name": "Synthetic new human", "language": "fr",
            "role_ids": [first_role_id, default_role_id, first_role_id], "default_role_id": default_role_id,
            "team_ids": [team_id, second_team_id, team_id], "managed_team_ids": [team_id, team_id],
            "settings": {"models": {"profile_id": profile_id, "voice_mode": "tts"}},
        }
        first, second = await asyncio.gather(*(native.post(USERS, headers=admin, json=manual) for _ in range(2)))
        assert sorted([first.status_code, second.status_code]) == [201, 400], (first.text, second.text)
        record = (first if first.status_code == 201 else second).json()
        new_id = record["id"]
        assert record["email"] == "synthetic-provision-target@example.com"
        assert record["language"] == "fr" and not record["invitation_pending"] and record["is_active"]
        assert {"invitation_sent", "password", "hashed_password", "settings"}.isdisjoint(record)
        assert datetime.fromisoformat(record["created_at"]).tzinfo is not None

        reference = await legacy.post(USERS, headers=admin, json={
            **manual, "email": "synthetic-provision-reference@EXAMPLE.COM",
            "team_ids": [reference_team_id], "managed_team_ids": [reference_team_id],
        })
        assert reference.status_code == 201, reference.text
        assert {k: v for k, v in record.items() if k not in ("email", "id", "created_at")} == {
            k: v for k, v in reference.json().items() if k not in ("email", "id", "created_at")
        }
        shown = await native.get(f"{USERS}/{new_id}", headers=admin)
        assert shown.status_code == 200 and shown.json() == record
        listed = await native.get(USERS, headers=admin, params={"search": record["email"], "include_access": True})
        user, = listed.json()
        assert user["id"] == new_id
        assert {row["id"] for row in user["assignments"]} == {first_role_id, default_role_id}
        assert {row["id"] for row in user["teams"]} == {team_id, second_team_id}
        _, issued = await login(record["email"])
        assert jwt.decode(issued, options={"verify_signature": False})["role_id"] == default_role_id
        async with committed_database() as reader:
            granted = await reader.execute(text("""
                SELECT share_id, can_write FROM public.share_effective_access
                WHERE user_id=:new AND share_id IN (:global_share, :team_share)
            """), {"new": new_id, "global_share": global_share, "team_share": team_share})
            assert dict(granted.all()) == {global_share: False, team_share: True}
            preferred = await reader.scalar(text("""
                SELECT profile_id FROM public.user_llm_preferences WHERE user_id=:new
            """), {"new": new_id})
            assert preferred == profile_id
            manager = await reader.scalar(select(TeamModel.manager_user_id).where(TeamModel.id == team_id))
            assert manager == new_id
            assignments = (await reader.scalars(select(Assignment).where(Assignment.user_id == new_id))).all()
            assert {(row.role_id, row.is_default) for row in assignments} == {
                (first_role_id, False), (default_role_id, True),
            }
            assert all(row.created_by == row.updated_by == admin_id for row in assignments)
            inserted = await reader.get(User, new_id)
            assert inserted is not None and inserted.hashed_password != PASSWORD
