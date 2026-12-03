"""The functional split preserves existing delegation exactly once."""

import pytest
from sqlalchemy import delete, select, text, update

from core.authorize.dbadmin import register_dbadmin
from core.authorize.models import Privilege, Role, RolePrivilege
from core.dbadmin import DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, DbAdminVerdict, SchemaTransitionSet, orchestrator
from core.dbadmin.actions import run_actions, stage_actions
from core.dbadmin.models import DbAdminActionRecord


PARAM_SCOPE = {
    "LANGUAGE", "MESSAGING", "MEMORY", "VOICE", "AUDIO", "PROCESS", "TASK",
    "SEARCH", "JANUS", "INSTRUCTION", "LOG", "BROWSER", "GOAL",
}
EXPECTED = {
    "PARAMS_ACCESS": {f"{domain}_CONFIG_ACCESS" for domain in PARAM_SCOPE | {"DREAM"}},
    "PARAMS_EDIT": {f"{domain}_CONFIG_EDIT" for domain in PARAM_SCOPE},
    "DREAM_ACCESS": {"DREAM_CONFIG_ACCESS"},
    "CONNECTION_ACCESS": {"MAIL_ACCESS", "CALENDAR_ACCESS"},
    "CONNECTION_EDIT": {"MAIL_EDIT", "CALENDAR_EDIT"},
    "GOAL_ACCESS": {"GOAL_CONFIG_ACCESS"},
    "GOAL_EDIT": {"GOAL_CONFIG_EDIT"},
}
FUNCTIONAL = SchemaTransitionSet(added_columns=frozenset({"roles.functional_isolation_initialized_at"}))
EMPTY = SchemaTransitionSet()


@pytest.mark.asyncio
async def test_functional_projection_is_transactional_once_and_new_roles_are_explicit(dbadmin_db):
    db = dbadmin_db
    catalogue = {p.code: p for p in await db.scalars(select(Privilege))}
    legacy = [Role(code=f"functional-{source}", privileges=[catalogue[source]]) for source in EXPECTED]
    explicit = Role(code="functional-explicit", privileges=[catalogue["PARAMS_EDIT"]])
    db.add_all([*legacy, explicit])
    await db.flush()
    ids = [role.id for role in legacy]
    await db.execute(update(Role).where(Role.id.in_(ids)).values(functional_isolation_initialized_at=None))
    await db.commit()
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    assert await run_actions(registry, DbAdminPhase.AFTER_DATASET, EMPTY) == ((), ())
    await stage_actions(registry, FUNCTIONAL)
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, EMPTY)
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.APPLIED]
    for role, (source, targets) in zip(legacy, EXPECTED.items(), strict=True):
        actual = set(await db.scalars(select(Privilege.code).join(RolePrivilege).where(RolePrivilege.role_id == role.id)))
        assert actual == {source, *targets}
    actual = set(await db.scalars(select(Privilege.code).join(RolePrivilege).where(RolePrivilege.role_id == explicit.id)))
    assert actual == {"PARAMS_EDIT"}
    removed = catalogue["LANGUAGE_CONFIG_EDIT"].id
    await db.execute(delete(RolePrivilege).where(RolePrivilege.role_id.in_(ids), RolePrivilege.privilege_id == removed))
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, FUNCTIONAL)
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.ALREADY_SATISFIED]
    assert not list(await db.scalars(select(RolePrivilege.role_id).where(RolePrivilege.role_id.in_(ids), RolePrivilege.privilege_id == removed)))


