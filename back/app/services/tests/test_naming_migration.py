"""An in-place PostgreSQL rename retains identities, credentials and delegation."""

import json

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.connection import Connection, ConnectionParam, ServiceFunctionState

from app.services.authorization_models import ActionAuthorization
from app.services.models import Service
from app.services.naming_migration import rename_services, service_names_complete, needs_service_names
from core import settings
from core.database import run_postgres_command
from core.dbadmin import SchemaTransitionSet
from core.dbadmin.orchestrator import build_expansion_preparation
from core.native_runtime import RuntimeFeature, capture_native_command, runtime_binary
from core.user import UserModel


async def _run_native_rename(delta):
    binary = runtime_binary(RuntimeFeature.SERVICE_NAMING_MIGRATION)
    if binary is None:
        pytest.skip("This image has no compiled Service naming action")
    return json.loads(await run_postgres_command(binary, "dbadmin-run-native-action", {
        "key": "app.services.rename_domain", "phase": "before_expand", "delta": delta,
    }, timeout=20))


@pytest.mark.asyncio
async def test_upgrade_renames_populated_legacy_tables_and_is_idempotent(db):
    # Synthetic legacy identity and foreign-key consumers, using the real schema.
    identifier = await db.scalar(text("INSERT INTO services(code,label,description,capabilities,connection_schema,global_params) "
        "VALUES ('synthetic-rename','Synthetic rename','', '[]', '{\"params\":{\"tools.management_scope\":{\"type\":\"string\"}}}', "
        "'{\"tools.file_indexing_mode\":{\"value\":\"excluded\"}}') RETURNING id"))
    title = Title(label="Synthetic migration", gender="N")
    db.add(title)
    await db.flush()
    agent = Agent(code="synthetic-migration", first_name="Synthetic", last_name="Migration", title_id=title.id)
    db.add(agent)
    await db.flush()
    connection = Connection(service_id=identifier, agent_id=agent.id, active=False)
    db.add(connection)
    await db.flush()
    db.add(ConnectionParam(connection_id=connection.id, param_name="token", param_value="synthetic-encrypted-value"))
    db.add(ConnectionParam(connection_id=connection.id, param_name="tools.management_scope", param_value="team"))
    db.add(ServiceFunctionState(service_id=identifier, function_name="tools_list", enabled=False, state="disabled"))
    await db.flush()
    connection_id = connection.id
    privilege_id = await db.scalar(text("SELECT id FROM privileges WHERE code='SERVICE_ACCESS'"))
    grants = await db.scalar(text("SELECT count(*) FROM role_privileges WHERE privilege_id=:id"), {"id": privilege_id})
    await db.execute(text("UPDATE privileges SET code='TOOL_ACCESS' WHERE id=:id"), {"id": privilege_id})
    for current, legacy in (("services", "tools"), ("service_function_state", "tool_function_state"),
                            ("service_action_authorizations", "tool_action_authorizations")):
        await db.execute(text(f'ALTER TABLE public."{current}" RENAME TO "{legacy}"'))
    await db.execute(text('ALTER TABLE public.connections RENAME COLUMN service_id TO tool_id'))
    transition = SchemaTransitionSet(removed_tables=frozenset({"tools", "tool_function_state", "tool_action_authorizations"}),
        added_tables=frozenset({"services", "service_function_state", "service_action_authorizations"}))
    assert needs_service_names(transition)
    assert not await service_names_complete(db, transition)
    await rename_services(db, transition)
    assert await service_names_complete(db, transition)
    row = (await db.execute(text("SELECT id,code,connection_schema,global_params FROM services WHERE id=:id"), {"id": identifier})).one()
    assert row[0] == identifier and row[1] == "synthetic-rename"
    assert "services.management_scope" in row[2]["params"]
    assert "services.file_indexing_mode" in row[3]
    assert (await db.execute(text("SELECT service_id,active FROM connections WHERE id=:id"), {"id": connection_id})).one() == (identifier, False)
    params = dict((await db.execute(text("SELECT param_name,param_value FROM connection_params WHERE connection_id=:id"), {"id": connection_id})).all())
    assert params == {"token": "synthetic-encrypted-value", "services.management_scope": "team"}
    assert await db.scalar(text("SELECT state FROM service_function_state WHERE service_id=:id AND function_name='services_list'"), {"id": identifier}) == "disabled"
    assert await db.scalar(text("SELECT code FROM privileges WHERE id=:id"), {"id": privilege_id}) == "SERVICE_ACCESS"
    assert await db.scalar(text("SELECT count(*) FROM role_privileges WHERE privilege_id=:id"), {"id": privilege_id}) == grants
    await rename_services(db, transition)
    assert await service_names_complete(db, transition)


