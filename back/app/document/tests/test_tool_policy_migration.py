"""One-time migration of historical sharing exposure overrides."""

import json

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.connection import Connection, ConnectionFunctionState, ServiceFunctionState
from app.document.tool_migration import complete, register_tool_migration, transfer
from app.services import ServiceModel
from core.database import run_postgres_command
from core.dbadmin import DbAdminAction, DbAdminActionStatus, DbAdminNativeAction, DbAdminPhase, DbAdminRegistry, DbAdminVerdict, SchemaTransitionSet, orchestrator
from core.dbadmin.models import DbAdminActionRecord
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params.dbadmin import register_dbadmin as register_parameters
from core.user import UserModel


KEY = "app.document.sharing_tool_policies"
CHECKSUM = "preserve-sharing-function-states-during-document-tool-split-v1"
DELTA = {"added_tables": ["document_urls"]}


async def native(delta):
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    output = await run_postgres_command(binary, "dbadmin-run-native-action", {
        "key": KEY, "phase": "after_dataset", "delta": delta,
    })
    return json.loads(output)


def test_old_tool_migration_catalogue_keeps_the_compatibility_transaction(monkeypatch):
    registry = DbAdminRegistry()
    monkeypatch.setattr(registry, "native_action_keys", lambda _group: frozenset())
    register_tool_migration(registry)
    action, = registry.actions
    assert isinstance(action, DbAdminAction)
    assert action.key == KEY and action.phase is DbAdminPhase.AFTER_DATASET and action.checksum == CHECKSUM
    assert action.handler is transfer and action.postcondition is complete
    assert not action.predicate(SchemaTransitionSet(added_tables=frozenset({"unrelated"})))
    assert action.predicate(SchemaTransitionSet(added_tables=frozenset({"document_urls"})))


