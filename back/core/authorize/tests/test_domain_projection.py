"""Preserve legacy capabilities once, without restoring later revocations."""

import pytest
from sqlalchemy import delete, select, text, update

from core.authorize.dbadmin import register_dbadmin
from core.authorize.models import Privilege, Role, RolePrivilege
from core.dbadmin import DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.actions import run_actions, stage_actions


EXPECTED = {
    "MEMORY_ACCESS": {"CONTACT_ACCESS", "FILE_ACCESS", "FILE_INDEX_ACCESS"},
    "MEMORY_EDIT": {"CONTACT_EDIT", "FILE_EDIT", "FILE_INDEX_RUN"},
    "MEMORY_ADMIN": {"CONTACT_ACCESS"},
    "TASK_ACCESS": {"CONVERSATION_ACCESS", "VOICE_HISTORY_ACCESS", "LLM_CALL_ACCESS", "DASHBOARD_ACCESS", "DREAM_ACCESS"},
    "TASK_EDIT": {"CONVERSATION_CONTROL", "VOICE_HISTORY_CONTROL", "LLM_CALL_CONTROL", "DASHBOARD_ACCESS"},
    "CONNECTION_ACCESS": {"PERMISSION_ACCESS"},
    "CONNECTION_EDIT": {"PERMISSION_ACCESS", "PERMISSION_DECIDE", "PERMISSION_REVOKE"},
    "LLM_PROVIDER_ACCESS": {"LLM_MODEL_ACCESS"},
    "LLM_PROVIDER_EDIT": {"LLM_MODEL_EDIT"},
    "PARAMS_ACCESS": {"LLM_PROFILE_ACCESS", "HARNESS_CONFIG_ACCESS"},
    "PARAMS_EDIT": {"LLM_PROFILE_EDIT", "HARNESS_CONFIG_EDIT", "DREAM_EDIT"},
}
DOMAIN = SchemaTransitionSet(added_columns=frozenset({"roles.domain_privileges_initialized_at"}))
EMPTY = SchemaTransitionSet()


@pytest.mark.asyncio
async def test_projects_existing_roles_once_and_keeps_new_roles_explicit(dbadmin_db):
    db = dbadmin_db
    privileges = {row.code: row for row in await db.scalars(select(Privilege))}
    roles = [
        Role(code=f"synthetic-split-{source}", privileges=[privileges[source]])
        for source in EXPECTED
    ]
    new_role = Role(code="synthetic-explicit-role", privileges=[privileges["MEMORY_EDIT"]])
    db.add_all([*roles, new_role])
    await db.flush()
    role_ids = [role.id for role in roles]
    await db.execute(
        update(Role).where(Role.id.in_(role_ids)).values(domain_privileges_initialized_at=None)
    )
    await db.commit()
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    assert await run_actions(registry, DbAdminPhase.AFTER_DATASET, EMPTY) == ((), ())
    await stage_actions(registry, DOMAIN)
    # Journal admission must survive the loss of the triggering delta.
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, EMPTY)
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.APPLIED]
    assert not await db.scalar(select(Role.id).where(
        Role.id.in_(role_ids), Role.domain_privileges_initialized_at.is_(None)
    ).limit(1))
    for role, (source, targets) in zip(roles, EXPECTED.items(), strict=True):
        actual = set(
            await db.scalars(
                select(Privilege.code).join(RolePrivilege).where(RolePrivilege.role_id == role.id)
            )
        )
        assert actual == {source, *targets}
    assert set(
        await db.scalars(
            select(Privilege.code).join(RolePrivilege).where(RolePrivilege.role_id == new_role.id)
        )
    ) == {"MEMORY_EDIT"}
    removed = privileges["CONTACT_ACCESS"].id
    await db.execute(
        delete(RolePrivilege).where(
            RolePrivilege.role_id == roles[0].id, RolePrivilege.privilege_id == removed
        )
    )
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, DOMAIN)
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.ALREADY_SATISFIED]
    assert (
        await db.scalar(
            select(RolePrivilege.role_id).where(
                RolePrivilege.role_id == roles[0].id, RolePrivilege.privilege_id == removed
            )
        )
        is None
    )


@pytest.mark.asyncio
async def test_projection_grants_and_marker_roll_back_together(dbadmin_db):
    db = dbadmin_db
    source = await db.scalar(select(Privilege).where(Privilege.code == "CONNECTION_EDIT"))
    role = Role(code="synthetic-rollback-role", privileges=[source])
    db.add(role)
    await db.flush()
    role_id = role.id
    await db.execute(
        update(Role).where(Role.id == role_id).values(domain_privileges_initialized_at=None)
    )
    await db.execute(text("""
        CREATE FUNCTION public.fail_role_projection() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF OLD.code = 'synthetic-rollback-role' THEN RAISE EXCEPTION 'Synthetic interruption'; END IF;
            RETURN NEW;
        END
        $$
    """))
    await db.execute(text("""
        CREATE TRIGGER reject_test_role_projection BEFORE UPDATE OF domain_privileges_initialized_at
        ON public.roles FOR EACH ROW EXECUTE FUNCTION public.fail_role_projection()
    """))
    await db.commit()
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    await stage_actions(registry, DOMAIN)
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, EMPTY)
    assert [result.status for result in results] == [DbAdminActionStatus.FAILED]
    assert len(issues) == 1 and issues[0].fatal and "P0001" in issues[0].message
    assert (
        await db.scalar(select(Role.domain_privileges_initialized_at).where(Role.id == role_id))
        is None
    )
    assert set(
        await db.scalars(
            select(Privilege.code).join(RolePrivilege).where(RolePrivilege.role_id == role_id)
        )
    ) == {"CONNECTION_EDIT"}
    await db.execute(text("DROP TRIGGER reject_test_role_projection ON public.roles"))
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, EMPTY)
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.APPLIED]
