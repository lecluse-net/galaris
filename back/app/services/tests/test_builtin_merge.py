"""Qualify retirement on populated PostgreSQL connections and live tool policies."""

from datetime import datetime, timedelta, timezone
import json
from pathlib import Path

import pytest
from sqlalchemy import delete, select, text

from app.agent.models import Agent, Title
from app.connection import Connection, ConnectionFunctionState, ConnectionParam, ServiceFunctionState, facade as connections
from app.services.authorization_models import ActionAuthorization
from app.services.builtin_merge import FAMILY_MERGES, merge_builtin_services, rename_chat_tools
from app.services.contracts import CHAT_CHANNEL_PARAM, VOICE_AUTO_ANSWER_PARAM
from app.services.facade import administration_scope
from app.services.mandatory_services import sync_integrated_service_connections, sync_mandatory_services
from app.services.models import Service
from core.database import NativePostgresError, run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel


async def _legacy(db, *, user_id=None):
    title = Title(label="Synthetic migration", gender="X")
    admin = Service(code="platform_admin", label="Synthetic administration")
    voice = Service(code="voice", label="Synthetic voice")
    db.add_all([title, admin, voice])
    await db.flush()
    agents = [Agent(title_id=title.id, code=f"synthetic-merge-{index}", first_name="Synthetic", last_name="Owner")
              for index in range(2)]
    if user_id is not None:
        for agent in agents:
            agent.user_id = user_id
    db.add_all(agents)
    await db.flush()
    await sync_integrated_service_connections()
    rows = [Connection(service_id=service.id, agent_id=agent.id, active=index == 0)
            for service in (admin, voice) for index, agent in enumerate(agents)]
    db.add_all(rows)
    await db.flush()
    return agents, rows


async def _completed_action(db, origin, name):
    owner = UserModel(email=f"{name}@example.test", hashed_password="synthetic")
    db.add(owner)
    await db.flush()
    result = ActionAuthorization(operation_key=f"synthetic-{name}", agent_id=origin.agent_id,
        approver_user_id=owner.id, service_id=origin.service_id, connection_id=origin.id, source="mcp",
        capability_kind="tool", capability_name=name, runtime="internal", context_key="principal:synthetic",
        fingerprint="synthetic", configuration_fingerprint="synthetic", mode="ask", policy_source="tool",
        status="completed", policy_version=1, preview="Synthetic action",
        expires_at=datetime.now(timezone.utc) + timedelta(minutes=1))
    db.add(result)
    await db.flush()
    return result


async def _native_service_reconciler(key):
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    result = await run_postgres_command(binary, "dbadmin-run-native-data", {"key": key}, timeout=30)
    assert json.loads(result.splitlines()[-1])["kind"] == "reconciler"


async def _move_policies_with_dbadmin():
    await _native_service_reconciler("app.services.galaris_function_policies")


async def _native_builtin_fixture(db):
    owner = UserModel(email="synthetic-builtin-owner@example.test", hashed_password="synthetic")
    db.add(owner)
    await db.flush()
    return await _legacy(db, user_id=owner.id)