def test_naming_migration_does_not_run_for_unrelated_schema_changes():
    assert not needs_service_names(SchemaTransitionSet(added_tables=frozenset({"unrelated"})))


@pytest.mark.asyncio
async def test_compiled_table_removal_keeps_legacy_identity_grants_and_authorization_history(committed_database):
    user = UserModel(email="synthetic-service-rename@example.test", hashed_password="synthetic")
    title = Title(label="Synthetic Service rename", gender="X")
    service = Service(
        code="synthetic-retained", label="Synthetic Service",
        connection_schema={"parts": [
            {"tools.management_scope": "legacy", "services.management_scope": "admin"},
            {"tools.fileindexing": {"value": "known_uris", "notes": "tools.management_scope"}},
        ]},
    )
    async with committed_database.begin() as db:
        db.add_all([user, title, service])
        await db.flush()
        agent = Agent(user_id=user.id, title_id=title.id, code="synthetic-binding",
                      first_name="Synthetic", last_name="Binding")
        db.add(agent)
        await db.flush()
        connection = Connection(service_id=service.id, agent_id=agent.id, active=False)
        db.add(connection)
        await db.flush()
        service_id, connection_id = service.id, connection.id
        db.add_all([
            ConnectionParam(connection_id=connection_id, param_name="token", param_value="synthetic-encrypted"),
            ConnectionParam(connection_id=connection_id, param_name="tools.management_scope", param_value="team"),
            ServiceFunctionState(service_id=service_id, function_name="tool_admin_operation", enabled=False, state="ask"),
        ])
        authorizations = [
            ActionAuthorization(
                operation_key=f"synthetic-{status}", agent_id=agent.id, approver_user_id=user.id,
                service_id=service_id, connection_id=connection_id, source="mcp",
                capability_kind="tool", capability_name="tool_admin_operation",
                runtime="internal", context_key="task:synthetic", fingerprint="synthetic-fingerprint",
                configuration_fingerprint="synthetic-config", mode="ask", policy_source="tool",
                status=status, policy_version=1, preview="Synthetic history",
                encrypted_arguments="synthetic-arguments", encrypted_receipt="synthetic-receipt",
            )
            for status in ("pending", "approved", "completed", "denied", "executing")
        ]
        db.add_all(authorizations)
        await db.flush()
        history_ids = {row.operation_key: row.id for row in authorizations}
        await db.execute(text("ALTER TABLE public.services ALTER COLUMN connection_schema DROP NOT NULL"))
        nullable_id = await db.scalar(text(
            """INSERT INTO services (code, label, description, connection_schema, global_params)
               VALUES ('synthetic-nullable', 'Synthetic nullable', '', NULL, '{"tools.fileindexing": null}')
               RETURNING id"""
        ))
        sequence = await db.scalar(text("SELECT 'public.services_id_seq'::regclass::oid"))
        index = await db.scalar(text("SELECT 'public.ix_services_code'::regclass::oid"))
        privilege = await db.scalar(text("SELECT id FROM privileges WHERE code = 'SERVICE_ACCESS'"))
        grants = await db.scalar(text("SELECT count(*) FROM role_privileges WHERE privilege_id = :id"), {"id": privilege})
        await db.execute(text("UPDATE privileges SET code = 'TOOL_ACCESS' WHERE id = :id"), {"id": privilege})
        await db.execute(text("ALTER TABLE public.services RENAME TO tools"))
        await db.execute(text("ALTER SEQUENCE public.services_id_seq RENAME TO tools_id_seq"))
        await db.execute(text("ALTER INDEX public.ix_services_code RENAME TO ix_tools_code"))
        await db.execute(text("ALTER TABLE public.service_function_state RENAME TO tool_function_state"))
        await db.execute(text("ALTER TABLE public.service_action_authorizations RENAME TO tool_action_authorizations"))

    delta = {"removed_tables": ["tools", "tool_function_state", "tool_action_authorizations"]}
    assert (await _run_native_rename(delta))["status"] == "applied"
    assert (await _run_native_rename(delta))["status"] == "already_satisfied"
    async with committed_database() as db:
        retained = await db.get(Service, service_id)
        assert retained.connection_schema["parts"] == [
            {"services.management_scope": "admin"},
            {"services.fileindexing": {"value": "known_uris", "notes": "tools.management_scope"}},
        ]
        assert await db.scalar(text("SELECT 'public.services_id_seq'::regclass::oid")) == sequence
        assert await db.scalar(text("SELECT 'public.ix_services_code'::regclass::oid")) == index
        nullable = await db.get(Service, nullable_id)
        assert nullable.connection_schema is None and nullable.global_params == {"services.fileindexing": None}
        assert await db.scalar(text("SELECT code FROM privileges WHERE id = :id"), {"id": privilege}) == "SERVICE_ACCESS"
        assert await db.scalar(text("SELECT count(*) FROM role_privileges WHERE privilege_id = :id"), {"id": privilege}) == grants
        assert (await db.get(Connection, connection_id)).active is False
        params = dict((await db.execute(select(ConnectionParam.param_name, ConnectionParam.param_value)
                  .where(ConnectionParam.connection_id == connection_id))).tuples().all())
        assert params == {"token": "synthetic-encrypted", "services.management_scope": "team"}
        policy = await db.scalar(select(ServiceFunctionState).where(ServiceFunctionState.service_id == service_id))
        assert (policy.function_name, policy.enabled, policy.state) == ("service_admin_operation", False, "ask")
        history = {record.operation_key: record for record in await db.scalars(select(ActionAuthorization).where(
            ActionAuthorization.service_id == service_id,
        ))}
        assert {key: record.id for key, record in history.items()} == history_ids
        assert {key: record.status for key, record in history.items()} == {
            "synthetic-pending": "invalidated", "synthetic-approved": "invalidated",
            "synthetic-completed": "completed", "synthetic-denied": "denied", "synthetic-executing": "executing",
        }
        assert {(r.connection_id, r.capability_name, r.fingerprint, r.encrypted_arguments, r.encrypted_receipt)
                for r in history.values()} == {(
                    connection_id, "tool_admin_operation", "synthetic-fingerprint",
                    "synthetic-arguments", "synthetic-receipt",
                )}


