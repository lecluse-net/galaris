"""Replay the metadata editor and separate rich-text save against both runtimes."""

import asyncio

import httpx
import pytest
from sqlalchemy import select, text

from app.agent.models import Agent, Title
from app.llm.provider_models import LLM, LLMProvider
from app.share import ShareEffectiveAccess
from app.skill import AgentSkill
from core.authorize import Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import runtime_settings
from core.settings import settings

from .test_standalone_agent_create import EDITORIAL, URL, login, setup


@pytest.mark.asyncio
@pytest.mark.parametrize("runtime", ("fastapi", "native"))
async def test_manage_existing_internal_agent_through_http(runtime, committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    actors, title, profile, public, private = await setup(committed_database)
    async with committed_database.begin() as writer:
        title2 = Title(label="Synthetic Agent alternate title", gender="M")
        provider = LLMProvider(name="Synthetic Agent editing speech", base_url="http://127.0.0.1:1/v1")
        voice_model = LLM(provider=provider, code="synthetic-update-tts", label="Synthetic TTS",
                          llm_name="synthetic-update-tts", primary_capability="speech", service_capabilities=["speech"])
        writer.add_all([title2, provider, voice_model])
        await writer.flush()
        second_title, voice_id = title2.id, voice_model.id

    legacy = httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                               base_url="http://localhost")
    async with _standalone(settings.POSTGRES_DB) as native, legacy:
        client = legacy if runtime == "fastapi" else native
        local = await login(client, actors["local"][0])
        global_ = await login(client, actors["global"][0])
        reader = await login(client, actors["reader"][0])
        source = await native.post(
            URL, headers=await login(native, actors["local"][0]), json={
                "title_id": title, "code": "existing-editable-internal", "first_name": "Before",
                "last_name": "Initial Last", "agent_driver": "internal", "profile_id": profile,
            },
        )
        assert source.status_code == 201, source.text
        before = source.json()
        agent = before["id"]
        path = f"{URL}/{agent}"
        patch = {
            "user_id": actors["local"][1], "title_id": second_title, "first_name": "Édith",
            "last_name": None, "job_title": "Synthetic updated title", "profile_id": None,
            "fallback_profile_id": profile, "voice": f"tts:00{voice_id}",
        }
        managed = await client.put(path, headers={**local, **EDITORIAL}, json=patch)
        assert managed.status_code == 200, managed.text
        projected = managed.json()
        assert projected["code"] == before["code"] and projected["resource_uri"] == before["resource_uri"]
        assert projected["agent_driver"] == "internal" and projected["task_harness_id"] is None
        assert projected["user"] == before["user"] and projected["team_ids"] == before["team_ids"]
        assert projected["updated_at"] and projected["updated_at"] != before["updated_at"]
        assert projected["title_id"] == second_title and projected["first_name"] == "Édith" and projected["last_name"] == ""
        assert projected["job_title"] == patch["job_title"] and projected["profile_id"] is None
        assert projected["fallback_profile"]["id"] == profile and projected["voice"] == f"tts:{voice_id}"
        assert (await client.get(path, headers=local)).json() == projected

        # A global manager may edit a different manager's profile without transfer.
        echo = await client.put(path, headers=global_, json={"code": f" {before['code']} ", "agent_driver": "internal"})
        assert echo.status_code == 200, echo.text
        assert echo.json()["is_owner"] is False and echo.json()["user_id"] == actors["local"][1]
        # HistoryMixin records the different editor even if all assigned
        # values were identical. The immutable code itself is never written.
        assert echo.json()["updated_at"] > projected["updated_at"]
        async with committed_database() as db:
            row = await db.get(Agent, agent)
            assert row and row.updated_by == actors["global"][1] and row.code == before["code"]
        projected = (await client.get(path, headers=local)).json()

        rejects = (
            (reader, {"first_name": "Unauthorized"}, 403, None),
            (local, {"user_id": actors["reader"][1]}, 403, "global Agent manager"),
            (local, {"personality": None}, 409, "Editorial HTML profile 1"),
            (local, {"first_name": None}, 422, None),
            (local, {"first_name": " \t"}, 422, None),
            (local, {"user_id": None}, 422, None),
            (local, {"title_id": None}, 400, None),
            (local, {"title_id": 2_000_000_000}, 400, None),
            (local, {"profile_id": 2_000_000_000}, 400, None),
            (local, {"voice": "tts:2000000000"}, 400, None),
            (local, {"code": "attempted-rename"}, 400, "cannot be changed"),
            (local, {"agent_driver": "claude_embedded"}, 400, "Harness selection cannot be changed"),
            (local, {"authorization_version": 1}, 422, None),
            (local, {"group_id": 1}, 422, None),
        )
        for headers, body, status, message in rejects:
            response = await client.put(path, headers=headers, json=body)
            assert response.status_code == status, (body, response.text)
            if message:
                assert message in response.json()["detail"], response.text

        assert (await client.get(path, headers=local)).json() == projected

        updates = await asyncio.gather(
            client.put(path, headers={**local, **EDITORIAL}, json={"personality": "Clear and concise."}),
            client.put(path, headers={**local, **EDITORIAL}, json={"job_description": "<p>Synthetic job revision</p>"}),
        )
        assert all(result.status_code == 200 for result in updates), [result.text for result in updates]
        latest = (await client.get(path, headers=local)).json()
        assert latest["personality"] == "<p>Clear and concise.</p>" and latest["job_description"] == "<p>Synthetic job revision</p>"
        cleared = await client.put(path, headers={**local, **EDITORIAL}, json={"job_description": None})
        assert cleared.status_code == 200 and cleared.json()["job_description"] is None, cleared.text
        latest = cleared.json()
        assert latest["personality"] == "<p>Clear and concise.</p>" and latest["voice"] == f"tts:{voice_id}"

        async with committed_database.begin() as db:
            row = await db.get(Agent, agent)
            assert row and row.authorization_version == 0
            grants = (await db.execute(select(ShareEffectiveAccess.share_id, ShareEffectiveAccess.can_write)
                .where(ShareEffectiveAccess.agent_id == agent))).all()
            assert (public, True) in grants and all(share != private for share, _ in grants)
            matrix_row = await db.scalar(select(AgentSkill).where(AgentSkill.agent_id == agent).limit(1))
            assert matrix_row and matrix_row.active is None
            await db.delete(matrix_row)
            await db.execute(text("CREATE SEQUENCE synthetic_agent_update_fault"))
            await db.execute(text("""
                CREATE FUNCTION reject_synthetic_agent_update() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    IF EXISTS (SELECT FROM agents WHERE id=NEW.agent_id AND first_name='Rollback') THEN
                        PERFORM nextval('synthetic_agent_update_fault');
                        RAISE EXCEPTION 'synthetic rollback after Agent update before Skill projection';
                    END IF;
                    RETURN NEW;
                END $$
                """))
            await db.execute(text("CREATE TRIGGER break_synthetic_agent_update BEFORE INSERT ON agent_skills"
                                  " FOR EACH ROW EXECUTE FUNCTION reject_synthetic_agent_update()"))
            job_count = await db.scalar(text("SELECT count(*) FROM memory_automation_jobs"
                " WHERE kind='source_projection' AND payload->>'source_kind'='agent' AND payload->>'source_id'=:id"),
                {"id": str(agent)})
            assert job_count is not None and job_count >= 5  # Create, metadata, two rich text saves, clear.
        fault_payload = {"first_name": "Rollback", "voice": None}
        failure = await client.put(path, headers=local, json=fault_payload)
        assert failure.status_code == 500, failure.text
        assert "synthetic rollback" not in failure.text
        assert (await client.get(path, headers=local)).json() == latest
        async with committed_database.begin() as db:
            assert await db.scalar(text("SELECT is_called FROM synthetic_agent_update_fault"))
            assert await db.scalar(text("SELECT count(*) FROM memory_automation_jobs"
                " WHERE kind='source_projection' AND payload->>'source_kind'='agent' AND payload->>'source_id'=:id"),
                {"id": str(agent)}) == job_count
            await db.execute(text("DROP TRIGGER break_synthetic_agent_update ON agent_skills"))

        # Revoke the global management grant without refreshing the issued
        # bearer. It is still an editor, but no longer this Agent's manager.
        async with committed_database.begin() as db:
            role = await db.scalar(select(Role.id).where(Role.code == "synthetic-agent-create-global"))
            grant = await db.scalar(select(Privilege.id).where(Privilege.code == "AGENT_MANAGE_ALL"))
            assert role and grant
            assigned = await db.get(RolePrivilege, (role, grant))
            assert assigned
            await db.delete(assigned)
        revoked = await client.put(path, headers=global_, json={"first_name": "Forbidden after revoke"})
        assert revoked.status_code == 403, revoked.text
        retry = await client.put(path, headers=local, json=fault_payload)
        assert retry.status_code == 200 and retry.json()["first_name"] == "Rollback" and retry.json()["voice"] is None