@pytest.mark.asyncio
async def test_chat_merge_keeps_transport_and_voice_independent(db):
    from app.messenger import internal_connection
    from app.services.mcp_loader import list_enabled_native_mcp_definitions
    from app.voice.facade import voice_auto_answer_agents

    title = Title(label="Synthetic Chat", gender="X")
    legacy = Service(code="conversation", label="Conversation", can_disable=False)
    db.add_all([title, legacy])
    await db.flush()
    agent = Agent(title_id=title.id, code="chat-merge", first_name="Synthetic", last_name="Agent")
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    chat = await db.scalar(select(Service).where(Service.code == "chat"))
    target = await db.scalar(select(Connection).where(Connection.service_id == chat.id, Connection.agent_id == agent.id))
    target.active = False
    origin = Connection(service_id=legacy.id, agent_id=agent.id, active=True)
    db.add(origin)
    await db.flush()
    db.add_all([
        ConnectionParam(connection_id=origin.id, param_name=VOICE_AUTO_ANSWER_PARAM, param_value="true"),
        ConnectionFunctionState(connection_id=origin.id, function_name="voice_call_stop", state="ask", enabled=False),
        ConnectionFunctionState(connection_id=origin.id, function_name="conversation_choice_resolve", state="ask", enabled=False),
        ServiceFunctionState(service_id=legacy.id, function_name="conversation_round_get", state="disabled", enabled=False),
        ConnectionParam(connection_id=target.id, param_name="services.management_scope", param_value="none"),
    ])
    action = await _completed_action(db, origin, "voice_call_stop")
    for _ in range(2):
        await sync_mandatory_services()

    assert await db.scalar(select(Service.id).where(Service.code == "conversation")) is None
    assert target.active and not (await internal_connection(target.id)).active
    assert agent.id in await voice_auto_answer_agents()
    assert (await connections.resolve_function(target, "voice_call_stop"))["effective_state"] == "ask"
    assert (await connections.resolve_function(target, "chat_choice_resolve"))["effective_state"] == "ask"
    assert (await connections.resolve_function(target, "chat_round_get"))["effective_state"] == "disabled"
    assert await connections.get_management_scope(agent.id, connection_id=target.id) == "none"
    await db.refresh(action)
    assert (action.service_id, action.connection_id, action.status) == (chat.id, target.id, "completed")
    names = {item.name for item in await list_enabled_native_mcp_definitions(agent.id, runtime="internal", conversation_only=True)}
    assert "voice_call_stop" in names and "messenger_list_rooms" not in names

    await connections.set_params_bulk(target.id, {CHAT_CHANNEL_PARAM: "true"}, commit=False)
    assert (await internal_connection(target.id)).active


@pytest.mark.asyncio
async def test_chat_tool_rename_keeps_global_and_local_policies(db):
    agents, _ = await _legacy(db)
    chat_id = await db.scalar(select(Service.id).where(Service.code == "chat"))
    target = await db.scalar(select(Connection).where(Connection.service_id == chat_id, Connection.agent_id == agents[0].id))
    db.add_all([
        ServiceFunctionState(service_id=chat_id, function_name="conversation_round_get", enabled=False),
        ServiceFunctionState(service_id=chat_id, function_name="repository_show", state="disabled", enabled=False),
        ConnectionFunctionState(connection_id=target.id, function_name="conversation_choice_resolve", state="ask", enabled=False),
        ConnectionFunctionState(connection_id=target.id, function_name="chat_choice_resolve", state="ask", enabled=False),
        ConnectionFunctionState(connection_id=target.id, function_name="repository_show", state="enabled", enabled=True),
        ServiceFunctionState(service_id=chat_id, function_name="conversation_round_get", capability_kind="resource", enabled=True),
    ])
    history = await _completed_action(db, target, "conversation_choice_resolve")
    pending = await _completed_action(db, target, "conversation_round_get")
    pending.status = "approved"
    repository_pending = await _completed_action(db, target, "repository_show")
    repository_pending.status = "pending"
    await db.flush()

    for _ in range(2):
        await rename_chat_tools(db)

    assert (await connections.resolve_function(target, "chat_round_get"))["effective_state"] == "disabled"
    assert (await connections.resolve_function(target, "chat_choice_resolve"))["effective_state"] == "ask"
    assert (await connections.resolve_function(target, "chat_repository_show"))["effective_state"] == "enabled"
    assert set((await db.execute(select(ServiceFunctionState.capability_kind, ServiceFunctionState.function_name)
        .where(ServiceFunctionState.service_id == chat_id))).all()) == {
            ("tool", "chat_round_get"), ("resource", "conversation_round_get"), ("tool", "chat_repository_show"),
        }
    assert set(await db.scalars(select(ConnectionFunctionState.function_name).where(
        ConnectionFunctionState.connection_id == target.id,
    ))) == {"chat_choice_resolve", "chat_repository_show"}
    assert (history.status, history.capability_name) == ("completed", "conversation_choice_resolve")
    assert (pending.status, pending.capability_name) == ("invalidated", "conversation_round_get")
    assert (repository_pending.status, repository_pending.capability_name) == ("invalidated", "repository_show")


