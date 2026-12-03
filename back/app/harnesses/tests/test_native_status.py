"""Supervise the embedded badge without probing an unported provider."""

import asyncio
from datetime import datetime, timezone

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, AgentTeam, Title
from app.harnesses.models import AgentHarness, Harness
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


_PREFIX = "/api/harnesses/agents"
_PASSWORD = "synthetic-harness-badge-851"
_EMBEDDED = {
    "status": "internal", "name": None, "capabilities": [], "lifecycle_status": "internal",
    "managed": False, "last_error": None, "skills_status": "not_applicable", "available_actions": [],
}


@pytest.mark.asyncio
async def test_native_embedded_harness_status_matches_live_ownership_and_never_probes_external_targets(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    accepted: list[object] = []

    def received(_: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        accepted.append(writer.get_extra_info("peername"))
        writer.close()

    async with await asyncio.start_server(received, "127.0.0.1", 0) as provider:
        url = f"http://127.0.0.1:{provider.sockets[0].getsockname()[1]}"
        owner_email = "synthetic-harness-owner@example.com"
        teammate_email = "synthetic-harness-teammate@example.com"
        secret_fixture = "synthetic-external-provider-never-return"
        async with committed_database.begin() as writer:
            codes = ("AGENT_ACCESS", "AGENT_EDIT", "AGENT_MANAGE_ALL")
            grants = {value.code: value for value in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
            assert set(grants) == set(codes)
            local = Role(code="synthetic-harness-local", privileges=[grants["AGENT_ACCESS"]])
            global_role = Role(code="synthetic-harness-global", privileges=[grants["AGENT_EDIT"], grants["AGENT_MANAGE_ALL"]])
            hashed = encrypt_password(_PASSWORD)
            owner = User(email=owner_email, hashed_password=hashed, is_active=True, language="fr")
            teammate = User(email=teammate_email, hashed_password=hashed, is_active=True, language="fr")
            title = Title(label="Synthetic Harness title", gender="F")
            team = TeamModel(name="Synthetic Harness teammates")
            target = Harness(name="Synthetic external provider", provider_code="openai_messages", driver_code="openai_messages",
                             enabled=True, base_url=url, model="synthetic-test-model", api_token_encrypted=secret_fixture)
            writer.add_all([local, global_role, owner, teammate, title, team, target])
            await writer.flush()
            elevated = Assignment(user_id=owner.id, role_id=global_role.id)
            writer.add_all([Assignment(user_id=owner.id, role_id=local.id, is_default=True), elevated,
                            Assignment(user_id=teammate.id, role_id=local.id, is_default=True),
                            TeamUserModel(team_id=team.id, user_id=teammate.id)])
            internal = Agent(code="badge-internal", first_name="Synthetic internal", last_name="", user_id=owner.id, title_id=title.id)
            claude = Agent(code="badge-claude", first_name="Synthetic Claude", last_name="", user_id=owner.id, title_id=title.id,
                           agent_driver="claude_embedded")
            pilot = Agent(code="badge-pilot", first_name="Synthetic Rust", last_name="", user_id=owner.id, title_id=title.id,
                          agent_driver="rust_task_pilot")
            going_local = Agent(code="badge-cleanup", first_name="Synthetic cleanup", last_name="", user_id=owner.id, title_id=title.id)
            external = Agent(code="badge-remote", first_name="Synthetic remote", last_name="", user_id=owner.id, title_id=title.id,
                             agent_driver="openai_messages", task_harness_id=target.id)
            legacy_external = Agent(code="badge-legacy", first_name="Synthetic legacy", last_name="", user_id=owner.id, title_id=title.id,
                                    agent_driver="hermes")
            archived = Agent(code="badge-archived", first_name="Synthetic archived", last_name="", user_id=owner.id, title_id=title.id,
                             deleted_at=datetime(2026, 8, 24, 10, 0, 0, tzinfo=timezone.utc))
            writer.add_all([internal, claude, pilot, going_local, external, legacy_external, archived])
            await writer.flush()
            assignment = AgentHarness(agent_id=external.id, harness_id=target.id, provider_code="openai_messages",
                                      lifecycle_status="ready", runtime_base_url=url, runtime_token_encrypted=secret_fixture,
                                      provider_metadata={"target_internal": False})
            writer.add_all([assignment, AgentTeam(agent_id=internal.id, team_id=team.id),
                            AgentHarness(agent_id=going_local.id, provider_code="codex", lifecycle_status="deprovisioning",
                                         provider_metadata={"target_internal": True}, runtime_base_url=url,
                                         last_error=secret_fixture)])
            await writer.flush()
            await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="en"))
            embedded_ids = [internal.id, claude.id, pilot.id, going_local.id]
            own, remote, historical, retired = internal.id, external.id, legacy_external.id, archived.id
            remote_assignment, elevated_id, global_id = assignment.id, elevated.id, global_role.id
            owner_id, teammate_id = owner.id, teammate.id

        async with (
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
            _standalone(settings.POSTGRES_DB) as native,
        ):
            async def compare(id: int | str, expected: int, bearer: dict[str, str]) -> dict:
                path = f"{_PREFIX}/{id}/status"
                actual = await native.get(path, headers=bearer)
                reference = await legacy.get(path, headers=bearer)
                assert actual.status_code == reference.status_code == expected
                assert actual.json() == reference.json()
                if expected == 401:
                    assert actual.headers["WWW-Authenticate"] == "Bearer"
                return actual.json()

            assert await compare(own, 401, {}) == {"detail": "Not authenticated"}
            response = await native.post("/api/auth/login-json", json={"email": owner_email, "password": _PASSWORD})
            assert response.status_code == 200 and "Set-Cookie" in response.headers
            owner_headers = {"Authorization": f"Bearer {response.json()['access_token']}"}
            catalogued = await native.get("/api/agents", headers=owner_headers)
            assert catalogued.status_code == 200 and own in [row["id"] for row in catalogued.json()]
            for id in embedded_ids:
                assert await compare(id, 200, owner_headers) == _EMBEDDED
            denied = {"detail": "Accès refusé par la règle d’autorisation"}
            assert await compare(retired, 403, owner_headers) == denied
            assert await compare("not-an-id", 403, owner_headers) == denied

            for id in (remote, historical):
                unavailable = await native.get(f"{_PREFIX}/{id}/status", headers=owner_headers)
                assert unavailable.status_code == 503
                assert unavailable.json() == {"detail": "External Harness status is unavailable in the native server"}
                assert secret_fixture not in unavailable.text and url not in unavailable.text
            assert accepted == []

            switched = await legacy.post("/api/authorize/switch-role", headers=owner_headers, json={"role_id": global_id})
            assert switched.status_code == 200
            elevated_headers = {"Authorization": f"Bearer {switched.json()['access_token']}"}
            assert await compare(retired, 404, elevated_headers) == {"detail": "Agent not found"}
            assert await compare(0, 404, elevated_headers) == {"detail": "Agent not found"}
            async with committed_database.begin() as writer:
                await writer.execute(delete(Assignment).where(Assignment.id == elevated_id))
                unchanged = await writer.get(AgentHarness, remote_assignment)
                assert unchanged is not None and unchanged.lifecycle_status == "ready"
                assert unchanged.runtime_token_encrypted == secret_fixture
            revoked = await compare(own, 403, elevated_headers)
            assert revoked["detail"].startswith("Privilège manquant")

            async with httpx.AsyncClient(base_url=native.base_url, trust_env=False) as other_browser:
                response = await other_browser.post("/api/auth/login-json", json={"email": teammate_email, "password": _PASSWORD})
            assert response.status_code == 200
            teammate_headers = {"Authorization": f"Bearer {response.json()['access_token']}"}
            detail = await native.get(f"/api/agents/{own}", headers=teammate_headers)
            assert detail.status_code == 200 and "agent_driver" not in detail.json()
            assert await compare(own, 403, teammate_headers) == denied
            async with committed_database.begin() as writer:
                transferred = await writer.get(Agent, own)
                assert transferred is not None and transferred.user_id == owner_id
                transferred.user_id = teammate_id
            assert await compare(own, 403, owner_headers) == denied
            assert await compare(own, 200, teammate_headers) == _EMBEDDED
            assert (await native.post(f"{_PREFIX}/{own}/status", headers=teammate_headers)).status_code == 405
            assert accepted == []
