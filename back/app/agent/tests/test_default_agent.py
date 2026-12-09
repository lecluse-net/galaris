"""The bundled assistant is a proposal that administrators keep control of."""

import asyncio
from unittest.mock import AsyncMock

import pytest
from sqlalchemy import delete, select

from app.agent.defaults import default_agent_dataset
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import get_management_scope, has_active_service_function, set_connection_function_state, set_management_scope
from app.skill import AgentSkill, skill_service
from app.skill.dbadmin import datasets as skill_datasets
from app.services import ServiceModel, has_documentation_access, has_galaris_admin_access, initialize_admin_agent_connections
from app.services.dbadmin import datasets as tool_datasets
from core.authorize import Assignment, Role
from core.database import get_db_session
from core.dbadmin import DbAdminDatasetResult, reconcile_dataset
from core.user import UserModel, notify_user_access_changed
from core.params import Param, Params


GALARIS_SPECIALIST_SKILLS = ("galaris-lab", "galaris-knowledge", "galaris-plugin-development")


async def _admin(db):
    user = UserModel(email="seed-admin@example.test", hashed_password="unused", is_active=True)
    db.add(user)
    await db.flush()
    role = await db.scalar(select(Role).where(Role.code == "admin"))
    db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    await db.flush()
    return user


async def _proposal(db):
    agent_id = await db.scalar(select(Param.value).where(Param.name == Params.GALARIS_AGENT_ID))
    return (await db.scalars(select(Agent).where(Agent.id == int(agent_id)))).one()


@pytest.mark.asyncio
async def test_default_agent_waits_for_legacy_service_policies_to_move(db):
    from app.services.tests.dbadmin_fixtures import sync_mandatory_services

    await _admin(db)
    db.add_all([ServiceModel(code="audio", label="Legacy audio"),
                ServiceModel(code="conversation", label="Legacy conversation")])
    await db.flush()

    dataset = default_agent_dataset()
    assert (await reconcile_dataset(db, dataset)).inserted == 0
    assert await db.scalar(select(Param.value).where(Param.name == Params.GALARIS_AGENT_ID)) is None

    await sync_mandatory_services()
    assert (await reconcile_dataset(db, dataset)).inserted == 1
    proposed = await _proposal(db)
    for service_code, name in (("multimedia", "audio_transcribe"), ("chat", "chat_round_get")):
        assert await has_active_service_function(proposed.id, service_code, name)
    assert (await reconcile_dataset(db, dataset)).inserted == 0


@pytest.mark.asyncio
async def test_replaying_initial_agent_does_not_load_unrelated_profiles(db):
    from sqlalchemy import event
    from app.document import Document
    from app.share import ShareEffectiveAccess

    manager = await _admin(db)
    public = Document(owner_user_id=manager.id, provider_code="native", resource_id="seed-public",
                      title="Already shared", global_access=2, content_hash="0" * 64)
    db.add(public)
    await db.flush()
    dataset = default_agent_dataset()
    assert (await reconcile_dataset(db, dataset)).inserted == 1
    proposed = await _proposal(db)
    assert await db.scalar(select(ShareEffectiveAccess.can_write).where(
        ShareEffectiveAccess.agent_id == proposed.id, ShareEffectiveAccess.share_id == public.share_id)) is True
    connection = (await db.connection()).sync_connection

    async def rows_read():
        rows = []
        def count(_conn, cursor, _sql, _params, context, _many):
            if context.compiled and cursor.description:
                rows.append(cursor.rowcount)
        event.listen(connection, "after_cursor_execute", count)
        try:
            assert await reconcile_dataset(db, dataset) == DbAdminDatasetResult()
        finally:
            event.remove(connection, "after_cursor_execute", count)
        return sum(rows)

    before = await rows_read()
    db.add_all(Agent(code=f"synthetic-extra-{i}", first_name="Extra", last_name=str(i),
                     user_id=manager.id, title_id=proposed.title_id) for i in range(50))
    await db.flush()
    after = await rows_read()
    print(f"SEED_PERF agents=1 rows={before} agents=51 rows={after}")
    assert after == before, (before, after)