@pytest.mark.asyncio
async def test_compiled_column_removal_preserves_quoted_relations_and_literal_column_names(committed_database):
    async with committed_database.begin() as db:
        await db.execute(text('CREATE TABLE public."legacy.refs""quoted" ("tool_code" TEXT, "x.tool_id" INTEGER)'))
        await db.execute(text('INSERT INTO public."legacy.refs""quoted" VALUES (\'synthetic\', 7)'))
    assert (await _run_native_rename({"removed_columns": ["legacy.refs\"quoted.nonmatch"]}))["status"] == "skipped"
    assert (await _run_native_rename({"removed_columns": ["legacy.refs\"quoted.tool_code"]}))["status"] == "applied"
    assert (await _run_native_rename({"removed_columns": ["legacy.refs\"quoted.x.tool_id"]}))["status"] == "already_satisfied"
    async with committed_database() as db:
        row = (await db.execute(text('SELECT service_code, "x.tool_id" FROM public."legacy.refs""quoted"'))).one()
        assert tuple(row) == ("synthetic", 7)


@pytest.mark.asyncio
async def test_prepared_native_expansion_renames_legacy_services_before_atlas(committed_database):
    binary = runtime_binary(RuntimeFeature.SERVICE_NAMING_MIGRATION)
    if binary is None:
        pytest.skip("This image has no compiled Service naming action")
    async with committed_database.begin() as db:
        service = Service(code="synthetic-prepared-rename", label="Synthetic upgrade")
        db.add(service)
        await db.flush()
        identity = service.id
        await db.execute(text("ALTER TABLE public.services RENAME TO tools"))
        await db.execute(text("ALTER SEQUENCE public.services_id_seq RENAME TO tools_id_seq"))
        await db.execute(text("ALTER TABLE public.tools DROP COLUMN icon"))
    timeouts = {"lock_timeout_ms": 60_000, "command_timeout_ms": 60_000}
    preflight = await run_postgres_command(binary, "dbadmin-upgrade-preflight", timeouts, timeout=90)
    assert "tools" in json.loads(preflight)["schema_plan"]["transitions"]["removed_tables"]
    preparation = build_expansion_preparation(preflight, ())
    payload = {"connection": {
        **timeouts,
        "database": {
            "host": settings.POSTGRES_HOST, "port": settings.POSTGRES_PORT,
            "database": settings.POSTGRES_DB, "user": settings.POSTGRES_USER,
            "password": settings.POSTGRES_PASSWORD, "statement_timeout_ms": 120_000, "lock_timeout_ms": 10_000,
        },
    }, "preparation": preparation}
    code, stdout, stderr = await capture_native_command(
        binary, "dbadmin-expand-prepared-upgrade", (json.dumps(payload) + "\n").encode(),
        env={}, timeout=90,
    )
    assert code == 0, stderr.decode(errors="replace").replace(settings.POSTGRES_PASSWORD, "***")
    assert json.loads(stdout)["mode"] == "expanded_only"
    async with committed_database() as db:
        assert (await db.get(Service, identity)).label == "Synthetic upgrade"
        assert await db.scalar(text("SELECT to_regclass('public.tools') IS NULL"))
        assert await db.scalar(text("SELECT status FROM dbadmin_actions WHERE key = 'app.services.rename_domain'")) == "applied"