@pytest.mark.asyncio
async def test_native_tool_policy_transfer_keeps_explicit_overrides_and_waits_for_document_connections(
    committed_database, monkeypatch,
):
    async with committed_database.begin() as db:
        memory = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "memory"))
        document = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "document"))
        assert memory is not None and document is not None
        await db.execute(text("DELETE FROM public.service_function_state WHERE service_id IN (:memory, :document)"),
            {"memory": memory, "document": document})
        owner = UserModel(email="synthetic-tool-policy-owner@example.test", hashed_password="unused", is_active=True)
        title = Title(label="Synthetic sharing migration", gender="X")
        db.add_all([owner, title])
        await db.flush()
        agents = [Agent(code=f"synthetic-tool-policy-{index}", user_id=owner.id, title_id=title.id,
                        first_name="Synthetic", last_name=f"Policy {index}") for index in range(3)]
        db.add_all(agents)
        await db.flush()
        agent_a, agent_b, agent_c = [agent.id for agent in agents]
        origins = [Connection(service_id=memory, agent_id=agent.id) for agent in agents]
        recipients = [Connection(service_id=document, agent_id=agent.id) for agent in agents[:2]]
        db.add_all([*origins, *recipients])
        await db.flush()
        target_a, target_b = [row.id for row in recipients]
        global_source = [
            ("tool", "document_share", True, "enabled"), ("tool", "memory_share", True, "ask"),
            ("tool", "memory_sharing", False, None), ("resource", "memory_share", False, "disabled"),
            ("prompt", "memory_sharing", True, None), ("tool", "memory_unrelated", False, "disabled"),
        ]
        local_source = [
            [("tool", "document_share", False, "ask"), ("tool", "memory_share", False, None),
             ("tool", "memory_sharing", True, None)],
            [("tool", "document_share", True, "enabled"), ("tool", "memory_share", False, "disabled")],
            [("tool", "memory_share", False, "ask")],
        ]
        for kind, name, enabled, state in global_source:
            db.add(ServiceFunctionState(service_id=memory, function_name=name, capability_kind=kind, enabled=enabled, state=state))
        for connection, rows in zip(origins, local_source, strict=True):
            for kind, name, enabled, state in rows:
                db.add(ConnectionFunctionState(connection_id=connection.id, function_name=name,
                    capability_kind=kind, enabled=enabled, state=state))
        explicit_global = ServiceFunctionState(service_id=document, function_name="document_share",
            capability_kind="resource", enabled=True, state="enabled")
        explicit_local = ConnectionFunctionState(connection_id=target_b, function_name="document_share",
            capability_kind="tool", enabled=False, state="ask")
        db.add_all([explicit_global, explicit_local])
        await db.flush()
        explicit_global_id, explicit_local_id = explicit_global.id, explicit_local.id

    async def policies(db, service):
        global_rows = (await db.execute(text("""SELECT capability_kind,function_name,enabled,state
            FROM public.service_function_state WHERE service_id=:id"""), {"id": service})).tuples().all()
        local_rows = (await db.execute(text("""SELECT c.agent_id,p.capability_kind,p.function_name,p.enabled,p.state
            FROM public.connection_function_state p JOIN public.connections c ON c.id=p.connection_id
            WHERE c.service_id=:id AND c.agent_id=ANY(CAST(:agents AS integer[]))"""),
            {"id": service, "agents": [agent_a, agent_b, agent_c]})).tuples().all()
        return ({(kind, name): (enabled, state) for kind, name, enabled, state in global_rows},
            {(agent, kind, name): (enabled, state) for agent, kind, name, enabled, state in local_rows})

    async def connections(db):
        return (await db.execute(text("""SELECT agent_id,id FROM public.connections
            WHERE service_id=:id AND agent_id=ANY(CAST(:agents AS integer[])) ORDER BY agent_id"""),
            {"id": document, "agents": [agent_a, agent_b, agent_c]})).tuples().all()

    assert (await native({"added_tables": ["unrelated"]}))["status"] == "skipped"
    async with committed_database() as db:
        source = await policies(db, memory)
        untouched = await policies(db, document)
        original_recipients = await connections(db)
        db.add(Connection(service_id=document, agent_id=agent_c))
        await db.flush()
        delta = SchemaTransitionSet(added_tables=frozenset(DELTA["added_tables"]))
        await transfer(db, delta)
        assert await complete(db, delta)
        reference = await policies(db, document)
        await db.rollback()

    async with committed_database.begin() as db:
        # A late error on connection policy writes must also roll back the
        # new service policy rows from the same native transaction.
        await db.execute(text(f"""ALTER TABLE public.connection_function_state ADD CONSTRAINT synthetic_reject_document_tool_policy
            CHECK (connection_id <> {target_a} OR function_name <> 'document_share') NOT VALID"""))
    failed = await native(DELTA)
    assert failed["status"] == "failed" and "synthetic_reject_document_tool_policy" in failed["message"]
    async with committed_database.begin() as db:
        assert await policies(db, document) == untouched and await policies(db, memory) == source
        await db.execute(text("ALTER TABLE public.connection_function_state DROP CONSTRAINT synthetic_reject_document_tool_policy"))
    assert (await native({}))["status"] == "deferred"
    async with committed_database.begin() as db:
        assert await connections(db) == original_recipients
        assert await policies(db, memory) == source
        # Trigger the real historical AFTER_DATASET path, with the Document
        # connection for the last agent still absent.
        await db.execute(text("DROP TABLE public.document_urls"))

    registry = DbAdminRegistry()
    register_tool_migration(registry)
    action, = registry.actions
    assert isinstance(action, DbAdminNativeAction) and action.phase is DbAdminPhase.AFTER_DATASET
    registry.register_native_datasets("core.authorize")
    register_parameters(registry)
    registry.register_native_datasets("app.services.builtin")
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)
    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
    assert any(item.key == KEY and item.status is DbAdminActionStatus.APPLIED for item in result.action_results)
    async with committed_database.begin() as db:
        assert await policies(db, memory) == source
        global_current, local_current = await policies(db, document)
        assert (global_current, local_current) == reference
        assert global_current == {("tool", "document_share"): (False, "ask"),
            ("tool", "document_sharing"): (False, "disabled"), ("resource", "document_share"): (True, "enabled"),
            ("prompt", "document_sharing"): (True, "enabled")}
        assert local_current == {(agent_a, "tool", "document_share"): (False, "disabled"),
            (agent_a, "tool", "document_sharing"): (True, "enabled"),
            (agent_b, "tool", "document_share"): (False, "ask"), (agent_c, "tool", "document_share"): (False, "ask")}
        assert (await connections(db))[:2] == original_recipients
        receipt = await db.get(DbAdminActionRecord, KEY)
        assert receipt is not None and receipt.status == "applied" and receipt.checksum == CHECKSUM
        await db.execute(text("UPDATE public.service_function_state SET enabled=false,state='disabled' WHERE id=:id"),
            {"id": explicit_global_id})
        await db.execute(text("UPDATE public.connection_function_state SET enabled=true,state='enabled' WHERE id=:id"),
            {"id": explicit_local_id})

    assert (await native({}))["status"] == "skipped"
    assert (await native(DELTA))["status"] == "already_satisfied"
    async with committed_database() as db:
        assert await policies(db, memory) == source
        assert (await db.get(ServiceFunctionState, explicit_global_id)).state == "disabled"
        assert (await db.get(ConnectionFunctionState, explicit_local_id)).state == "enabled"