@pytest.mark.asyncio
async def test_both_split_generations_compose_on_a_direct_atlas_upgrade(dbadmin_db, monkeypatch):
    db = dbadmin_db
    source = await db.scalar(select(Privilege).where(Privilege.code == "PARAMS_EDIT"))
    role = Role(code="functional-direct-upgrade", privileges=[source])
    db.add(role)
    await db.flush()
    await db.execute(text("""
        ALTER TABLE roles DROP COLUMN domain_privileges_initialized_at,
            DROP COLUMN functional_isolation_initialized_at
    """))
    await db.execute(delete(DbAdminActionRecord).where(DbAdminActionRecord.key.in_((
        "core.authorize.split_domain_privileges", "core.authorize.functional_isolation",
    ))))
    await db.commit()
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
    assert {action.key for action in result.action_results} == {
        "core.authorize.split_domain_privileges", "core.authorize.functional_isolation",
    }
    codes = set(await db.scalars(select(Privilege.code).join(RolePrivilege).where(RolePrivilege.role_id == role.id)))
    assert {"DREAM_EDIT", "HARNESS_CONFIG_EDIT", "LANGUAGE_CONFIG_EDIT", "LLM_PROFILE_EDIT"} <= codes
    assert not {"DREAM_ACCESS", "MAIL_EDIT", "CALENDAR_EDIT", "AGENT_MANAGE_ALL"} & codes
    revision_sql = text("""
        SELECT roles.xmin::text, (
            SELECT array_agg(role_privileges.xmin::text ORDER BY privilege_id)
            FROM role_privileges WHERE role_privileges.role_id = roles.id
        )
        FROM roles WHERE roles.id = :role
    """)
    receipt = (await db.execute(revision_sql, {"role": role.id})).one()
    await db.commit()
    replay = await orchestrator.synchronize_database(target_registry=registry)
    assert replay.verdict is DbAdminVerdict.CONVERGED and not replay.action_results
    assert not replay.transitions.added_columns
    assert (await db.execute(revision_sql, {"role": role.id})).one() == receipt


@pytest.mark.asyncio
async def test_new_split_preserves_revocations_from_the_previous_split(dbadmin_db):
    db = dbadmin_db
    catalogue = {p.code: p for p in await db.scalars(select(Privilege))}
    role = Role(code="functional-between-upgrades", privileges=[catalogue["PARAMS_ACCESS"], catalogue["PARAMS_EDIT"]])
    db.add(role)
    await db.flush()
    # This role already completed the earlier split, then removed those grants.
    await db.execute(update(Role).where(Role.id == role.id).values(functional_isolation_initialized_at=None))
    await db.commit()
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    await stage_actions(registry, FUNCTIONAL)
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, EMPTY)
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.APPLIED]
    codes = set(await db.scalars(select(Privilege.code).join(RolePrivilege).where(RolePrivilege.role_id == role.id)))
    assert {"LANGUAGE_CONFIG_ACCESS", "LANGUAGE_CONFIG_EDIT", "DREAM_CONFIG_ACCESS"} <= codes
    assert not {"HARNESS_CONFIG_ACCESS", "HARNESS_CONFIG_EDIT", "LLM_PROFILE_ACCESS", "LLM_PROFILE_EDIT", "DREAM_EDIT"} & codes


@pytest.mark.asyncio
async def test_incomplete_functional_catalogue_rolls_back_both_splits_and_can_resume(dbadmin_db):
    db = dbadmin_db
    source = await db.scalar(select(Privilege).where(Privilege.code == "PARAMS_EDIT"))
    role = Role(code="functional-missing-destination", privileges=[source])
    db.add(role)
    await db.flush()
    await db.execute(update(Role).where(Role.id == role.id).values(
        domain_privileges_initialized_at=None, functional_isolation_initialized_at=None,
    ))
    await db.execute(delete(Privilege).where(Privilege.code == "LANGUAGE_CONFIG_EDIT"))
    await db.commit()
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    await stage_actions(registry, FUNCTIONAL)
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, EMPTY)
    assert [result.status for result in results] == [DbAdminActionStatus.FAILED]
    assert len(issues) == 1 and issues[0].fatal and "complete target catalogue" in issues[0].message
    marker = (await db.execute(select(
        Role.domain_privileges_initialized_at, Role.functional_isolation_initialized_at,
    ).where(Role.id == role.id))).one()
    assert tuple(marker) == (None, None)
    grants = select(Privilege.code).join(RolePrivilege).where(RolePrivilege.role_id == role.id)
    assert set(await db.scalars(grants)) == {"PARAMS_EDIT"}
    db.add(Privilege(code="LANGUAGE_CONFIG_EDIT"))
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, EMPTY)
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.APPLIED]
    assert {"DREAM_EDIT", "LANGUAGE_CONFIG_EDIT"} <= set(await db.scalars(grants))
