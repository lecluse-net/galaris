"""Hermes DbAdmin secures legacy environment maps without changing valid ciphertext."""

import json
from types import SimpleNamespace

import pytest
from sqlalchemy import text

from app.agent.models import Agent, Title
from bridge.hermes.dbadmin import register_dbadmin
from bridge.hermes.models import HermesAgentConfig
from bridge.hermes.session_binding import _scope_hash, get_or_create_session_id
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_reconcilers
from core.params.dbadmin import register_dbadmin as register_params
from core.user import UserModel
from core.util import decrypt_mapping_values, get_encryption_service


def _registry():
    registry = DbAdminRegistry()
    registry.register_native_datasets("core.authorize")
    register_params(registry)
    registry.register_native_datasets("app.services.builtin")
    register_dbadmin(registry)
    return registry


@pytest.mark.asyncio
async def test_dbadmin_reconciles_hermes_environment_atomically_and_leaves_existing_ciphertext(dbadmin_db):
    db = dbadmin_db
    title = Title(label="Synthetic Hermes DbAdmin", gender="X")
    owner = UserModel(email="synthetic-hermes-dbadmin@example.test", hashed_password="unused")
    first = Agent(user=owner, title=title, code="synthetic-hermes-first", first_name="One", last_name="Fixture")
    invalid = Agent(user=owner, title=title, code="synthetic-hermes-invalid", first_name="Two", last_name="Fixture")
    db.add_all([first, invalid])
    await db.flush()
    existing = get_encryption_service().encrypt("synthetic-existing-secret")
    first_id, invalid_id = first.id, invalid.id
    db.add(HermesAgentConfig(agent_id=first_id, data_env={
        "RETAIN": existing, "PROTECT": "synthetic-plaintext", "EMPTY": "",
    }))
    await db.execute(text("""
        INSERT INTO public.hermes_agent_configs (agent_id, data_env)
        VALUES (:id, CAST(:contents AS jsonb))
    """), {"id": invalid_id, "contents": json.dumps({"INVALID": ["synthetic-not-diagnostic"]})})
    await db.commit()
    registry = _registry()

    async def evidence():
        return (await db.execute(text("""
            SELECT data_env, xmin::text AS version FROM public.hermes_agent_configs WHERE agent_id = :id
        """), {"id": first_id})).one()

    before = await evidence()
    issues = await run_reconcilers(registry)
    assert len(issues) == 1 and issues[0].fatal
    assert issues[0].object_name == "bridge.hermes.data_env_encryption"
    assert "unsupported Hermes environment value type" in issues[0].message
    assert "synthetic-not-diagnostic" not in issues[0].message
    assert await evidence() == before

    await db.execute(text("DELETE FROM public.hermes_agent_configs WHERE agent_id = :id"), {"id": invalid_id})
    await db.commit()
    assert not await run_reconcilers(registry)
    after = await evidence()
    assert after.data_env["RETAIN"] == existing
    assert after.data_env["PROTECT"] != "synthetic-plaintext"
    assert decrypt_mapping_values(after.data_env) == {
        "RETAIN": "synthetic-existing-secret", "PROTECT": "synthetic-plaintext", "EMPTY": "",
    }
    assert not await run_reconcilers(registry)
    assert await evidence() == after


