"""Replay the Agent editor's create request through FastAPI and native HTTP."""

import asyncio

import httpx
import pytest
from sqlalchemy import select, text

from app.agent.models import Agent, Title
from app.connection import Connection
from app.document import Document
from app.llm.profile_models import LlmProfile
from app.services import ServiceModel
from app.services.mandatory_services import AUTO_CONNECTED_INTEGRATED_SERVICE_CODES
from app.share import ShareEffectiveAccess
from app.skill import AgentSkill
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import runtime_settings
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password

URL = "/api/agents"
PASSWORD = "Synthetic-editorial-agent-create-723"
EDITORIAL = {"X-Editorial-Profile-Version": "1"}


async def setup(committed_database):
    async with committed_database.begin() as writer:
        privileges = {p.code: p for p in (await writer.scalars(select(Privilege).where(
            Privilege.code.in_(("AGENT_ACCESS", "AGENT_EDIT", "AGENT_MANAGE_ALL")),
        ))).all()}
        events = {}
        for label, codes, active in (
            ("local", ["AGENT_EDIT"], True),
            ("global", ["AGENT_EDIT", "AGENT_MANAGE_ALL"], True),
            ("reader", ["AGENT_ACCESS"], True),
            ("inactive", ["AGENT_ACCESS"], False),
        ):
            email = f"synthetic-agent-create-{label}@example.com"
            user = User(email=email, hashed_password=encrypt_password(PASSWORD), display_name=f"Synthetic {label}",
                        is_active=active, language="en")
            role = Role(code=f"synthetic-agent-create-{label}", privileges=[privileges[code] for code in codes])
            writer.add_all([user, role])
            await writer.flush()
            writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
            events[label] = (email, user.id)
        title = Title(label="Synthetic Agent creation title", gender="F")
        public = Document(owner_user_id=events["local"][1], provider_code="native",
                          resource_id="synthetic-agent-create-public", title="Synthetic public document",
                          global_access=2, content_hash="0" * 64)
        private = Document(owner_user_id=events["local"][1], provider_code="native",
                           resource_id="synthetic-agent-create-private", title="Synthetic private document",
                           content_hash="0" * 64)
        writer.add_all([title, public, private])
        await writer.flush()
        profile = await writer.scalar(select(LlmProfile.id).limit(1))
        assert profile is not None
        return events, title.id, profile, public.share_id, private.share_id


async def login(client, email):
    # Reusing a client must not offer the previous actor's refresh cookie.
    # FastAPI would correctly revoke that browser session during new login.
    client.cookies.clear()
    result = await client.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
    client.cookies.clear()
    assert result.status_code == 200, result.text
    return {"Authorization": f"Bearer {result.json()['access_token']}"}


