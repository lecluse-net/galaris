"""The Agent editor saves its profile before applying a Harness choice."""

import asyncio
from collections.abc import Mapping

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.harnesses.models import AgentHarness
from core.authorize.models import Assignment, Privilege, Role
from core.http.tests.test_native_http import _standalone
from core.params import Param
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


_PASSWORD = "Synthetic pending Harness editor 531!"
_PENDING = {"native_pending_preference": True}


@pytest.mark.asyncio
async def test_agent_workspace_saves_then_returns_a_never_provisioned_codex_to_internal(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    hashed = encrypt_password(_PASSWORD)
    async with committed_database.begin() as writer:
        codes = ("AGENT_ACCESS", "AGENT_EDIT", "AGENT_MANAGE_ALL")
        grants = {item.code: item for item in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        editor = Role(code="synthetic-pending-harness-owner", privileges=[grants[code] for code in codes[:2]])
        global_editor = Role(code="synthetic-pending-harness-global", privileges=[grants[code] for code in codes])
        title = Title(label="Synthetic Harness editor", gender="X")
        owner, neighbor, operator = [
            User(email=f"agent-before-harness-{suffix}@example.com", is_active=True, hashed_password=hashed)
            for suffix in ("owner", "neighbor", "operator")
        ]
        writer.add_all([editor, global_editor, title, owner, neighbor, operator])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role, is_default=True)
                        for user, role in ((owner, editor.id), (neighbor, editor.id), (operator, global_editor.id))])
        suffixes = ("put", "delete", "historical", "ready", "effect", "racing")
        agents = {
            suffix: Agent(code=f"synthetic-agent-before-harness-{suffix}", first_name="Before", last_name=suffix,
                          user_id=owner.id, title_id=title.id,
                          agent_driver="openai_messages" if suffix == "historical" else "internal")
            for suffix in suffixes
        }
        writer.add_all(agents.values())
        await writer.flush()
        ids = {suffix: agent.id for suffix, agent in agents.items()}
        owner_id, other_id, title_id = owner.id, neighbor.id, title.id
        writer.add(AgentHarness(agent_id=ids["historical"], provider_code="codex", lifecycle_status="absent"))
        await writer.merge(Param(name="harness.codex.enabled", value="true"))

    def form(suffix: str, **patch: object) -> dict[str, object]:
        # AgentWorkspace onAgentSubmit: current manager is echoed and the
        # new driver choice is deliberately absent from the Agent request.
        return {
            "user_id": owner_id, "title_id": title_id, "first_name": "Saved",
            "last_name": suffix, "job_title": "Synthetic profile", "profile_id": None,
            "fallback_profile_id": None, "voice": None, **patch,
        }

    def agent_url(suffix: str) -> str:
        return f"/api/agents/{ids[suffix]}"

    def harness_url(suffix: str) -> str:
        return f"/api/harnesses/agents/{ids[suffix]}"

    async def preference(suffix: str) -> tuple[object, ...] | None:
        async with committed_database() as db:
            row = await db.scalar(select(AgentHarness).where(AgentHarness.agent_id == ids[suffix]))
            return None if row is None else (
                row.id, row.provider_code, row.harness_id, row.lifecycle_status, row.revision, row.provider_metadata,
                row.runtime_base_url, row.runtime_model, row.runtime_token_encrypted, row.last_error,
            )

    async with _standalone(settings.POSTGRES_DB) as native:
        async def login(address: str) -> dict[str, str]:
            native.cookies.clear()
            result = await native.post("/api/auth/login-json", json={"email": address, "password": _PASSWORD})
            assert result.status_code == 200
            native.cookies.clear()
            return {"Authorization": f"Bearer {result.json()['access_token']}"}

        headers = await login(owner.email)
        foreign = await login(neighbor.email)
        global_headers = await login(operator.email)
        catalogue = await native.get("/api/harnesses/catalog?enabled_only=true", headers=headers)
        assert catalogue.status_code == 200, catalogue.text
        codex = next(item for item in catalogue.json() if item["provider_code"] == "codex")

        async def select_codex(suffix: str) -> Mapping[str, object]:
            result = await native.put(harness_url(suffix), headers=headers, json={"harness_id": codex["id"]})
            assert result.status_code == 202, result.text
            assert "native_pending_preference" not in result.text
            selection = result.json()
            assert selection["provider_code"] == "codex" and selection["lifecycle_status"] == "absent"
            assert selection["base_url"] is None and not selection["token_configured"]
            return selection

        for method in ("PUT", "DELETE"):
            suffix = method.lower()
            internal = await native.get(harness_url(suffix), headers=headers)
            assert internal.status_code == 200 and internal.json()["internal"]
            initial_edit = await native.put(agent_url(suffix), headers=headers, json=form(suffix, first_name="Chosen"))
            assert initial_edit.status_code == 200 and initial_edit.json()["agent_driver"] == "internal"
            chosen = await select_codex(suffix)
            before = await preference(suffix)
            assert before is not None
            assert before[1:] == ("codex", None, "absent", 1, _PENDING, None, None, None, None)

            assert (await native.put(agent_url(suffix), headers=foreign, json=form(suffix))).status_code == 403
            transfer = await native.put(agent_url(suffix), headers=global_headers, json=form(suffix, user_id=other_id))
            assert transfer.status_code == 400
            invalid_title = await native.put(agent_url(suffix), headers=headers, json=form(suffix, title_id=2147483647))
            assert invalid_title.status_code == 400
            assert (await native.get(agent_url(suffix), headers=headers)).json()["first_name"] == "Chosen"
            assert await preference(suffix) == before

            # This request must now succeed without making the driver
            # internal yet, leaving the endpoint below sole transition owner.
            edited = await native.put(agent_url(suffix), headers=headers, json=form(suffix))
            assert edited.status_code == 200, edited.text
            assert edited.json()["first_name"] == "Saved" and edited.json()["user_id"] == owner_id
            assert edited.json()["agent_driver"] == "openai_messages"
            assert "native_pending_preference" not in edited.text
            change_driver = await native.put(agent_url(suffix), headers=headers,
                                            json=form(suffix, agent_driver="internal", first_name="Must not save"))
            assert change_driver.status_code == 400 and "Harness selection cannot be changed" in change_driver.text
            assert (await native.get(harness_url(suffix), headers=headers)).json() == chosen
            assert await preference(suffix) == before

            if method == "PUT":
                restored = await native.put(harness_url(suffix), headers=headers, json={"driver_code": "internal"})
            else:
                restored = await native.delete(harness_url(suffix), headers=headers)
            assert restored.status_code == 202, restored.text
            assert restored.json() == internal.json()
            reopened = await native.get(agent_url(suffix), headers=headers)
            assert reopened.status_code == 200 and reopened.json()["agent_driver"] == "internal"
            assert reopened.json()["first_name"] == "Saved"
            assert await preference(suffix) is None

        for suffix in ("ready", "effect", "racing"):
            await select_codex(suffix)
        async with committed_database.begin() as writer:
            rows = {row.agent_id: row for row in await writer.scalars(
                select(AgentHarness).where(AgentHarness.agent_id.in_((ids["ready"], ids["effect"]))),
            )}
            rows[ids["ready"]].lifecycle_status = "ready"
            # Even status 'absent' and a known marker are insufficient once
            # runtime details exist. Do not retain any test credential.
            rows[ids["effect"]].runtime_model = "synthetic-existing-runtime"

        for suffix in ("ready", "effect", "historical"):
            before = await preference(suffix)
            rejected = await native.put(agent_url(suffix), headers=headers, json=form(suffix))
            assert rejected.status_code == 400 and "internal Harness" in rejected.text
            assert await preference(suffix) == before
            assert (await native.get(agent_url(suffix), headers=headers)).json()["first_name"] == "Before"

        # Provisioning acquires the assignment first in the database fixture.
        # The profile request already owns/rechecks Agent authority but must
        # wait on the witness, then reject the newly committed transition.
        async with asyncio.TaskGroup() as tasks:
            async with committed_database.begin() as provision:
                await provision.execute(text("""
                    UPDATE public.agent_harnesses SET lifecycle_status='provisioning', revision=revision+1
                    WHERE agent_id=:agent
                """), {"agent": ids["racing"]})
                pid = await provision.scalar(text("SELECT pg_backend_pid()"))
                request = tasks.create_task(native.put(agent_url("racing"), headers=headers, json=form("racing")))
                async with committed_database() as observer, asyncio.timeout(3):
                    while True:
                        await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                        blocked = await observer.scalar(text("""
                            SELECT EXISTS (SELECT FROM pg_stat_activity WHERE datname=current_database()
                               AND CAST(:pid AS integer)=ANY(pg_blocking_pids(pid)))
                        """), {"pid": pid})
                        if blocked:
                            break
                        await asyncio.sleep(.01)
        assert request.result().status_code == 400, request.result().text
        after = await preference("racing")
        assert after is not None and after[3:5] == ("provisioning", 2)
        assert (await native.get(agent_url("racing"), headers=headers)).json()["first_name"] == "Before"

    async with committed_database() as db:
        for suffix in ("put", "delete"):
            saved = await db.get(Agent, ids[suffix])
            assert saved is not None and saved.updated_by == owner_id
            assert saved.authorization_version == 0 and saved.task_harness_id is None