@pytest.mark.asyncio
@pytest.mark.parametrize(("code", "old", "new"), [
    ("service", "service_admin_connection_list", "service_connection_list"),
    ("process", "conversation_process_start", "process_start_conversation"),
    ("task", "conversation_task_submit", "task_run"),
    ("task", "task_work_update", "task_update"),
])
async def test_domain_tool_rename_preserves_policies_and_invalidates_pending_approval(db, code, old, new):
    agents, _ = await _legacy(db)
    service_id = await db.scalar(select(Service.id).where(Service.code == code))
    connection = await db.scalar(select(Connection).where(
        Connection.service_id == service_id, Connection.agent_id == agents[0].id))
    db.add_all([
        ServiceFunctionState(service_id=service_id, function_name=old, state="disabled", enabled=False),
        ConnectionFunctionState(connection_id=connection.id, function_name=old, state="ask", enabled=False),
    ])
    pending = await _completed_action(db, connection, old)
    pending.status = "pending"
    await db.flush()
    for _ in range(2):
        await sync_mandatory_services()
    assert list(await db.scalars(select(ServiceFunctionState.function_name).where(
        ServiceFunctionState.service_id == service_id))) == [new]
    assert (await connections.resolve_function(connection, new))["effective_state"] == "ask"
    assert (pending.status, pending.capability_name) == ("invalidated", old)


@pytest.mark.asyncio
async def test_task_run_merge_intersects_permissions_and_respects_new_grants(db):
    from core.params import Param, Params

    agents, _ = await _legacy(db)
    service_id = await db.scalar(select(Service.id).where(Service.code == "task"))
    first, second = (await db.scalars(select(Connection).where(
        Connection.service_id == service_id, Connection.agent_id.in_([agent.id for agent in agents]),
    ).order_by(Connection.agent_id))).all()
    marker = await db.get(Param, Params.TASK_RUN_POLICIES_MERGED)
    marker.value = None
    db.add_all([
        ConnectionFunctionState(connection_id=first.id, function_name="task_run", state="enabled", enabled=True),
        ConnectionFunctionState(connection_id=second.id, function_name="task_submit", state="disabled", enabled=False),
    ])
    old = await _completed_action(db, first, "task_run")
    old.status = "approved"
    await db.flush()

    await sync_mandatory_services()
    assert (await connections.resolve_function(first, "task_run"))["effective_state"] == "ask"
    assert (await connections.resolve_function(second, "task_run"))["effective_state"] == "disabled"
    assert old.status == "invalidated"
    assert marker.value == "true"
    await connections.set_connection_function_state(first.id, "task_run", "enabled", commit=False)
    await sync_mandatory_services()
    assert (await connections.resolve_function(first, "task_run"))["effective_state"] == "enabled"
    assert (await connections.resolve_function(second, "task_run"))["effective_state"] == "disabled"


@pytest.mark.asyncio
async def test_task_tool_merge_retains_stricter_effective_policies_on_replay(db):
    agents, _ = await _legacy(db)
    service_id = await db.scalar(select(Service.id).where(Service.code == "task"))
    first, second = (await db.scalars(select(Connection).where(
        Connection.service_id == service_id, Connection.agent_id.in_([agent.id for agent in agents]),
    ).order_by(Connection.agent_id))).all()
    db.add_all([
        ServiceFunctionState(service_id=service_id, function_name="task_status", state="disabled", enabled=False),
        ServiceFunctionState(service_id=service_id, function_name="task_retry", state="ask", enabled=False),
        ServiceFunctionState(service_id=service_id, function_name="task_stop", state="enabled", enabled=True),
        ServiceFunctionState(service_id=service_id, function_name="task_stop_conversation", state="ask", enabled=False),
        ConnectionFunctionState(connection_id=first.id, function_name="task_get", state="enabled", enabled=True),
        ConnectionFunctionState(connection_id=first.id, function_name="task_resume", state="disabled", enabled=False),
        ConnectionFunctionState(connection_id=second.id, function_name="task_get", state="ask", enabled=False),
        ConnectionFunctionState(connection_id=second.id, function_name="task_status", state="enabled", enabled=True),
        ConnectionFunctionState(connection_id=second.id, function_name="task_stop_conversation", state="enabled", enabled=True),
    ])
    old_stop = await _completed_action(db, first, "task_stop")
    old_stop.status = "approved"
    await db.flush()

    for _ in range(2):
        await sync_mandatory_services()
        assert (await connections.resolve_function(first, "task_get"))["effective_state"] == "disabled"
        assert (await connections.resolve_function(second, "task_get"))["effective_state"] == "ask"
        assert (await connections.resolve_function(first, "task_cancel"))["effective_state"] == "ask"
        assert (await connections.resolve_function(second, "task_cancel"))["effective_state"] == "enabled"
        assert (await connections.resolve_function(first, "task_resume"))["effective_state"] == "disabled"
        assert (await connections.resolve_function(second, "task_resume"))["effective_state"] == "ask"
    assert set(await db.scalars(select(ServiceFunctionState.function_name).where(
        ServiceFunctionState.service_id == service_id,
    ))) == {"task_get", "task_cancel", "task_resume"}
    assert (old_stop.status, old_stop.capability_name) == ("invalidated", "task_stop")


