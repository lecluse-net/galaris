"""Verify the journaled Skill Service cutover against committed PostgreSQL."""

import pytest
from sqlalchemy import select, text

from app.connection import Connection, ConnectionParam
from app.services import ServiceModel
from app.services.contracts import MANAGEMENT_SCOPE_PARAM
from app.skill import dbadmin
from app.skill.models import Skill
from core.dbadmin import DbAdminAction, DbAdminActionStatus, DbAdminNativeAction, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.actions import run_actions
from core.dbadmin.models import DbAdminActionRecord

from .test_personal_packages import committed_skill_agents


_KEY = "app.skill.rename_tool"
_CHECKSUM = "same-tool-id-explicit-legacy-active-all-v1"


def test_skill_service_cutover_uses_legacy_handler_only_when_action_key_is_absent(monkeypatch):
    registry = DbAdminRegistry()
    monkeypatch.setattr(registry, "native_action_keys", lambda _group: frozenset())
    dbadmin.register_dbadmin(registry)
    (action,) = (action for action in registry.actions if action.key == _KEY)
    assert isinstance(action, DbAdminAction)
    assert (action.phase, action.checksum, action.handler, action.postcondition) == (
        DbAdminPhase.AFTER_EXPAND, _CHECKSUM, dbadmin._rename_tool, dbadmin._tool_renamed,
    )
    assert action.predicate(SchemaTransitionSet())


@pytest.mark.asyncio
@pytest.mark.parametrize(("obstruction", "failure"), [
    ("competing identity", "Conflicting Skills Tool identities"),
    ("live reserved package", "Historical generic skill 'personnal'"),
    ("failed rename", "SQLSTATE 23514"),
])
async def test_native_skill_rename_keeps_original_id_and_scopes_unchanged_on_failure_then_retries(
    dbadmin_db, committed_skill_agents, obstruction, failure,
):
    db = dbadmin_db
    a, _, _ = committed_skill_agents
    service = await db.scalar(select(ServiceModel).where(ServiceModel.code == "skills"))
    assert service is not None
    original = service.id
    connection = await db.scalar(select(Connection).where(Connection.agent_id == a.id, Connection.service_id == original))
    assert connection is not None
    connection_id = connection.id
    scope = await db.scalar(select(ConnectionParam).where(
        ConnectionParam.connection_id == connection_id, ConnectionParam.param_name == MANAGEMENT_SCOPE_PARAM,
    ))
    assert scope is not None
    await db.delete(scope)
    service.code = "skill_management"
    await db.flush()
    competing = None
    reserved = None
    if obstruction == "competing identity":
        competing = ServiceModel(code="skills", label="Synthetic competing Skills Service")
        db.add(competing)
    elif obstruction == "live reserved package":
        reserved = Skill(code="personnal", label="Synthetic active generic package")
        db.add(reserved)
    else:
        await db.execute(text("""ALTER TABLE services ADD CONSTRAINT test_reject_skill_rename
            CHECK (code IS DISTINCT FROM 'skills') NOT VALID"""))
    await db.commit()

    registry = DbAdminRegistry()
    dbadmin.register_dbadmin(registry)
    (action,) = (action for action in registry.actions if action.key == _KEY)
    assert isinstance(action, DbAdminNativeAction)
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert len(issues) == 1 and issues[0].fatal
    assert len(results) == 1 and results[0].status == DbAdminActionStatus.FAILED
    assert failure in issues[0].message
    assert await db.scalar(select(ServiceModel.code).where(ServiceModel.id == original)) == "skill_management"
    assert await db.scalar(select(ConnectionParam.id).where(
        ConnectionParam.connection_id == connection_id, ConnectionParam.param_name == MANAGEMENT_SCOPE_PARAM,
    )) is None
    receipt = await db.get(DbAdminActionRecord, _KEY, populate_existing=True)
    assert receipt is not None and receipt.status == "failed" and receipt.checksum == _CHECKSUM

    if competing is not None:
        await db.delete(competing)
    elif reserved is not None:
        reserved.soft_delete()
    else:
        await db.execute(text("ALTER TABLE services DROP CONSTRAINT test_reject_skill_rename"))
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.APPLIED]
    assert await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "skills")) == original
    assert await db.scalar(select(ConnectionParam.param_value).where(
        ConnectionParam.connection_id == connection_id, ConnectionParam.param_name == MANAGEMENT_SCOPE_PARAM,
    )) == "all"
    receipt = await db.get(DbAdminActionRecord, _KEY, populate_existing=True)
    assert receipt is not None and receipt.status == "applied" and receipt.checksum == _CHECKSUM