@pytest.mark.asyncio
async def test_new_galaris_has_all_internal_tools_and_function_permissions(db):
    from app.connection.facade import resolve_function, set_connection_function_state
    from app.services import load_mcp_tools, native_service_codes_for_service
    from app.services.mandatory_services import AUTO_CONNECTED_INTEGRATED_SERVICE_CODES
    from app.voice.facade import voice_auto_answer_agents

    await _admin(db)
    await reconcile_dataset(db, default_agent_dataset())
    agent = await _proposal(db)
    connections = (await db.execute(select(Connection, ServiceModel).join(ServiceModel).where(
        Connection.agent_id == agent.id,
        ServiceModel.code.in_(AUTO_CONNECTED_INTEGRATED_SERVICE_CODES),
    ))).all()
    # The assistant also gets Topics, an internal opt-in tool for ordinary agents.
    topic = await db.scalar(select(ServiceModel).where(ServiceModel.code == "topic"))
    topic_connection = await db.scalar(select(Connection).where(
        Connection.agent_id == agent.id, Connection.service_id == topic.id))
    assert topic_connection is not None and topic_connection.active
    assert {tool.code for _, tool in connections} == AUTO_CONNECTED_INTEGRATED_SERVICE_CODES
    for connection, tool in connections:
        assert connection.active, tool.code
        for definition in load_mcp_tools():
            if definition.service_code in native_service_codes_for_service(tool):
                policy = await resolve_function(connection, definition.name)
                assert policy["effective_state"] == "enabled", definition.name
    assert await voice_auto_answer_agents() == {agent.id}
    assert await has_active_service_function(agent.id, "topic", "topic_create")
    # Initial maximum permissions remain ordinary administrator-owned settings afterward.
    admin_connection = next(connection for connection, tool in connections if tool.code == "agent")
    await set_connection_function_state(admin_connection.id, "agent_create", "disabled", commit=False)
    await set_management_scope(admin_connection.id, "team",
                          commit=False, authorized=True)
    admin_connection.active = False
    await db.commit()
    for definition in tool_datasets():
        await reconcile_dataset(db, definition)
    await reconcile_dataset(db, default_agent_dataset())
    await db.refresh(admin_connection)
    assert not admin_connection.active
    assert await get_management_scope(agent.id, "agent") == "usage"
    assert (await resolve_function(admin_connection, "agent_create"))["effective_state"] == "disabled"


@pytest.mark.asyncio
@pytest.mark.parametrize("skill_code", GALARIS_SPECIALIST_SKILLS)
@pytest.mark.parametrize("custom_avatar", [b"synthetic-custom-avatar", None])
async def test_seed_waits_for_manager_then_preserves_edits_revocations_and_deletion(db, skill_code, custom_avatar):
    dataset = default_agent_dataset()
    assert await reconcile_dataset(db, dataset) == DbAdminDatasetResult()
    user = await _admin(db)
    user.is_active = False
    await db.flush()
    assert await reconcile_dataset(db, dataset) == DbAdminDatasetResult()
    user.is_active = True
    await db.flush()
    assert (await reconcile_dataset(db, dataset)).inserted == 1
    agent = await _proposal(db)
    assert agent.first_name == "Galaris"
    assert agent.user_id == user.id
    assert agent.agent_driver == "internal"
    assert agent.work_harness_id is None and agent.profile_id is None
    assert await db.scalar(select(Param.value).where(Param.name == Params.GALARIS_AGENT_ID)) == str(agent.id)
    from app.agent.avatars import validate_avatar

    assert agent.avatar is not None
    validate_avatar(agent.avatar)
    assert await has_galaris_admin_access(agent.id)
    assert await has_documentation_access(agent.id)
    assert await has_active_service_function(agent.id, "service", "service_list")
    assert await has_active_service_function(agent.id, "agent", "agent_options")
    scoped_tools = {"service", "agent", "skills", "chat"}
    assert await get_management_scope(agent.id, "galaris") == "usage"
    assert await get_management_scope(agent.id, "process") == "personal"
    assert await get_management_scope(agent.id, "goal") == "personal"
    assert await get_management_scope(agent.id, "calendar") == "personal"
    assert await get_management_scope(agent.id, "contact") == "personal"
    assert await get_management_scope(agent.id, "document") == "personal"
    assert await get_management_scope(agent.id, "work") == "personal"
    for service_code in scoped_tools:
        assert await get_management_scope(agent.id, service_code) == "all", service_code
    skill = await skill_service.get_by_code(skill_code)
    assert skill is not None and not skill.global_enabled
    assert skill_code in await skill_service.get_assigned_codes(agent.id)

    agent.first_name = "Custom assistant"
    agent.code = "custom-assistant"
    agent.job_description = "<p>Custom duties</p>"
    agent.avatar = custom_avatar
    from app.llm.profile_models import LlmProfile

    custom_profile = LlmProfile(label="Custom profile", code="custom-profile")
    db.add(custom_profile)
    await db.flush()
    agent.profile_id = custom_profile.id
    agent.agent_driver = "hermes"
    for service_code in scoped_tools | {"contact"}:
        admin_service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == service_code))
        connection = (await db.scalars(select(Connection).where(
            Connection.agent_id == agent.id, Connection.service_id == admin_service_id,
        ))).one()
        await set_management_scope(connection.id, "team",
                              commit=False, authorized=True)
        connection.active = False
    galaris = (await db.scalars(select(Connection).join(ServiceModel).where(
        Connection.agent_id == agent.id, ServiceModel.code == "galaris",
    ))).one()
    await set_connection_function_state(galaris.id, "documentation_catalog", "disabled", commit=False)
    await db.commit()
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")

    # Replay the complete set of ordinary connection defaults as on an update.
    for definition in tool_datasets():
        await reconcile_dataset(db, definition)
    assert await reconcile_dataset(db, dataset) == DbAdminDatasetResult()
    await db.refresh(agent)
    assert (agent.first_name, agent.code, agent.job_description) == (
        "Custom assistant", "custom-assistant", "<p>Custom duties</p>",
    )
    assert not await has_galaris_admin_access(agent.id)
    assert not await has_documentation_access(agent.id)
    assert not await has_active_service_function(agent.id, "service", "service_list")
    assert not await has_active_service_function(agent.id, "agent", "agent_options")
    assert skill_code not in await skill_service.get_assigned_codes(agent.id)
    assignment = await db.scalar(select(AgentSkill).where(
        AgentSkill.agent_id == agent.id, AgentSkill.skill_id == skill.id,
    ))
    assert assignment.active is False
    assert agent.profile_id == custom_profile.id and agent.agent_driver == "hermes"
    assert agent.avatar == custom_avatar
    from app.connection.models import ConnectionParam

    scoped_connections = (await db.execute(
        select(ServiceModel.code, Connection.active, ConnectionParam.param_value)
        .join(ServiceModel, ServiceModel.id == Connection.service_id)
        .join(ConnectionParam, ConnectionParam.connection_id == Connection.id)
        .where(Connection.agent_id == agent.id, ServiceModel.code.in_(scoped_tools | {"contact"}),
               ConnectionParam.param_name == "services.management_scope")
    )).all()
    assert {code: (active, scope) for code, active, scope in scoped_connections} == {
        "service": (False, "team"),
        "agent": (False, "team"),
        "skills": (False, "team"),
        "chat": (True, "team"),
        "contact": (True, "team"),
    }

    agent.soft_delete()
    await db.commit()
    assert await reconcile_dataset(db, dataset) == DbAdminDatasetResult()
    assert await db.scalar(select(Agent.id)) is None
    await db.refresh(agent)
    assert agent.deleted_at is not None


