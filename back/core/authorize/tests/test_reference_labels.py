import json
import subprocess
from pathlib import Path

import pytest
from sqlalchemy import select, text

from core.authorize import ADMIN_ROLE_DISPLAY_NAME, Privileges
from core.authorize.dbadmin import register_dbadmin
from core.authorize.models import Privilege, PrivilegeList, Role, RolePrivilege
from core.authorize.privilege_service import PrivilegeService
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_datasets
from modules import MODULES


def test_bundled_authorization_labels_are_frontend_translation_keys() -> None:
    privileges = PrivilegeService().get_code_privileges()

    assert privileges
    assert ADMIN_ROLE_DISPLAY_NAME == "role.admin"
    assert {
        code: label
        for code, label in privileges.items()
        if label != f"privilege.{code}"
    } == {}
    frame = subprocess.run(
        ["/usr/local/bin/galaris-runtime", "dbadmin-authorization-catalogue"],
        stdin=subprocess.DEVNULL, capture_output=True, check=True, timeout=5,
    )
    assert json.loads(frame.stdout) == privileges
    assert {name: value for name, value in vars(Privileges).items() if name.isupper()} == {
        code: code for code in privileges
    }
    manifest = Path(__file__).resolve().parents[1] / "privileges.catalog"
    owners = {
        line.split()[0] for line in manifest.read_text(encoding="utf-8").splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    }
    assert owners <= set(MODULES)


@pytest.mark.asyncio
async def test_retired_privileges_cascade_grants_without_removing_roles_or_lists(committed_database) -> None:
    async with committed_database.begin() as db:
        group = PrivilegeList(display_name="Synthetic privilege group")
        retired = Privilege(code="SYNTHETIC_RETIRED_PRIVILEGE", privilege_list=group)
        retained = await db.scalar(select(Privilege).where(Privilege.code == Privileges.CONTACT_ACCESS))
        assert retained is not None
        retained.privilege_list = group
        retained.display_name = "Synthetic outdated label"
        roles = [Role(code=f"synthetic-role-{index}", privileges=[retired, retained]) for index in range(2)]
        db.add_all(roles)
        await db.flush()
        retired_id, retained_id, group_id = retired.id, retained.id, group.id
        role_ids = {role.id for role in roles}
    registry = DbAdminRegistry()
    register_dbadmin(registry)

    async def verify() -> str:
        async with committed_database() as db:
            assert await db.scalar(select(Privilege.id).where(Privilege.id == retired_id)) is None
            assert list(await db.scalars(select(RolePrivilege.role_id).where(RolePrivilege.privilege_id == retired_id))) == []
            assert set(await db.scalars(select(RolePrivilege.role_id).where(
                RolePrivilege.privilege_id == retained_id, RolePrivilege.role_id.in_(role_ids),
            ))) == role_ids
            assert set(await db.scalars(select(Role.id).where(Role.id.in_(role_ids)))) == role_ids
            assert await db.scalar(select(PrivilegeList.id).where(PrivilegeList.id == group_id)) == group_id
            label, category, revision = (await db.execute(text("""
                SELECT display_name, privilege_list_id, xmin::text FROM public.privileges WHERE id = :id
            """), {"id": retained_id})).one()
            assert (label, category) == ("privilege.CONTACT_ACCESS", group_id)
            return str(revision)

    assert not await run_datasets(registry)
    repaired = await verify()
    assert not await run_datasets(registry)
    assert await verify() == repaired
