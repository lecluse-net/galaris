"""Atlas upgrades preserve deployed function policies through native DbAdmin."""
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.connection.models import Connection, ConnectionFunctionState, ConnectionParam, ServiceFunctionState
from app.connection.dbadmin import register_dbadmin
from app.services import ServiceModel
from core import settings
from core.dbadmin import DbAdminActionStatus, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.database import get_db_session
from core.user import UserModel


MODES = "app.connection.function_modes"
RETIRE = "app.connection.retire_mail_approval_setting"


@pytest.mark.asyncio
@pytest.mark.parametrize("old_schema", [False, True], ids=["already-expanded", "before-expansion"])
async def test_binary_expansion_and_mail_conversion_are_idempotent_and_transactional(committed_database, monkeypatch, old_schema):
    database = committed_database.kw["bind"]
    monkeypatch.setattr(settings, "POSTGRES_DB", database.url.database)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    async with get_db_session() as db:
        # Only this isolated ephemeral test database owns the synthetic migration audit.
        await db.execute(text("DROP SCHEMA IF EXISTS galaris_migration CASCADE"))
        await db.execute(text("CREATE SCHEMA galaris_migration"))
        await db.execute(text("""
            CREATE TABLE galaris_migration.retired_mail_approval_settings (
                source_table text NOT NULL, original_key integer NOT NULL, snapshot jsonb NOT NULL,
                PRIMARY KEY (source_table, original_key),
                CONSTRAINT synthetic_interrupt CHECK (source_table <> 'tools')
            )
        """))
        user = UserModel(email=f"migration-{uuid4().hex}@example.test", hashed_password="synthetic")
        title = Title(label="Synthetic", gender="X")
        db.add_all([user, title])
        await db.flush()
        agent = Agent(code=f"migration-{uuid4().hex}", first_name="Synthetic", last_name="Migration", user_id=user.id, title_id=title.id)
        db.add(agent)
        await db.flush()
        mail = await db.scalar(select(ServiceModel).where(ServiceModel.code == "mail"))
        if mail is None:
            # Recreate the historical row: new installations no longer seed a Mail Tool.
            mail = ServiceModel(code="mail", label="Synthetic historical Mail", mail_config={})
            db.add(mail)
        mail.global_params = {"approval_required": {"value": "true", "forced": False}, "synthetic_keep": {"value": "preserved"}}
        system = ServiceModel(code=f"synthetic-system-{uuid4().hex}", label="Synthetic system Service", can_disable=False)
        ordinary = ServiceModel(code=f"legacy-{uuid4().hex}", label="Synthetic third-party Tool")
        db.add_all([system, ordinary])
        await db.flush()
        connection = Connection(agent_id=agent.id, service_id=mail.id, active=False)
        db.add(connection)
        await db.flush()
        db.add(ConnectionParam(connection_id=connection.id, param_name="approval_required", param_value="true"))
        enabled = ServiceFunctionState(service_id=ordinary.id, function_name="legacy_read", enabled=True)
        blocked = ServiceFunctionState(service_id=ordinary.id, function_name="legacy_write", enabled=False)
        ignored = ServiceFunctionState(service_id=system.id, function_name="legacy_ignored", enabled=False)
        mail_enabled = ConnectionFunctionState(connection_id=connection.id, function_name="mail_send", enabled=True)
        mail_blocked = ConnectionFunctionState(connection_id=connection.id, function_name="mail_reply", enabled=False)
        db.add_all([enabled, blocked, ignored, mail_enabled, mail_blocked])
        await db.flush()
        identifiers = enabled.id, blocked.id, ignored.id, mail_enabled.id, mail_blocked.id
        connection_id, mail_id = connection.id, mail.id
        if old_schema:
            await db.execute(text("ALTER TABLE public.connection_function_state DROP COLUMN state"))
            await db.execute(text("ALTER TABLE public.service_function_state DROP COLUMN state"))
            # A published Python revision can still be open when the Rust release takes over.
            await db.execute(text("""
                INSERT INTO public.dbadmin_actions (key, phase, checksum, status, attempts)
                VALUES (:key, 'after_expand', 'v1-binary-system-audit-mail', 'failed', 1)
            """), {"key": MODES})

    failed = await orchestrator.synchronize_database(target_registry=registry)
    assert failed.verdict is DbAdminVerdict.FATAL
    assert any(issue.object_name == RETIRE and "23514" in issue.message for issue in failed.issues)
    if old_schema:
        assert {"connection_function_state.state", "service_function_state.state"} <= failed.transitions.added_columns
    async with get_db_session() as db:
        assert await db.scalar(text("SELECT status FROM dbadmin_actions WHERE key = :key"), {"key": RETIRE}) == "failed"
        assert await db.scalar(text("SELECT count(*) FROM galaris_migration.retired_mail_approval_settings")) == 0
        assert await db.scalar(select(ConnectionParam.param_value).where(
            ConnectionParam.connection_id == connection_id, ConnectionParam.param_name == "approval_required",
        )) == "true"
        assert "approval_required" in (await db.get(ServiceModel, mail_id)).global_params
        if old_schema:
            # The prior phase committed its own receipt. A human update in
            # between must survive even while the old opt-in is still present.
            assert await db.scalar(text(
                "SELECT attempts FROM dbadmin_actions WHERE key = :key AND status = 'applied'",
            ), {"key": MODES}) == 2
            send = await db.get(ConnectionFunctionState, identifiers[3])
            assert send.state == "ask" and send.enabled is False
            send.state, send.enabled = "enabled", True
        else:
            assert (await db.get(ServiceFunctionState, identifiers[0])).state is None
            assert (await db.get(ServiceFunctionState, identifiers[2])) is not None
            assert await db.scalar(text("SELECT to_regclass('galaris_migration.function_modes_completed')")) is None
        await db.execute(text(
            "ALTER TABLE galaris_migration.retired_mail_approval_settings DROP CONSTRAINT synthetic_interrupt",
        ))

    resumed = await orchestrator.synchronize_database(target_registry=registry)
    assert resumed.verdict is DbAdminVerdict.CONVERGED
    assert not resumed.transitions.added_columns
    assert [(result.key, result.status) for result in resumed.action_results] == [(RETIRE, DbAdminActionStatus.APPLIED)]
    async with get_db_session() as db:
        assert (await db.get(ServiceFunctionState, identifiers[0])).state == "enabled"
        assert (await db.get(ServiceFunctionState, identifiers[1])).state == "disabled"
        assert await db.get(ServiceFunctionState, identifiers[2]) is None
        audit = await db.scalar(text("SELECT snapshot FROM galaris_migration.ignored_system_function_policies WHERE source_table='service_function_state' AND original_key=:key"), {"key": identifiers[2]})
        assert audit["enabled"] is False
        send = await db.get(ConnectionFunctionState, identifiers[3])
        assert (send.state, send.enabled) == (("enabled", True) if old_schema else ("ask", False))
        assert (await db.get(ConnectionFunctionState, identifiers[4])).state == "disabled"
        assert await db.scalar(select(ConnectionFunctionState.state).where(
            ConnectionFunctionState.connection_id == connection_id,
            ConnectionFunctionState.function_name == "mail_forward",
        )) == "ask"
        assert (await db.get(Connection, connection_id)).active is False
        assert (await db.get(ServiceModel, mail_id)).global_params == {"synthetic_keep": {"value": "preserved"}}
        assert await db.scalar(select(ConnectionParam).where(ConnectionParam.connection_id == connection_id, ConnectionParam.param_name == "approval_required")) is None
        archived = (await db.scalars(text("SELECT snapshot FROM galaris_migration.retired_mail_approval_settings"))).all()
        assert any(snapshot.get("param_value") == "true" for snapshot in archived)
        assert any(snapshot.get("approval_required", {}).get("value") == "true" for snapshot in archived)
        send.state, send.enabled = "enabled", True

    replayed = await orchestrator.synchronize_database(target_registry=registry)
    assert replayed.verdict is DbAdminVerdict.CONVERGED
    assert [(result.key, result.status) for result in replayed.action_results] == [(RETIRE, DbAdminActionStatus.ALREADY_SATISFIED)]
    async with get_db_session() as db:
        assert (await db.get(ConnectionFunctionState, identifiers[3])).state == "enabled"
        assert await db.scalar(text("SELECT count(*) FROM galaris_migration.retired_mail_approval_settings")) == 2
        assert await db.scalar(text("SELECT count(*) FROM galaris_migration.function_modes_completed")) == 1