@pytest.mark.asyncio
@pytest.mark.parametrize("interrupted", [False, True])
async def test_legacy_schema_converges_through_atlas_and_recovers_after_rollback(committed_database, monkeypatch, interrupted):
    from core.dbadmin import DbAdminRegistry, DbAdminVerdict
    from core.dbadmin import orchestrator
    from app.services.naming_migration import register_naming_migration

    engine = committed_database.kw["bind"]
    monkeypatch.setattr(settings, "POSTGRES_DB", engine.url.database)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    async with engine.begin() as connection:
        identifier = await connection.scalar(text("INSERT INTO services(code,label,description,capabilities,connection_schema) "
            "VALUES ('synthetic-atlas-upgrade','Synthetic retained','', '[]', '{}') RETURNING id"))
        columns = (await connection.execute(text("SELECT table_name FROM information_schema.columns WHERE table_schema='public' AND column_name='service_id'"))).scalars().all()
        for table in columns:
            await connection.execute(text(f'ALTER TABLE public."{table}" RENAME COLUMN service_id TO tool_id'))
        for current, legacy in (("services", "tools"), ("service_function_state", "tool_function_state"),
                                ("service_action_authorizations", "tool_action_authorizations")):
            await connection.execute(text(f'ALTER TABLE public."{current}" RENAME TO "{legacy}"'))
            sequence = await connection.scalar(text("SELECT to_regclass(:name)"), {"name": f"public.{current}_id_seq"})
            if sequence:
                await connection.execute(text(f'ALTER SEQUENCE public."{current}_id_seq" RENAME TO "{legacy}_id_seq"'))
        await connection.execute(text("ALTER TABLE public.tools DROP COLUMN icon, DROP COLUMN catalog"))
    registry = DbAdminRegistry()
    register_naming_migration(registry)
    if interrupted:
        # The migration has already renamed the tables and sequences when it
        # discovers this conflict. None of those changes may commit.
        async with engine.begin() as connection:
            await connection.execute(text("ALTER TABLE public.connections ADD COLUMN service_id INTEGER"))
        result = await orchestrator.synchronize_database(target_registry=registry)
        assert result.verdict is DbAdminVerdict.FATAL
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT to_regclass('public.tools') IS NOT NULL"))
            assert await connection.scalar(text("SELECT to_regclass('public.tools_id_seq') IS NOT NULL"))
            assert await connection.scalar(text("SELECT to_regclass('public.services') IS NULL"))
            assert await connection.scalar(text("SELECT label FROM tools WHERE id=:id"), {"id": identifier}) == "Synthetic retained"
            assert await connection.scalar(text("SELECT status FROM dbadmin_actions WHERE key = 'app.services.rename_domain'")) == "failed"
        async with engine.begin() as connection:
            await connection.execute(text("ALTER TABLE public.connections DROP COLUMN service_id"))
    for _ in range(2):
        result = await orchestrator.synchronize_database(target_registry=registry)
        assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT label FROM services WHERE id=:id"), {"id": identifier}) == "Synthetic retained"
            assert await connection.scalar(text("SELECT to_regclass('public.tools') IS NULL"))