@pytest.mark.asyncio
async def test_chat_tool_rename_rejects_conflicting_policies(db):
    chat_id = await db.scalar(select(Service.id).where(Service.code == "chat"))
    db.add_all([
        ServiceFunctionState(service_id=chat_id, function_name="conversation_round_get", state="disabled", enabled=False),
        ServiceFunctionState(service_id=chat_id, function_name="chat_round_get", state="enabled", enabled=True),
    ])
    await db.flush()
    with pytest.raises(ValueError, match="Conflicting .* policies"):
        async with db.begin_nested():
            await rename_chat_tools(db)
    assert set((await db.execute(select(ServiceFunctionState.function_name, ServiceFunctionState.state)
        .where(ServiceFunctionState.service_id == chat_id))).all()) == {
            ("conversation_round_get", "disabled"), ("chat_round_get", "enabled"),
        }


@pytest.mark.asyncio
async def test_merge_preserves_scope_and_exact_effective_policy(dbadmin_db):
    db = dbadmin_db
    agents, (old_admin, _, old_voice, _) = await _native_builtin_fixture(db)
    targets = dict((await db.execute(select(Service.code, Connection).join(Connection).where(
        Service.code.in_(("service", "chat", "galaris")), Connection.agent_id == agents[0].id,
    ))).all())
    scope_conflict = ConnectionParam(connection_id=targets["service"].id,
        param_name="services.management_scope", param_value="team")
    auto_answer = ConnectionParam(connection_id=targets["chat"].id,
        param_name=VOICE_AUTO_ANSWER_PARAM, param_value="false")
    db.add_all([
        ConnectionParam(connection_id=old_admin.id, param_name="services.management_scope", param_value="all"),
        ConnectionFunctionState(connection_id=old_voice.id, function_name="voice_call_stop", state="ask", enabled=False),
        ConnectionFunctionState(connection_id=old_admin.id, function_name="llm_call", state="disabled", enabled=False),
        scope_conflict,
        auto_answer,
    ])
    history = await _completed_action(db, old_voice, "voice_call_stop")
    history.status = "approved"
    history.expires_at = None
    history.encrypted_receipt = "synthetic-opaque-voice-receipt"
    key = "app.services.merge_builtin_services"

    async def blocked(reason):
        state = (history.service_id, history.connection_id, history.status)
        await db.commit()
        with pytest.raises(NativePostgresError, match=reason):
            await _native_service_reconciler(key)
        await db.refresh(history)
        assert (history.service_id, history.connection_id, history.status) == state
        assert set(await db.scalars(select(Service.code).where(Service.code.in_(("platform_admin", "voice"))))) == {
            "platform_admin", "voice",
        }
        assert await db.scalar(select(ConnectionParam.param_value).where(
            ConnectionParam.connection_id == old_admin.id,
            ConnectionParam.param_name == "services.management_scope")) == "all"
        assert await db.scalar(select(ConnectionParam.id).where(
            ConnectionParam.connection_id == targets["galaris"].id,
            ConnectionParam.param_name == "services.management_scope")) is None

    await blocked("Voice: conflicting auto-answer")
    await db.delete(auto_answer)
    await blocked("voice: an action authorization is still in progress")
    history.status = "completed"
    await blocked("Conflicting Galaris and Services management scopes")
    scope_conflict.param_value = "all"
    targets["service"].active = False
    await blocked("Conflicting Galaris and Services activation")
    targets["service"].active = True
    await db.commit()
    await _native_service_reconciler(key)
    await _native_service_reconciler("app.services.rename_chat_tools")

    await db.refresh(history)
    assert (history.service_id, history.connection_id) == (targets["chat"].service_id, targets["chat"].id)
    assert history.status == "completed" and history.encrypted_receipt == "synthetic-opaque-voice-receipt"
    remaining = await db.scalars(select(Service.id).where(Service.code.in_(("platform_admin", "voice"))))
    assert not remaining.all()
    assert (await administration_scope(agents[0].id, "service")).is_global
    assert (await administration_scope(agents[1].id, "service")).level == "usage"
    assert (await administration_scope(agents[0].id, "galaris")).level == "usage"
    from app.voice.facade import voice_auto_answer_agents

    assert await voice_auto_answer_agents() == {agents[0].id}
    for code, name, expected in (
        ("galaris", "documentation_catalog", "enabled"), ("galaris", "llm_call", "disabled"),
        ("chat", "voice_turn_get", "ask"), ("chat", "chat_round_get", "ask"),
        ("chat", "voice_call_stop", "ask"), ("chat", "voice_call_list", "enabled"),
        ("chat", "voice_call_start", "ask"),
    ):
        tool = await db.scalar(select(Service).where(Service.code == code))
        for index, agent in enumerate(agents):
            target = await db.scalar(select(Connection).where(Connection.service_id == tool.id, Connection.agent_id == agent.id))
            state = expected if index == 0 else "disabled"
            assert (await connections.resolve_function(target, name))["effective_state"] == state
            assert (name in (await connections.get_disabled_function_names_many([target]))[target.id]) is (state == "disabled")

    async def snapshot():
        return (await db.execute(text("""
            SELECT 'parameter', p.id::text, p.xmin::text FROM connection_params p
              JOIN connections c ON c.id=p.connection_id WHERE c.agent_id=:agent
            UNION ALL
            SELECT 'policy', p.id::text, p.xmin::text FROM connection_function_state p
              JOIN connections c ON c.id=p.connection_id WHERE c.agent_id=:agent
            UNION ALL
            SELECT 'authorization', a.id::text, a.xmin::text FROM service_action_authorizations a
              WHERE agent_id=:agent ORDER BY 1,2
        """), {"agent": agents[0].id})).all()

    before_replay = await snapshot()
    await db.commit()
    await _native_service_reconciler(key)
    await _native_service_reconciler("app.services.rename_chat_tools")
    assert await snapshot() == before_replay


