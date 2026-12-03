"""The Agent form can discover a usable native driver and create with it."""

import httpx
import pytest
from sqlalchemy import delete, select

from app.agent.models import Agent
from app.agent.tests.test_standalone_agent_create import EDITORIAL, URL, login, setup
from core.authorize import Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import runtime_settings
from core.settings import settings


@pytest.mark.asyncio
async def test_native_driver_selector_preserves_identities_and_creates_with_its_default(
    committed_database, monkeypatch,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    actors, title, profile, _, _ = await setup(committed_database)
    historic = ("claude_embedded", "rust_task_pilot", "openai_messages", "hermes")
    async with committed_database.begin() as writer:
        prior = [Agent(user_id=actors["local"][1], title_id=title, code=f"synthetic-driver-{code}",
                       first_name="Stored", last_name="Agent", agent_driver=code) for code in historic]
        writer.add_all(prior)
        await writer.flush()
        prior_ids = [agent.id for agent in prior]

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        editor = await login(native, actors["local"][0])
        reader = await login(native, actors["reader"][0])
        old_reader = await login(legacy, actors["reader"][0])
        path = f"{URL}/drivers"
        old = await legacy.get(path, headers=old_reader)
        assert old.status_code == 200, old.text
        assert [row["name"] for row in old.json()] == ["internal", *historic]
        assert [row["name"] for row in old.json() if row["default_for_creation"]] == ["claude_embedded"]

        response = await native.get(path, headers=reader)
        assert response.status_code == 200, response.text
        catalogue = response.json()
        assert (await native.get(path, headers=editor)).json() == catalogue
        assert (await native.get(path)).status_code == 401
        assert [row["name"] for row in catalogue] == ["internal", *historic]
        host_status = {"available", "default_for_creation", "ready", "reason"}
        for observed, historical in zip(catalogue, old.json(), strict=True):
            assert {k: v for k, v in observed.items() if k not in host_status} == {
                k: v for k, v in historical.items() if k not in host_status
            }
        assert [row["name"] for row in catalogue if row["available"] or row["ready"]] == ["internal"]
        assert all(row["reason"] and "standalone" in row["reason"] for row in catalogue[1:])

        # Replay the new-Agent form's choice and also exercise a client which
        # did not send the selector field. Neither operation rewrites old Agents.
        chosen = next(row["name"] for row in catalogue if row["default_for_creation"] and row["available"])
        payload = {"title_id": title, "first_name": "Synthetic", "profile_id": profile}
        for code, fields in (("chosen-driver", {"agent_driver": chosen}), ("default-driver", {})):
            created = await native.post(URL, headers={**editor, **EDITORIAL}, json={**payload, "code": code, **fields})
            assert created.status_code == 201, created.text
            agent = created.json()
            assert agent["agent_driver"] == chosen == "internal" and agent["task_harness_id"] is None
            saved = await native.get(f"{URL}/{agent['id']}", headers=editor)
            assert saved.status_code == 200 and saved.json()["agent_driver"] == chosen

        for code in historic:
            denied = await native.post(URL, headers={**editor, **EDITORIAL}, json={
                **payload, "code": f"denied-{code}", "agent_driver": code,
            })
            assert denied.status_code == 400, denied.text
        for agent_id, code in zip(prior_ids, historic, strict=True):
            existing = await native.get(f"{URL}/{agent_id}", headers=editor)
            assert existing.status_code == 200 and existing.json()["agent_driver"] == code

        async with committed_database.begin() as writer:
            assert not list(await writer.scalars(select(Agent.id).where(Agent.code.like("denied-%"))))
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == select(Role.id).where(Role.code == "synthetic-agent-create-reader").scalar_subquery(),
                RolePrivilege.privilege_id == select(Privilege.id).where(Privilege.code == "AGENT_ACCESS").scalar_subquery(),
            ))
        assert (await native.get(path, headers=reader)).status_code == 403
        assert (await native.get(path, headers=editor)).status_code == 200