@pytest.mark.asyncio
async def test_seed_preserves_existing_galaris_agent(db):
    user = await _admin(db)
    title_id = await db.scalar(select(Title.id).limit(1))
    existing = Agent(code="galaris", first_name="Existing", last_name="Agent",
                     user_id=user.id, title_id=title_id)
    db.add(existing)
    await db.flush()
    assert (await reconcile_dataset(db, default_agent_dataset())).inserted == 1
    proposal = await _proposal(db)
    assert proposal.id != existing.id and proposal.code != existing.code
    await db.refresh(existing)
    assert existing.first_name == "Existing"
    assert not await has_galaris_admin_access(existing.id)
    for definition in tool_datasets():
        await reconcile_dataset(db, definition)
    assert await get_management_scope(existing.id, "service") == "usage"
    assert await has_active_service_function(proposal.id, "service", "service_list")
    assert await get_management_scope(existing.id, "agent") == "usage"
    assert await has_active_service_function(proposal.id, "agent", "agent_options")
    # Documentation access alone must not grant the bundled assistant's skills.
    await initialize_admin_agent_connections(existing.id)
    assert await has_documentation_access(existing.id)
    existing_skills = await skill_service.get_assigned_codes(existing.id)
    proposal_skills = await skill_service.get_assigned_codes(proposal.id)
    for code in GALARIS_SPECIALIST_SKILLS:
        assert code not in existing_skills
        assert code in proposal_skills


@pytest.mark.asyncio
async def test_upgrade_assigns_plugin_skill_to_existing_galaris_and_preserves_revocation(db):
    await _admin(db)
    await reconcile_dataset(db, default_agent_dataset())
    agent = await _proposal(db)
    agent.code = "renamed-assistant"
    code = "galaris-plugin-development"
    skill = await skill_service.get_by_code(code)
    assert skill is not None
    await db.execute(delete(AgentSkill).where(
        AgentSkill.agent_id == agent.id, AgentSkill.skill_id == skill.id,
    ))
    assert code not in await skill_service.get_assigned_codes(agent.id)

    assignments = next(dataset for dataset in skill_datasets() if dataset.key == "app.skill.assignments")
    assert (await reconcile_dataset(db, assignments)).inserted == 1
    assert code in await skill_service.get_assigned_codes(agent.id)

    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    assert await reconcile_dataset(db, assignments) == DbAdminDatasetResult()
    assert code not in await skill_service.get_assigned_codes(agent.id)