@pytest.mark.asyncio
async def test_migration_retains_policies_for_a_soft_deleted_agent(dbadmin_db):
    db = dbadmin_db
    agents, (_, old_admin, _, _) = await _native_builtin_fixture(db)
    archived = agents[1]
    galaris = await db.scalar(select(Service.id).where(Service.code == "galaris"))
    await db.execute(delete(Connection).where(Connection.service_id == galaris, Connection.agent_id == archived.id))
    archived.soft_delete()
    db.add(ConnectionFunctionState(connection_id=old_admin.id, function_name="llm_call", state="disabled", enabled=False))
    await db.commit()
    await _native_service_reconciler("app.services.merge_builtin_services")

    connection = await db.scalar(select(Connection).where(Connection.service_id == galaris, Connection.agent_id == archived.id))
    assert connection is not None and not connection.active
    assert (await connections.resolve_function(connection, "llm_call"))["connection_state"] == "disabled"


@pytest.mark.asyncio
async def test_merge_refuses_to_erase_an_unmapped_connection_setting(db):
    _, (_, _, voice, _) = await _legacy(db)
    db.add(ConnectionParam(connection_id=voice.id, param_name="synthetic", param_value="keep"))
    await db.flush()
    with pytest.raises(ValueError, match="connection parameter requires"):
        async with db.begin_nested():
            await merge_builtin_services(db)
    assert await db.scalar(select(Service.id).where(Service.code == "voice")) is not None
    assert await db.scalar(select(ConnectionParam.param_value).where(ConnectionParam.connection_id == voice.id)) == "keep"


