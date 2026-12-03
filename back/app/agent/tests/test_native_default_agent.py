"""Verify the shared native assistant proposal from signup and DbAdmin."""

import asyncio
import json
from pathlib import Path

import pytest
from sqlalchemy import select, text

from app.agent.avatars import normalize_avatar
from app.agent.defaults import installed_galaris_agent_id
from app.agent.models import Agent, Title
from app.connection import Connection, ConnectionFunctionState
from app.connection.facade import get_management_scope, set_connection_function_state
from app.document import Document
from app.services import ServiceModel, has_documentation_access, native_service_codes_for_service
from app.services.mandatory_services import AUTO_CONNECTED_INTEGRATED_SERVICE_CODES
from app.services.mcp_loader import load_mcp_tools
from app.share import ShareEffectiveAccess
from app.skill import AgentSkill, skill_service
from app.voice.facade import voice_auto_answer_agents
from core.authorize import Assignment, Role
from core.database import get_db_session, run_postgres_command
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params
from core.settings import settings
from scripts.export_default_agent_seed import CATALOG, PORTRAIT, SOURCE, build_catalog


SPECIALIST_SKILLS = {"galaris-lab", "galaris-knowledge", "galaris-plugin-development"}
_PASSWORD = "Synthetic-proposal-password-123"


def test_native_initial_assistant_assets_match_runtime_declarations():
    assert Path(CATALOG).read_text(encoding="utf-8") == build_catalog()
    assert Path(PORTRAIT).read_bytes() == normalize_avatar(Path(SOURCE).read_bytes())


async def _signup(client, label):
    return await client.post("/api/auth/register", timeout=20, json={
        "email": f"native-proposal-{label}@example.com",
        "password": _PASSWORD,
    })


async def _login(client, email):
    response = await client.post("/api/auth/login-json", json={"email": email, "password": _PASSWORD})
    assert response.status_code == 200, response.text
    return {"Authorization": f"Bearer {response.json()['access_token']}"}


async def _assistant(db) -> Agent:
    agent_id = await installed_galaris_agent_id()
    assert agent_id is not None
    proposal = await db.get(Agent, agent_id)
    assert proposal is not None
    return proposal


async def _reconcile_assistant() -> bytes:
    return await run_postgres_command(
        "/usr/local/bin/galaris-runtime", "dbadmin-run-native-data",
        {"key": "app.agent.initial_galaris"}, timeout=30,
    )


@pytest.mark.asyncio
async def test_native_signup_seeds_and_never_reasserts_revoked_assistant_grants(committed_database):
    async with committed_database.begin() as writer:
        # A JSON null configuration is not an enabled REST capability.
        await writer.execute(text("UPDATE public.services SET rest_config='null'::jsonb WHERE code='agent'"))
    async with _standalone(settings.POSTGRES_DB) as client:
        signup = await _signup(client, "initial")
        assert signup.status_code == 201
        assert "Set-Cookie" not in signup.headers
        account = signup.json()
        manager = account["id"]
        headers = await _login(client, account["email"])
        async with get_db_session() as db:
            proposal = await _assistant(db)
            assert (proposal.first_name, proposal.last_name, proposal.code) == ("Galaris", "", "galaris")
            assert proposal.user_id == manager
            assert proposal.profile_id is None and proposal.task_harness_id is None
            assert proposal.agent_driver == "internal" and proposal.avatar == Path(PORTRAIT).read_bytes()
            assert proposal.job_description and "Consult the Galaris documentation" in proposal.job_description
            assert await has_documentation_access(proposal.id)
            assert SPECIALIST_SKILLS <= set(await skill_service.get_assigned_codes(proposal.id))
            assert await voice_auto_answer_agents() == {proposal.id}
            connection_rows = (await db.execute(
                select(Connection, ServiceModel).join(ServiceModel).where(Connection.agent_id == proposal.id)
            )).all()
            seed_codes = AUTO_CONNECTED_INTEGRATED_SERVICE_CODES | {"topic"}
            assert seed_codes <= {service.code for _, service in connection_rows}
            definitions = load_mcp_tools()
            for connection, service in connection_rows:
                if service.code not in seed_codes:
                    continue
                assert connection.active
                states = (await db.execute(
                    select(ConnectionFunctionState.function_name, ConnectionFunctionState.state)
                    .where(ConnectionFunctionState.connection_id == connection.id)
                )).all()
                expected = {
                    definition.name for definition in definitions
                    if definition.service_code in native_service_codes_for_service(service)
                }
                assert dict(states) == dict.fromkeys(expected, "enabled"), service.code
            assert await get_management_scope(proposal.id, "service") == "all"
            for code in ("calendar", "contact", "document", "goal", "process", "task"):
                assert await get_management_scope(proposal.id, code) == "personal"
            service_agent = next(connection for connection, service in connection_rows if service.code == "agent")
            agent_connection_id = service_agent.id
            await set_connection_function_state(agent_connection_id, "agent_create", "disabled", commit=False)
            specialist = await skill_service.get_by_code("galaris-plugin-development")
            assert specialist is not None
            await skill_service.set_agent_authorization(specialist.id, proposal.id, "disabled")
            proposal.first_name = "Synthetic renamed assistant"
            await db.merge(Param(name=Params.ALLOW_USER_REGISTRATION, value="true"))
            assistant = proposal.id

        opened = await client.get(f"/api/agents/{assistant}", headers=headers)
        assert opened.status_code == 200, opened.text
        assert opened.json()["is_owner"] and opened.json()["user"]["id"] == manager
        assert (await _signup(client, "later")).status_code == 201
        assert json.loads(await _reconcile_assistant()) == {"kind": "reconciler"}
        async with get_db_session() as db:
            proposal = await _assistant(db)
            assert "galaris-plugin-development" not in await skill_service.get_assigned_codes(assistant)
            proposal.soft_delete()
        assert json.loads(await _reconcile_assistant()) == {"kind": "reconciler"}
        assert (await client.get(f"/api/agents/{assistant}", headers=headers)).status_code == 404
        async with get_db_session() as db:
            assert await installed_galaris_agent_id() is None
            all_agents = list(await db.scalars(select(Agent).execution_options(include_historized=True)))
            assert len(all_agents) == 1 and all_agents[0].id == assistant
            assert all_agents[0].first_name == "Synthetic renamed assistant" and all_agents[0].deleted_at is not None
            assert await db.scalar(select(ConnectionFunctionState.state).where(
                ConnectionFunctionState.connection_id == agent_connection_id,
                ConnectionFunctionState.function_name == "agent_create",
            )) == "disabled"