@pytest.mark.asyncio
@pytest.mark.parametrize("entrypoint", ["dataset", "user_observer"])
@pytest.mark.parametrize("grant", ["connections", "skills"])
async def test_seed_failure_rolls_back_agent_and_grants_and_can_retry(db, monkeypatch, entrypoint, grant):
    import app.services
    import app.skill

    user = await _admin(db)
    await db.commit()
    module = app.services if grant == "connections" else app.skill
    method = "initialize_admin_agent_connections" if grant == "connections" else "initialize_galaris_agent_skills"
    initialize = getattr(module, method)

    async def fail_after_grant(agent_id):
        await initialize(agent_id)
        raise RuntimeError("Synthetic initialization failure")

    monkeypatch.setattr(module, method, fail_after_grant)
    if entrypoint == "dataset":
        with pytest.raises(RuntimeError, match="Synthetic"):
            async with db.begin_nested():
                await reconcile_dataset(db, default_agent_dataset())
    else:
        await notify_user_access_changed(user.id)
    assert await db.scalar(select(Agent.id)) is None
    assert await db.scalar(select(AgentSkill.id)) is None
    monkeypatch.setattr(module, method, initialize)
    assert (await reconcile_dataset(db, default_agent_dataset())).inserted == 1
    assert await has_documentation_access((await _proposal(db)).id)
    assert set(GALARIS_SPECIALIST_SKILLS) <= set(
        await skill_service.get_assigned_codes((await _proposal(db)).id)
    )


@pytest.mark.asyncio
async def test_concurrent_initialization_proposes_only_one_agent(committed_database):
    async with get_db_session() as session:
        await _admin(session)

    async def seed():
        async with get_db_session() as session:
            return await reconcile_dataset(session, default_agent_dataset())

    results = await asyncio.gather(seed(), seed())
    assert sum(result.inserted for result in results) == 1
    async with get_db_session() as session:
        assert len((await session.scalars(select(Agent))).all()) == 1
        assert await has_documentation_access((await _proposal(session)).id)


@pytest.mark.asyncio
async def test_first_signup_immediately_proposes_manageable_galaris(client, monkeypatch):
    from app.console import provisioning
    from app.console.contracts import ConsoleStatus

    monkeypatch.setattr(provisioning.embedded_executor_manager, "request",
                        AsyncMock(return_value={"ssh_host_key": "ssh-ed25519 synthetic-host-key"}))
    transport = AsyncMock()
    transport.status.return_value = ConsoleStatus(
        reachable=True, authenticated=True, host_key_verified=True,
        home_writable=True, sftp_available=True,
    )
    monkeypatch.setattr(provisioning, "SshExecutionTransport", lambda config: transport)
    credentials = {"email": "onboarding@example.com", "password": "synthetic-password-123"}
    response = await client.post("/api/auth/register", json=credentials)
    assert response.status_code == 201
    login = await client.post("/api/auth/login-json", json=credentials)
    headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
    agents = await client.get("/api/agents", headers=headers)
    assert agents.status_code == 200
    records = agents.json()
    assert len(records) == 1
    agent = records[0]
    assert agent["first_name"] == "Galaris"
    assert agent["agent_driver"] == "internal" and agent["profile_id"] is None
    assert agent["has_avatar"] is True
    avatar = await client.get(f"/api/agents/{agent['id']}/avatar", headers=headers)
    assert avatar.status_code == 200
    assert avatar.headers["content-type"] == "image/jpeg"
    from app.agent.avatars import validate_avatar

    validate_avatar(avatar.content)
    async with get_db_session() as db:
        assert await db.scalar(select(Param.value).where(Param.name == Params.GALARIS_AGENT_ID)) == str(agent["id"])
    connections = await client.get(
        "/api/connections", headers=headers, params={"agent_id": agent["id"]},
    )
    assert connections.status_code == 200, connections.text
    async with get_db_session() as db:
        service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "agent"))
    assert next(row for row in connections.json() if row["service_id"] == service_id)["active"] is True
    authorizations = await client.get(
        "/api/skills/authorizations", headers=headers, params={"agent_id": agent["id"]},
    )
    assert authorizations.status_code == 200, authorizations.text
    for code in GALARIS_SPECIALIST_SKILLS:
        skill = next(row for row in authorizations.json()["authorizations"] if row["code"] == code)
        assert skill["agent_state"] == "enabled" and skill["effective"] is True
        assert skill["global_state"] == "disabled"
    changed = await client.put(f"/api/agents/{agent['id']}", headers=headers,
                               json={"first_name": "My assistant"})
    assert changed.status_code == 200, changed.text
    deleted = await client.delete(f"/api/agents/{agent['id']}", headers=headers)
    assert deleted.status_code == 204
    # User changes notify the same observer that handles first registration.
    updated = await client.put("/api/auth/me", headers=headers, json={"display_name": "New name"})
    assert updated.status_code == 200
    assert (await client.get("/api/agents", headers=headers)).json() == []