@pytest.mark.asyncio
@pytest.mark.parametrize("runtime", ("fastapi", "native"))
async def test_create_internal_agent_through_http(
    runtime, committed_database, monkeypatch,
):
    from app.console import provisioning
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    console_requests = []

    async def no_external_console(agent):
        console_requests.append(agent.id)
        raise RuntimeError("Synthetic offline Console")

    monkeypatch.setattr(provisioning, "provision_embedded_console", no_external_console)
    actors, title, profile, public, private = await setup(committed_database)
    legacy = httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                               base_url="http://localhost")
    async with _standalone(settings.POSTGRES_DB) as native, legacy:
        client = legacy if runtime == "fastapi" else native
        local = await login(client, actors["local"][0])
        global_ = await login(client, actors["global"][0])
        reader = await login(client, actors["reader"][0])
        payload = {
            "title_id": title, "code": "  synthetic-internal-agent  ", "first_name": "Édith", "last_name": None,
            "job_title": "Synthetic PLAN manager", "personality": "Clear and concise.",
            "job_description": "<p>Use <strong>the current plan</strong>.</p>",
            "agent_driver": " INTERNAL ", "profile_id": profile, "fallback_profile_id": profile, "voice": None,
        }
        created = await client.post(URL, headers={**local, **EDITORIAL}, json=payload)
        assert created.status_code == 201, created.text
        body = created.json()
        agent = body["id"]
        assert body["agent_driver"] == "internal" and body["task_harness_id"] is None
        assert body["user_id"] == actors["local"][1] and body["is_owner"] is True
        assert body["code"] == "synthetic-internal-agent" and body["last_name"] == ""
        assert body["personality"] == "<p>Clear and concise.</p>" and body["job_description"] == payload["job_description"]
        assert body["profile"] == body["fallback_profile"] and body["profile"]["id"] == profile
        assert body["team_ids"] == [] and body["memory_item_id"] is None
        assert body["content_profile"] == "rich-text" and body["content_profile_version"] == 1
        assert body["has_avatar"] is False and body["avatar_uri"] is None
        native_local = local if client is native else await login(native, actors["local"][0])
        native_reader = reader if client is native else await login(native, actors["reader"][0])
        legacy_local = local if client is legacy else await login(legacy, actors["local"][0])
        legacy_reader = reader if client is legacy else await login(legacy, actors["reader"][0])
        for query_api in (legacy, native):
            fetched = await query_api.get(f"{URL}/{agent}", headers=legacy_local if query_api is legacy else native_local)
            assert fetched.status_code == 200 and fetched.json() == body, fetched.text
            denied = await query_api.get(f"{URL}/{agent}", headers=legacy_reader if query_api is legacy else native_reader)
            assert denied.status_code == 404, denied.text

        rejects = (
            ({**local}, {}, 409, "Editorial HTML profile 1"),
            ({**reader, **EDITORIAL}, {}, 403, None),
            ({**local, **EDITORIAL}, {"user_id": actors["reader"][1]}, 403, "global Agent manager"),
            ({**global_, **EDITORIAL}, {"user_id": actors["inactive"][1]}, 400, None),
            ({**local, **EDITORIAL}, {"first_name": " \t"}, 422, None),
            ({**local, **EDITORIAL}, {"code": "bad.code"}, 400, None),
            ({**local, **EDITORIAL}, {"title_id": 2_000_000_000}, 400, None),
            ({**local, **EDITORIAL}, {"fallback_profile_id": 2_000_000_000}, 400, None),
            ({**local, **EDITORIAL}, {"authorization_version": 7}, 422, None),
            ({**local, **EDITORIAL}, {"group_id": 1}, 422, None),
            ({**local, **EDITORIAL}, {"agent_driver": "openai_messages"}, 400, None),
            ({**local, **EDITORIAL}, {"code": "synthetic-internal-agent"}, 400, None),
        )
        for headers, changes, status, message in rejects:
            response = await client.post(URL, headers=headers,
                                         json={**payload, "code": "never-created-agent", **changes})
            assert response.status_code == status, (changes, response.text)
            assert message is None or message in response.json()["detail"], response.text

        assigned = await client.post(URL, headers={**global_, **EDITORIAL},
                                     json={**payload, "code": "synthetic-assigned-agent", "user_id": actors["reader"][1]})
        assert assigned.status_code == 201, assigned.text
        assert assigned.json()["is_owner"] is False and assigned.json()["user"]["id"] == actors["reader"][1]
        assert (await native.get(f"{URL}/{assigned.json()['id']}", headers=native_local)).status_code == 404
        assert (await native.get(f"{URL}/{assigned.json()['id']}", headers=native_reader)).json()["is_owner"] is True

        async with committed_database() as db:
            rows = list((await db.scalars(select(Agent).order_by(Agent.id))).all())
            assert [row.code for row in rows] == ["synthetic-internal-agent", "synthetic-assigned-agent"]
            for row in rows:
                grants = (await db.execute(select(ShareEffectiveAccess.share_id, ShareEffectiveAccess.can_write)
                    .where(ShareEffectiveAccess.agent_id == row.id))).all()
                assert (public, True) in grants and all(share != private for share, _ in grants)
                skills = (await db.scalars(select(AgentSkill).where(AgentSkill.agent_id == row.id))).all()
                assert skills and all(skill.active is None for skill in skills)
                service_rows = (await db.execute(select(ServiceModel.code, Connection.active)
                    .join(Connection, Connection.service_id == ServiceModel.id)
                    .where(Connection.agent_id == row.id))).all()
                service_map = dict(service_rows)
                assert set(service_map) == AUTO_CONNECTED_INTEGRATED_SERVICE_CODES
                assert service_map["file_sharing"] and service_map["task"] and "console" not in service_map
                goal = (await db.execute(text("""
                    SELECT g.id::text, g.tracking_document_id::text, d.owner_agent_id, d.visibility
                      FROM goals g JOIN documents d ON d.id=g.tracking_document_id
                     WHERE g.agent_id=:agent AND g.is_weekly_retrospective AND g.deleted_at IS NULL
                    """), {"agent": row.id})).one()
                assert goal.owner_agent_id == row.id and goal.visibility == "private"
                jobs = (await db.execute(text("""
                    SELECT payload->>'source_kind' AS kind, payload->>'source_id' AS source
                      FROM memory_automation_jobs
                     WHERE kind='source_projection' AND payload->>'action'='upsert'
                       AND payload->>'source_id' IN (:agent,:goal)
                    """), {"agent": str(row.id), "goal": goal[0]})).all()
                assert set(jobs) == {("agent", str(row.id)), ("goal", goal[0])}, jobs
        assert len(console_requests) == (2 if runtime == "fastapi" else 0)

        # A late projection fails after the tracking document already exists.
        # The sequence survives rollback and proves the precise failure point.
        async with committed_database.begin() as db:
            await db.execute(text("CREATE SEQUENCE synthetic_agent_creation_fault"))
            await db.execute(text("""
                CREATE FUNCTION reject_synthetic_agent_creation() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    IF EXISTS (SELECT FROM agents WHERE id=NEW.agent_id AND code=TG_ARGV[0])
                       AND EXISTS (SELECT FROM documents WHERE id=NEW.tracking_document_id) THEN
                        PERFORM nextval('synthetic_agent_creation_fault');
                        RAISE EXCEPTION 'synthetic rollback after initial private tracking';
                    END IF;
                    RETURN NEW;
                END $$
                """))
            await db.execute(text("CREATE TRIGGER break_synthetic_agent_creation BEFORE INSERT ON goals"
                                  " FOR EACH ROW EXECUTE FUNCTION reject_synthetic_agent_creation('retry-agent')"))
        fault_payload = {**payload, "code": "retry-agent"}
        failure = await client.post(URL, headers={**local, **EDITORIAL}, json=fault_payload)
        assert failure.status_code == 500, failure.text
        assert "synthetic rollback after initial private tracking" not in failure.text
        async with committed_database.begin() as db:
            assert await db.scalar(text("SELECT is_called FROM synthetic_agent_creation_fault"))
            assert await db.scalar(select(Agent.id).where(Agent.code == "retry-agent")) is None
            assert await db.scalar(text("SELECT count(*) FROM documents")) == 4
            await db.execute(text("DROP TRIGGER break_synthetic_agent_creation ON goals"))

        # The real uniqueness fence admits at most one retry.
        same = await asyncio.gather(*(
            client.post(URL, headers={**local, **EDITORIAL}, json=fault_payload) for _ in range(2)
        ))
        assert sorted(result.status_code for result in same) == [201, 400], [result.text for result in same]
        assert (await native.get(f"{URL}/{next(result.json()['id'] for result in same if result.status_code == 201)}",
                                 headers=native_local)).status_code == 200