def test_compiled_family_defaults_match_the_services_they_activate():
    from app.services.mcp_loader import mcp_tools_by_service_code

    snapshot = json.loads((Path(__file__).parents[1] / "media_retirement_catalog.json").read_text())
    catalogue = mcp_tools_by_service_code()
    assert {
        old: (destination, tuple(names))
        for destination, family in snapshot.items() for old, names in family["sources"].items()
    } == FAMILY_MERGES
    for destination, family in snapshot.items():
        assert family["current"] == {tool.name: tool.default_state for tool in catalogue[destination]}
        assert {**family["current"], **family["older"]} == {
            tool.name: {"audio_transcribe": "ask", "image_read": "ask"}.get(tool.name, tool.approval)
            for tool in catalogue[destination]
        }


@pytest.mark.asyncio
async def test_catalogue_merge_preserves_independent_media_and_search_access(dbadmin_db):
    db = dbadmin_db
    title = Title(label="Synthetic media retirement", gender="X")
    owner = UserModel(email="synthetic-media-retirement@example.test", hashed_password="synthetic")
    db.add_all([title, owner])
    await db.flush()
    agents = [Agent(title_id=title.id, user_id=owner.id, code=f"synthetic-media-retirement-{i}",
        first_name="Synthetic", last_name="Media") for i in range(2)]
    db.add_all(agents)
    await db.flush()
    for agent in agents:
        await sync_integrated_service_connections(agent.id)
    destinations = {row.code: row.id for row in await db.scalars(select(Service).where(
        Service.code.in_(("multimedia", "browser")),
    ))}
    for code, state in (("audio", True), ("image", False), ("search", True)):
        service = Service(code=code, label=code)
        db.add(service)
        await db.flush()
        db.add_all(Connection(service_id=service.id, agent_id=agent.id, active=active)
                   for agent, active in zip(agents, (state, not state), strict=True))
        if code == "audio":
            db.add(ServiceFunctionState(service_id=service.id, function_name="audio_transcribe", state="enabled", enabled=True))
        if code == "search":
            await db.flush()
            origin = await db.scalar(select(Connection).where(Connection.service_id == service.id,
                                                               Connection.agent_id == agents[0].id))
            history = await _completed_action(db, origin, "search_web")
            source_link = (origin.service_id, origin.agent_id)
            history.status = "approved"
            history.expires_at = None
            history.encrypted_receipt = "synthetic-preserved-search-receipt"
    for code in ("multimedia", "browser"):
        target = await db.scalar(select(Connection).where(Connection.service_id == destinations[code],
                                                          Connection.agent_id == agents[0].id))
        target.active = False
    await db.flush()
    # This relation is absent from the ORM. Its non-ID composite FK would silently cascade.
    await db.execute(text('''CREATE TABLE "synthetic retirement receipts" (
        service integer, agent integer, slot integer,
        FOREIGN KEY (service, agent, slot) REFERENCES connections (service_id, agent_id, singleton_key) ON DELETE CASCADE
    )'''))
    await db.execute(text('''INSERT INTO "synthetic retirement receipts" VALUES
        (:source, :agent, 0), (:destination, :agent, 0)'''),
        {"source": source_link[0], "agent": source_link[1], "destination": destinations["browser"]})
    history_identity = (history.service_id, history.connection_id)
    await db.commit()
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None

    async def converge():
        receipt = await run_postgres_command(binary, "dbadmin-run-native-data",
            {"key": "app.services.merge_media_and_search"}, timeout=30)
        assert json.loads(receipt)["kind"] == "reconciler"

    async def snapshot_versions():
        return (await db.execute(text("""
            SELECT 'account', c.id::text, c.xmin::text FROM connections c
            JOIN services s ON s.id = c.service_id WHERE s.code IN ('audio','image','search','multimedia','browser')
            UNION ALL
            SELECT 'local', p.id::text, p.xmin::text FROM connection_function_state p
            JOIN connections c ON c.id = p.connection_id JOIN services s ON s.id = c.service_id
            WHERE s.code IN ('audio','image','search','multimedia','browser')
            UNION ALL
            SELECT 'global', p.id::text, p.xmin::text FROM service_function_state p
            JOIN services s ON s.id = p.service_id WHERE s.code IN ('audio','image','search','multimedia','browser')
            UNION ALL
            SELECT 'history', id::text, xmin::text FROM service_action_authorizations WHERE id = :history
            ORDER BY 1, 2
        """), {"history": history.id})).all()

    before_attempt = await snapshot_versions()
    await db.commit()
    with pytest.raises(NativePostgresError, match="still references the retired Service"):
        await converge()
    assert await snapshot_versions() == before_attempt
    assert await db.scalar(text('SELECT count(*) FROM "synthetic retirement receipts"')) == 2
    await db.execute(text('DELETE FROM "synthetic retirement receipts" WHERE service = :source'), {"source": source_link[0]})
    await db.commit()
    with pytest.raises(NativePostgresError, match="search_web: an action authorization is still in progress"):
        await converge()
    assert await snapshot_versions() == before_attempt
    await db.refresh(history)
    assert (history.service_id, history.connection_id) == history_identity and history.status == "approved"
    assert set(await db.scalars(select(Service.code).where(Service.code.in_(("audio", "image", "search"))))) == {
        "audio", "image", "search",
    }
    history.status = "completed"
    await db.commit()
    await converge()
    assert await db.scalar(text('SELECT service FROM "synthetic retirement receipts"')) == destinations["browser"]

    assert not (await db.scalars(select(Service.id).where(Service.code.in_(("audio", "image", "search"))))).all()
    await db.refresh(history)
    assert history.status == "completed" and history.service_id == destinations["browser"]
    assert history.encrypted_receipt == "synthetic-preserved-search-receipt"
    assert (await db.get(Connection, history.connection_id)).service_id == destinations["browser"]
    for code, name, expected in (
        ("multimedia", "audio_transcribe", ["enabled", "disabled"]),
        ("multimedia", "image_read", ["disabled", "ask"]),
        ("multimedia", "audio_read", ["disabled", "enabled"]),
        ("browser", "search_web", ["ask", "disabled"]),
        ("browser", "browser_open", ["disabled", "ask"]),
    ):
        for agent, state in zip(agents, expected, strict=True):
            target = await db.scalar(select(Connection).where(Connection.service_id == destinations[code],
                                                              Connection.agent_id == agent.id))
            assert target.active
            assert (await connections.resolve_function(target, name))["effective_state"] == state

    before_replay = await snapshot_versions()
    await db.commit()
    await converge()
    assert await snapshot_versions() == before_replay
    new_agent = Agent(title_id=title.id, user_id=owner.id, code="post-merge", first_name="Synthetic", last_name="Newcomer")
    db.add(new_agent)
    await db.flush()
    await sync_integrated_service_connections(new_agent.id)
    target = await db.scalar(select(Connection).where(Connection.service_id == destinations["multimedia"],
                                                     Connection.agent_id == new_agent.id))
    assert (await connections.resolve_function(target, "audio_transcribe"))["effective_state"] == "enabled"


