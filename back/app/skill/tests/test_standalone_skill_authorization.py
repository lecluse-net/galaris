"""Use the Skill matrix to remove an inherited package from a newly created Agent."""

import asyncio
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, AgentTeam, Title
from app.harnesses.models import AgentHarness
from app.skill.models import AgentSkill, AgentSkillCategory, Skill, SkillCategory
from app.skill.tests.test_standalone_catalogue import _package
from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


_MATRIX = "/api/skills/authorizations"
_PASSWORD = "Synthetic onboarding Skill permission 461!"
_CATALOGUE_LOCK = 1_741_533_121


@pytest.mark.asyncio
async def test_new_agent_can_override_a_global_skill_and_return_to_inheritance(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    suffix = uuid4().hex[:8]
    code = f"synthetic-override-{suffix}"
    hashed = encrypt_password(_PASSWORD)
    source = f"---\nname: {code}\ndescription: Check synthetic inheritance.\n---\n\nNo actions.\n".encode()

    async with committed_database.begin() as writer:
        codes = ("SKILL_ASSIGN", "SKILL_ACCESS", "AGENT_EDIT", "AGENT_MANAGE_ALL")
        grants = {item.code: item for item in await writer.scalars(
            select(Privilege).where(Privilege.code.in_(codes)),
        )}
        local = Role(code=f"fixture-skill-local-{suffix}", privileges=[grants["AGENT_EDIT"], grants["SKILL_ASSIGN"]])
        broader = Role(code=f"fixture-skill-global-{suffix}", privileges=[grants["AGENT_MANAGE_ALL"], grants["SKILL_ASSIGN"]])
        readonly = Role(code=f"fixture-skill-read-{suffix}", privileges=[grants["SKILL_ACCESS"]])
        owner, other = [
            User(email=f"fixture-override-{label}-{suffix}@example.com", is_active=True,
                 hashed_password=hashed, language="en")
            for label in ("owner", "other")
        ]
        category = SkillCategory(label=f"Synthetic authorization {suffix}")
        title = Title(label="Synthetic Agent Skill", gender="X")
        team = TeamModel(name=f"Synthetic shared skill visibility {suffix}")
        writer.add_all([owner, other, title, team, category, local, broader, readonly])
        await writer.flush()
        writer.add_all([Assignment(user_id=owner.id, role_id=local.id, is_default=True),
                        Assignment(user_id=owner.id, role_id=broader.id),
                        Assignment(user_id=other.id, role_id=readonly.id, is_default=True)])
        foreign = Agent(code=f"fixture-foreign-{suffix}", user_id=other.id, title_id=title.id,
                        first_name="Other", last_name="Agent", agent_driver="internal")
        managed = Agent(code=f"fixture-managed-{suffix}", user_id=owner.id, title_id=title.id,
                        first_name="Managed", last_name="Agent", agent_driver="openai_messages")
        incompatible = Agent(code=f"fixture-unsupported-{suffix}", user_id=owner.id, title_id=title.id,
                             first_name="Unsupported", last_name="Agent", agent_driver="fixture_unknown")
        writer.add_all([foreign, managed, incompatible])
        await writer.flush()
        manual_harness = AgentHarness(agent_id=managed.id, provider_code="codex", lifecycle_status="absent",
                                      provider_metadata={"synthetic_witness": True})
        skill = Skill(code=code, label="Synthetic Skill", enabled=True, global_enabled=True, category_id=category.id)
        ghost = Skill(code=f"synthetic-missing-{suffix}", label="Uninstalled", enabled=True, global_enabled=False)
        archived = Skill(code=f"synthetic-archived-{suffix}", label="Archived", enabled=False)
        archived.soft_delete()
        private = Skill(code=code, label="Private", owner_agent_id=foreign.id)
        writer.add_all([manual_harness, skill, ghost, archived, private,
                        TeamUserModel(team_id=team.id, user_id=owner.id), AgentTeam(team_id=team.id, agent_id=foreign.id)])
        await writer.flush()
        builtin = await writer.scalar(select(Skill.id).where(Skill.code == "galaris", Skill.owner_agent_id.is_(None)))
        assert builtin is not None
        skill_id, ghost_id, archived_id, private_id, category_id = skill.id, ghost.id, archived.id, private.id, category.id
        foreign_id, managed_id, unsupported_id = foreign.id, managed.id, incompatible.id
        title_id, broader_role, local_role, assignment_privilege = title.id, broader.id, local.id, grants["SKILL_ASSIGN"].id

    def endpoint(agent: int, package: int = skill_id) -> str:
        return f"/api/skills/{package}/authorization/agents/{agent}"

    with _package(code, {"SKILL.md": source}):
        async with (
            _standalone(settings.POSTGRES_DB) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        ):
            async def login(address: str) -> dict[str, str]:
                native.cookies.clear()
                response = await native.post("/api/auth/login-json", json={"email": address, "password": _PASSWORD})
                assert response.status_code == 200
                native.cookies.clear()
                return {"Authorization": f"Bearer {response.json()['access_token']}"}

            headers = await login(owner.email)
            reader = await login(other.email)
            created = await native.post("/api/agents", headers={**headers, "X-Editorial-Profile-Version": "1"}, json={
                "code": f"fixture-new-{suffix}", "title_id": title_id, "first_name": "New", "last_name": "Agent",
                "agent_driver": "internal",
            })
            assert created.status_code == 201, created.text
            agent = created.json()["id"]
            filters = {"agent_id": agent, "skill_id": skill_id, "category_id": category_id}
            before = await native.get(_MATRIX, headers=headers, params=filters)
            before_legacy = await legacy.get(_MATRIX, headers=headers, params=filters)
            disabled = await native.put(endpoint(agent), headers=headers, json={"state": "disabled"})
            assert before_legacy.status_code == 200
            assert (before.status_code, disabled.status_code) == (200, 200), (before.text, disabled.text)
            start, = before.json()["authorizations"]
            assert before.json() == before_legacy.json()
            assert start["available"] and start["valid"] and start["effective"]
            assert start["global_state"] == "enabled" and start["category_state"] == start["agent_state"] == "default"
            after = disabled.json()
            assert after == {**start, "agent_state": "disabled", "effective": False, "affected_agent_ids": []}
            # This is the same persisted tri-state read by native Chat's
            # admission guard. No browser-only filtering stands in for it.
            async with committed_database() as db:
                row = await db.scalar(select(AgentSkill).where(AgentSkill.skill_id == skill_id, AgentSkill.agent_id == agent))
                assert row is not None and row.active is False
                saved = await db.get(Skill, skill_id)
                assert saved is not None and saved.enabled and saved.global_enabled
            reopened = await native.get(_MATRIX, headers=headers, params=filters)
            assert reopened.json()["authorizations"] == [{k: v for k, v in after.items() if k != "affected_agent_ids"}]

            for target, use_headers, value, status in (
                (endpoint(agent), {}, "enabled", 401),
                (endpoint(agent), reader, "enabled", 403),
                (endpoint(foreign_id), headers, "enabled", 404),
                (endpoint(unsupported_id), headers, "enabled", 422),
                (endpoint(agent, private_id), headers, "enabled", 404),
                (endpoint(agent, archived_id), headers, "enabled", 404),
                (endpoint(agent), headers, "something-else", 422),
            ):
                old = await legacy.put(target, headers=use_headers, json={"state": value})
                new = await native.put(target, headers=use_headers, json={"state": value})
                assert old.status_code == new.status_code == status, (old.text, new.text)
                assert new.json() == old.json()

            global_token = await native.post("/api/authorize/switch-role", headers=headers, json={"role_id": broader_role})
            assert global_token.status_code == 200
            global_headers = {"Authorization": f"Bearer {global_token.json()['access_token']}"}
            changed = await native.put(endpoint(foreign_id), headers=global_headers, json={"state": "disabled"})
            assert changed.status_code == 200 and changed.json()["affected_agent_ids"] == []
            global_matrix = await native.get(_MATRIX, headers=global_headers, params={"skill_id": skill_id})
            global_reference = await legacy.get(_MATRIX, headers=global_headers, params={"skill_id": skill_id})
            assert global_matrix.status_code == global_reference.status_code == 200
            assert global_matrix.json() == global_reference.json()
            assert foreign_id in {row["agent_id"] for row in global_matrix.json()["authorizations"]}
            assert (await native.get(_MATRIX, headers=headers, params={"agent_id": foreign_id})).status_code == 404

            async with committed_database.begin() as db:
                db.add(AgentSkillCategory(agent_id=agent, category_id=category_id, active=False))
            inherited = await native.put(endpoint(agent), headers=headers, json={"state": "default"})
            assert inherited.status_code == 200
            assert inherited.json()["agent_state"] == "default"
            assert inherited.json()["category_state"] == "disabled" and inherited.json()["effective"] is False
            explicit = await native.put(endpoint(agent), headers=headers, json={"state": "enabled"})
            assert explicit.status_code == 200 and explicit.json()["effective"] is True
            async with committed_database.begin() as db:
                await db.execute(delete(AgentSkillCategory).where(
                    AgentSkillCategory.agent_id == agent, AgentSkillCategory.category_id == category_id,
                ))
            restored = await native.put(endpoint(agent), headers=headers, json={"state": "default"})
            assert restored.status_code == 200 and restored.json()["effective"] is True
            missing = await native.put(endpoint(agent, ghost_id), headers=headers, json={"state": "enabled"})
            assert missing.status_code == 200
            assert missing.json()["agent_state"] == "enabled" and missing.json()["effective"] is False
            assert missing.json()["available"] is False and missing.json()["valid"] is False

            # System data is not mutable via this path, but the historical
            # per-Agent opt-out applies to installed system skills as well.
            system_before = (await native.get(f"/api/skills/{builtin}", headers=headers)).json()
            system = await native.put(endpoint(agent, builtin), headers=headers, json={"state": "disabled"})
            assert system.status_code == 200 and system.json()["agent_state"] == "disabled"
            assert (await native.get(f"/api/skills/{builtin}", headers=headers)).json() == system_before

            managed_result = await native.put(endpoint(managed_id), headers=headers, json={"state": "disabled"})
            assert managed_result.status_code == 200 and managed_result.json()["affected_agent_ids"] == [managed_id]
            reference = await legacy.put(endpoint(managed_id), headers=headers, json={"state": "disabled"})
            assert reference.status_code == 200 and reference.json() == managed_result.json()
            async with committed_database() as db:
                harness = await db.get(AgentHarness, manual_harness.id)
                assert harness is not None and harness.provider_metadata == {"synthetic_witness": True}
                assert harness.lifecycle_status == "absent" and harness.runtime_base_url is None

            # Win the shared catalogue fence before the writer, and revoke
            # only this selected role. The other role still has SKILL_ASSIGN.
            async with asyncio.TaskGroup() as tasks:
                async with committed_database.begin() as blocker:
                    await blocker.execute(text("SELECT pg_advisory_xact_lock(:key)"), {"key": _CATALOGUE_LOCK})
                    pid = await blocker.scalar(text("SELECT pg_backend_pid()"))
                    submitted = tasks.create_task(native.put(endpoint(agent), headers=headers, json={"state": "disabled"}))
                    async with committed_database() as observer, asyncio.timeout(3):
                        while True:
                            await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                            waiting = await observer.scalar(text("""
                                SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                                  AND CAST(:pid AS integer)=ANY(pg_blocking_pids(pid)))
                            """), {"pid": pid})
                            if waiting:
                                break
                            await asyncio.sleep(.01)
                    await blocker.execute(delete(RolePrivilege).where(
                        RolePrivilege.role_id == local_role, RolePrivilege.privilege_id == assignment_privilege,
                    ))
            assert submitted.result().status_code == 403
            saved = await native.get(_MATRIX, headers=global_headers, params=filters)
            assert saved.status_code == 200 and saved.json()["authorizations"][0]["agent_state"] == "default"