@pytest.mark.asyncio
async def test_dbadmin_restores_only_proven_hermes_scopes_without_merging_transcripts(dbadmin_db):
    db = dbadmin_db
    title = Title(label="Synthetic Hermes routes", gender="X")
    owner = UserModel(email="synthetic-hermes-routes@example.test", hashed_password="unused")
    agent_a = Agent(user=owner, title=title, code="synthetic-routing-a", first_name="One", last_name="Fixture")
    agent_b = Agent(user=owner, title=title, code="synthetic-routing-b", first_name="Two", last_name="Fixture")
    db.add_all([agent_a, agent_b])
    await db.flush()
    a, b = agent_a.id, agent_b.id
    await db.execute(text("UPDATE public.params SET value = 'matrix' WHERE name = 'MESSENGER_DRIVER'"))

    links = []
    for index, agent in enumerate((a, a, b)):
        service = await db.scalar(text("""
            INSERT INTO public.services (code, label, description, connection_schema)
            VALUES (:code, 'Synthetic messenger', '', '{}'::jsonb) RETURNING id
        """), {"code": f"synthetic-route-{index}"})
        connection = await db.scalar(text("""
            INSERT INTO public.connections (service_id, agent_id, active)
            VALUES (:service, :agent, true) RETURNING id
        """), {"service": service, "agent": agent})
        links.append(connection)
    first, second, unrelated = links

    for channel, room in [(" Talk ", "unique"), ("talk", "retained"),
                          ("onebot", "group:493"), ("onebot", "group:candidate")]:
        await db.execute(text("""
            INSERT INTO public.tasks (id, label, ai, cost, agent_id, message_platform, message_group_id,
                                      messenger_connection_id, deleted_at)
            VALUES (gen_random_uuid(), 'Synthetic archived route', false, 0, :agent, :channel, :room,
                    :connection, clock_timestamp())
        """), {"agent": a, "channel": channel, "room": room, "connection": first})
    for index, (connection, room, archived) in enumerate([
        (first, "ambiguous", False), (second, "ambiguous", False),
        (unrelated, "ambiguous", False), (unrelated, "unproven", True),
    ]):
        await db.execute(text("""
            INSERT INTO public.messenger_messages (id, connection_id, platform, room_id, remote_message_id,
                                                    direction, deleted_at)
            VALUES (gen_random_uuid(), :connection, 'matrix', :room, :remote, 'inbound',
                    CASE WHEN :archived THEN clock_timestamp() ELSE NULL END)
        """), {"connection": connection, "room": room, "remote": f"synthetic-route-{index}", "archived": archived})

    async def binding(agent, platform, key, session, *, digest=None):
        return await db.scalar(text("""
            INSERT INTO public.hermes_session_bindings (agent_id, message_platform, conversation_key, scope_hash, session_id)
            VALUES (:agent, :platform, :key, :digest, :session) RETURNING id
        """), {"agent": agent, "platform": platform, "key": key, "digest": digest or _scope_hash(platform, key),
               "session": session})

    proven = await binding(a, "talk", "room:unique", "synthetic-opaque-unique")
    legacy = await binding(a, "onebot", "room:493", "493")
    becomes_derived = await binding(a, "onebot", "room:candidate", "group:candidate")
    alias = await binding(a, "talk", "room:retained", "synthetic-alias")
    canonical = await binding(a, "nextcloud_talk", f"connection:{first}:room:retained", "synthetic-canonical")
    ambiguous = await binding(a, "messenger", "room:ambiguous", "synthetic-ambiguous")
    other_scope = await binding(b, "matrix", "room:ambiguous", "synthetic-other-scope")
    archived = await binding(b, "matrix", "room:unproven", "synthetic-unproven")
    stable = await binding(a, "matrix", "room:distinct-a", "synthetic-shared-tip")
    duplicate = await binding(a, "matrix", "room:distinct-b", "synthetic-shared-tip")
    across_agents = await binding(b, "matrix", "room:distinct-a", "synthetic-shared-tip")
    corrupt = await binding(a, "openai", "conversation:unrelated", "synthetic-unrelated",
        digest=_scope_hash("one_bot", f"connection:{first}:room:group:493"))
    await db.commit()
    registry = _registry()

    async def evidence():
        return {row.id: (row.message_platform, row.conversation_key, row.scope_hash, row.session_id, row.version)
            for row in (await db.execute(text("""
                SELECT id, message_platform, conversation_key, scope_hash, session_id, xmin::text AS version
                FROM public.hermes_session_bindings WHERE agent_id IN (:a, :b)
            """), {"a": a, "b": b})).all()}

    before = await evidence()
    assert any("Conflicting Hermes scope digest" in issue.message for issue in await run_reconcilers(registry))
    assert await evidence() == before
    await db.execute(text("UPDATE public.hermes_session_bindings SET scope_hash = :hash WHERE id = :id"),
        {"hash": _scope_hash("openai", "conversation:unrelated"), "id": corrupt})
    await db.commit()
    before = await evidence()
    assert not await run_reconcilers(registry)
    repaired = await evidence()
    assert alias not in repaired
    assert all(repaired[row] == before[row] for row in (canonical, archived, stable, across_agents, corrupt))
    assert repaired[proven][:4] == ("nextcloud_talk", f"connection:{first}:room:unique",
        _scope_hash("nextcloud_talk", f"connection:{first}:room:unique"), "synthetic-opaque-unique")
    assert repaired[legacy][1] == f"connection:{first}:room:group:493"
    assert repaired[becomes_derived][1] == f"connection:{first}:room:group:candidate"
    assert repaired[ambiguous][:2] == ("matrix", "room:ambiguous")
    assert repaired[other_scope][:2] == ("matrix", f"connection:{unrelated}:room:ambiguous")
    new_sessions = {repaired[row][3] for row in (legacy, becomes_derived, duplicate)}
    assert len(new_sessions) == 3 and all(session.startswith("galaris_") for session in new_sessions)

    task = SimpleNamespace(agent_id=a, message_platform="nextcloud_talk", message_group_id="unique",
        messenger_connection_id=first)
    assert await get_or_create_session_id(task) == "synthetic-opaque-unique"
    assert not await run_reconcilers(registry)
    assert await evidence() == repaired
