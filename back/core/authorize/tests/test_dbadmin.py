import pytest
from sqlalchemy import text

from core.authorize.dbadmin import register_dbadmin
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_datasets


@pytest.mark.asyncio
async def test_dbadmin_repairs_admin_grants_without_touching_other_roles(committed_database):
    async with committed_database.begin() as session:
        role = await session.scalar(text("UPDATE public.roles SET display_name = 'old label' WHERE code = 'admin' RETURNING id"))
        privilege = await session.scalar(text("SELECT privilege_id FROM public.role_privileges WHERE role_id = :role ORDER BY privilege_id LIMIT 1"), {"role": role})
        assert role is not None and privilege is not None
        await session.execute(text("DELETE FROM public.role_privileges WHERE role_id = :role AND privilege_id = :privilege"), {
            "role": role, "privilege": privilege,
        })
        other = await session.scalar(text("INSERT INTO public.roles(code, display_name) VALUES ('synthetic_role', 'Custom name') RETURNING id"))
        await session.execute(text("INSERT INTO public.role_privileges VALUES (:role, :privilege)"), {
            "role": other, "privilege": privilege,
        })
    registry = DbAdminRegistry()
    register_dbadmin(registry)

    async def evidence():
        async with committed_database() as session:
            roles = (await session.execute(text("""
                SELECT id, display_name, xmin::text FROM public.roles WHERE id IN (:role, :other) ORDER BY id
            """), {"role": role, "other": other})).all()
            grants = (await session.execute(text("""
                SELECT role_id, privilege_id, xmin::text FROM public.role_privileges
                WHERE role_id IN (:role, :other) ORDER BY role_id, privilege_id
            """), {"role": role, "other": other})).all()
            return roles, grants

    assert not await run_datasets(registry)
    repaired = await evidence()
    assert {row[0]: row[1] for row in repaired[0]} == {role: "role.admin", other: "Custom name"}
    assert (role, privilege) in {(row[0], row[1]) for row in repaired[1]}
    assert [row[1] for row in repaired[1] if row[0] == other] == [privilege]
    assert not await run_datasets(registry)
    assert await evidence() == repaired