@pytest.mark.asyncio
async def test_split_transfers_function_overrides_without_changing_other_functions(dbadmin_db):
    db = dbadmin_db
    legacy = Service(code="conversation", label="Conversation", can_disable=False)
    title = Title(label="Synthetic policy transfer", gender="X")
    owner = UserModel(email="policy-transfer-owner@example.test", hashed_password="synthetic")
    db.add_all([legacy, title, owner])
    await db.flush()
    agents = [Agent(title_id=title.id, user_id=owner.id, code=f"synthetic-transferred-policy-{index}",
        first_name="Synthetic", last_name="Agent") for index in range(3)]
    archived = agents[-1]
    archived.soft_delete()
    db.add_all(agents)
    await db.flush()
    for agent in agents[:2]:
        await sync_integrated_service_connections(agent.id)
    archived_origin = Connection(service_id=legacy.id, agent_id=archived.id, active=False)
    db.add_all([Connection(service_id=legacy.id, agent_id=agents[0].id, active=True), archived_origin])
    await db.flush()
    services = {row.code: row.id for row in await db.scalars(select(Service))}
    targets = [("galaris", "agent", "team_members"), ("galaris", "contact", "contact_update"),
               ("galaris", "document", "document_analysis_get"), ("galaris", "task", "task_run"),
               ("conversation", "process", "process_pending"),
               ("conversation", "task", "task_list"), ("conversation", "document", "document_show")]
    sources = []
    for source, _, name in targets:
        origin = await db.scalar(select(Connection).where(Connection.service_id == services[source],
                                                          Connection.agent_id == agents[0].id))
        rule = ConnectionFunctionState(connection_id=origin.id, function_name=name, state="disabled", enabled=False)
        sources.append(rule)
        db.add(rule)
        if name == "task_list":
            history = await _completed_action(db, origin, name)
    old_history = await _completed_action(db, archived_origin, "conversation_task_status")
    old_history.status = "pending"
    old_history.expires_at = datetime.now(timezone.utc) - timedelta(minutes=5)
    old_history.encrypted_receipt = "synthetic-opaque-receipt"
    db.add(ConnectionFunctionState(connection_id=archived_origin.id, function_name="process_pending",
        state="ask", enabled=False))
    db.add(ServiceFunctionState(service_id=services["galaris"], function_name="services_list",
        state="disabled", enabled=False))
    resource = ServiceFunctionState(service_id=services["galaris"], function_name="services_list",
        state="ask", enabled=False, capability_kind="resource")
    conflict = ServiceFunctionState(service_id=services["service"], function_name="services_list",
        state="enabled", enabled=True)
    db.add_all([resource, conflict])
    await db.flush()
    source_ids = [rule.id for rule in sources]
    history_origin = (history.service_id, history.connection_id)
    await db.commit()

    with pytest.raises(NativePostgresError, match="Conflicting service_id function policies"):
        await _move_policies_with_dbadmin()
    assert set(await db.scalars(select(ConnectionFunctionState.id).where(
        ConnectionFunctionState.id.in_(source_ids)))) == set(source_ids)
    await db.refresh(conflict)
    assert conflict.state == "enabled"
    conflict.state = "disabled"
    conflict.enabled = False
    for state, expiry in (("pending", None), ("approved", None), ("executing", old_history.expires_at)):
        history.status = state
        history.expires_at = expiry
        await db.commit()
        with pytest.raises(NativePostgresError, match="task_list: an action authorization is still in progress"):
            await _move_policies_with_dbadmin()
        await db.refresh(history)
        assert (history.service_id, history.connection_id) == history_origin
        assert history.status == state
        assert set(await db.scalars(select(ConnectionFunctionState.id).where(
            ConnectionFunctionState.id.in_(source_ids)))) == set(source_ids)

    history.status = "completed"
    await db.commit()
    await _move_policies_with_dbadmin()
    await db.refresh(history)
    assert history.status == "completed" and history.service_id == services["task"]
    await db.refresh(old_history)
    assert old_history.service_id == services["task"]
    assert old_history.status == "pending" and old_history.encrypted_receipt == "synthetic-opaque-receipt"
    assert old_history.expires_at < datetime.now(timezone.utc)
    history_account = await db.get(Connection, old_history.connection_id)
    assert history_account.agent_id == archived.id and not history_account.active
    archived_destination = await db.scalar(select(Connection).where(
        Connection.service_id == services["process"], Connection.agent_id == archived.id))
    assert not archived_destination.active
    assert (await connections.resolve_function(archived_destination, "process_pending"))["connection_state"] == "ask"
    await db.refresh(resource)
    assert resource.service_id == services["galaris"] and resource.state == "ask"
    await db.refresh(conflict)
    assert conflict.service_id == services["service"] and conflict.state == "disabled"

    for _, code, name in targets:
        for agent, expected in zip(agents[:2], ("disabled", "default"), strict=True):
            connection = await db.scalar(select(Connection).where(Connection.agent_id == agent.id,
                                                                  Connection.service_id == services[code]))
            assert connection.active
            assert (await connections.resolve_function(connection, name))["connection_state"] == expected

    async def versions():
        return (await db.execute(text("""
            SELECT id::text, xmin::text FROM service_action_authorizations WHERE id IN (:current, :historical)
            UNION ALL SELECT id::text, xmin::text FROM connections WHERE agent_id = :agent
            UNION ALL SELECT id::text, xmin::text FROM service_function_state WHERE id = :destination
            ORDER BY 1, 2"""), {"current": history.id, "historical": old_history.id, "agent": archived.id,
            "destination": conflict.id})).all()

    before_replay = await versions()
    await db.commit()
    await _move_policies_with_dbadmin()
    assert await versions() == before_replay
