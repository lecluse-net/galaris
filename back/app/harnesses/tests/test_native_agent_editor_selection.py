"""The existing Agent editor reads both Harness inputs before saving a profile."""

import httpx
import pytest
from sqlalchemy import delete, select

from app.agent.models import Agent
from app.agent.tests.test_standalone_agent_create import EDITORIAL, login, setup
from app.harnesses.models import AgentHarness, Harness
from core.authorize import Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import runtime_settings
from core.settings import settings


@pytest.mark.asyncio
async def test_edit_internal_agent_after_reading_harness_choices_without_changing_assignments(
    committed_database, monkeypatch,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    actors, title, profile, _, _ = await setup(committed_database)
    token = "synthetic-provider-token-do-not-return"
    async with committed_database.begin() as writer:
        remote = Harness(name="Synthetic external option", provider_code="openai_messages", driver_code="openai_messages",
                         enabled=True, base_url="http://harness-does-not-exist.invalid", model="external-model",
                         api_token_encrypted=token, settings={"streams_ai_messages": True})
        writer.add(remote)
        await writer.flush()
        local = Agent(user_id=actors["local"][1], title_id=title, code="synthetic-editor-local",
                      first_name="Local", last_name="Worker", profile_id=profile)
        external = Agent(user_id=actors["local"][1], title_id=title, code="synthetic-editor-external",
                         first_name="External", last_name="Worker", agent_driver="openai_messages",
                         task_harness_id=remote.id)
        writer.add_all([local, external])
        await writer.flush()
        assignment = AgentHarness(agent_id=external.id, harness_id=remote.id, provider_code="openai_messages",
                                   lifecycle_status="ready", revision=3, runtime_model="synthetic-bound-model",
                                   runtime_token_encrypted=token, capabilities=["execute"])
        writer.add(assignment)
        await writer.flush()
        local_id, external_id, harness_id, assignment_id = local.id, external.id, remote.id, assignment.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        headers = await login(native, actors["local"][0])
        reader = await login(native, actors["reader"][0])
        admin = await login(native, actors["global"][0])
        legacy_headers = await login(legacy, actors["local"][0])
        catalogue = "/api/harnesses/catalog"
        selection = f"/api/harnesses/agents/{local_id}"
        external_selection = f"/api/harnesses/agents/{external_id}"

        old_choices = await legacy.get(catalogue, headers=legacy_headers)
        assert old_choices.status_code == 200 and len(old_choices.json()) == 4
        choices = await native.get(catalogue, headers=headers)
        assert choices.status_code == 200, choices.text
        assert [row["provider_code"] for row in choices.json() if row["selectable"]] == ["codex"]
        assert [{k: v for k, v in row.items() if k != "selectable"} for row in choices.json()] == old_choices.json()
        row = next(item for item in choices.json() if item["id"] == str(harness_id))
        assert row["enabled"] and row["assigned_agents"] == 1 and row["token_configured"]
        enabled = await native.get(catalogue, params={"enabled_only": "yes"}, headers=headers)
        assert enabled.status_code == 200 and enabled.json() == [row for row in choices.json() if row["enabled"]]
        restricted = (await native.get(catalogue, headers=reader)).json()
        assert all(entry["assigned_agents"] == 0 for entry in restricted)

        drivers = await native.get("/api/agents/drivers", headers=headers)
        assert drivers.status_code == 200 and [row["name"] for row in drivers.json() if row["available"]] == ["internal"]
        current = await native.get(selection, headers=headers)
        expected = await legacy.get(selection, headers=legacy_headers)
        assert current.status_code == expected.status_code == 200 and current.json() == expected.json()
        assert current.json()["driver_code"] == "internal" and current.json()["harness_id"] is None
        assert (await native.get(selection, headers=reader)).status_code == 403
        assert (await native.get(selection, headers=admin)).json() == current.json()
        assert (await native.get(selection)).status_code == 401
        assert (await native.get("/api/harnesses/agents/2147483647", headers=admin)).status_code == 404

        bound = await native.get(external_selection, headers=headers)
        oracle = await legacy.get(external_selection, headers=legacy_headers)
        assert bound.status_code == oracle.status_code == 200 and bound.json() == oracle.json()
        assert bound.json()["id"] == str(assignment_id) and bound.json()["harness_id"] == str(harness_id)
        assert bound.json()["revision"] == 3 and bound.json()["model"] == "synthetic-bound-model"
        assert token not in bound.text and token not in choices.text

        # Exact Agent editor request with an unchanged internal selection.
        edited = await native.put(f"/api/agents/{local_id}", headers={**headers, **EDITORIAL}, json={
            "user_id": actors["local"][1], "title_id": title, "first_name": "Renamed", "last_name": "Worker",
            "job_title": "Synthetic role", "profile_id": profile, "fallback_profile_id": None, "voice": None,
        })
        assert edited.status_code == 200 and edited.json()["first_name"] == "Renamed", edited.text
        assert (await native.get(selection, headers=headers)).json() == current.json()
        assert (await native.get(external_selection, headers=headers)).json() == bound.json()
        assert (await native.put(external_selection, headers=headers, json={"driver_code": "internal"})).status_code == 409

        async with committed_database.begin() as writer:
            stored = await writer.get(AgentHarness, assignment_id)
            assert stored and stored.harness_id == harness_id and stored.revision == 3
            assert await writer.scalar(select(AgentHarness.id).where(AgentHarness.agent_id == local_id)) is None
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == select(Role.id).where(Role.code == "synthetic-agent-create-local").scalar_subquery(),
                RolePrivilege.privilege_id == select(Privilege.id).where(Privilege.code == "AGENT_EDIT").scalar_subquery(),
            ))
        assert (await native.get(selection, headers=headers)).status_code == 403
        assert (await native.get(catalogue, headers=headers)).status_code == 403