@pytest.mark.asyncio
@pytest.mark.parametrize("retry_from", ["signup", "dbadmin"])
async def test_native_proposal_rolls_back_and_concurrent_retry_inherits_only_public_documents(
    committed_database, retry_from,
):
    # Fail the Agent transaction after inserting connections/functions, not the
    # already committed account. A later notice must retry the whole proposal.
    async with committed_database.begin() as writer:
        await writer.execute(text("""ALTER TABLE public.agent_skills ADD CONSTRAINT synthetic_block_proposal
            CHECK (active IS DISTINCT FROM TRUE)"""))
    async with _standalone(settings.POSTGRES_DB) as client:
        first = await _signup(client, "rollback")
        assert first.status_code == 201
        account = first.json()
        manager = account["id"]
        assert await _login(client, account["email"])
        if retry_from == "dbadmin":
            with pytest.raises(RuntimeError, match="assign initial assistant skills: SQLSTATE 23514"):
                await _reconcile_assistant()
        async with get_db_session() as db:
            assert await db.scalar(select(Agent.id)) is None
            assert await db.scalar(select(Connection.id)) is None
            assert await db.scalar(select(AgentSkill.id)) is None
            assert await db.scalar(select(Param.value).where(Param.name == Params.GALARIS_AGENT_ID)) is None
            public = Document(owner_user_id=manager, provider_code="native", resource_id="synthetic-proposal-public",
                title="Synthetic public document", global_access=2, content_hash="0" * 64)
            private = Document(owner_user_id=manager, provider_code="native", resource_id="synthetic-proposal-private",
                title="Synthetic private document", content_hash="0" * 64)
            db.add_all([public, private])
            await db.flush()
            public_id, private_id = public.share_id, private.share_id
            title_id = await db.scalar(select(Title.id).order_by(Title.id).limit(1))
            occupied = Agent(
                user_id=manager, title_id=title_id, code="galaris",
                first_name="Synthetic unrelated agent", last_name="",
            )
            occupied.soft_delete()
            db.add(occupied)
            await db.execute(text("ALTER TABLE public.agent_skills DROP CONSTRAINT synthetic_block_proposal"))
            await db.merge(Param(name=Params.ALLOW_USER_REGISTRATION, value="true"))
            if retry_from == "dbadmin":
                # The original manager remains active but no longer has a live
                # admin assignment. A retry must not reuse an old entitlement.
                assignment = await db.scalar(select(Assignment).join(Role).where(
                    Assignment.user_id == manager, Role.code == "admin",
                ))
                assert assignment is not None
                admin_id = assignment.role_id
                assignment.soft_delete()

        if retry_from == "dbadmin":
            assert json.loads(await _reconcile_assistant()) == {"kind": "reconciler"}
            successor = await _signup(client, "successor")
            assert successor.status_code == 201, successor.text
            async with get_db_session() as db:
                assert await installed_galaris_agent_id() is None
                manager = successor.json()["id"]
                db.add(Assignment(user_id=manager, role_id=admin_id, is_default=True))
            results = await asyncio.gather(_reconcile_assistant(), _reconcile_assistant())
            assert [json.loads(result) for result in results] == [{"kind": "reconciler"}] * 2
            headers = await _login(client, successor.json()["email"])
        else:
            subsequent = await asyncio.gather(_signup(client, "retry1"), _signup(client, "retry2"))
            assert [response.status_code for response in subsequent] == [201, 201]
            headers = await _login(client, account["email"])
        async with get_db_session() as db:
            proposal = await _assistant(db)
            proposal_id = proposal.id
            assert proposal.user_id == manager and len(list(await db.scalars(select(Agent.id)))) == 1
            assert proposal.code == "galaris-2"
            assert await db.scalar(select(Agent.first_name).where(
                Agent.code == "galaris", Agent.deleted_at.is_not(None),
            ).execution_options(include_historized=True)) == "Synthetic unrelated agent"
            assert await db.scalar(select(ShareEffectiveAccess.can_write).where(
                ShareEffectiveAccess.agent_id == proposal.id, ShareEffectiveAccess.share_id == public_id,
            )) is True
            assert await db.scalar(select(ShareEffectiveAccess.id).where(
                ShareEffectiveAccess.agent_id == proposal.id, ShareEffectiveAccess.share_id == private_id,
            )) is None
        opened = await client.get(f"/api/agents/{proposal_id}", headers=headers)
        assert opened.status_code == 200, opened.text
        assert opened.json()["is_owner"] and opened.json()["user"]["id"] == manager
