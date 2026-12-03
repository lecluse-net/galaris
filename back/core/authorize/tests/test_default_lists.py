"""Default categories initialize once; subsequent organization belongs to admins."""

from uuid import uuid4

import pytest
import pytest_asyncio
from httpx import ASGITransport, AsyncClient
from sqlalchemy import delete, select, text, update

from core.authorize.dbadmin import register_dbadmin
from core.authorize.models import Assignment, Privilege, PrivilegeList, PrivilegeListDefault, Role, RolePrivilege
from core.database import get_db_session
from core.database import middleware as database_middleware
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_datasets

from core.user import UserModel
from core.user.auth_service import create_access_token
from main import app


async def actor(codes):
    async with get_db_session() as db:
        user = UserModel(email=f"category-{uuid4()}@example.test", hashed_password="unused", is_active=True)
        grants = list(await db.scalars(select(Privilege).where(Privilege.code.in_(codes))))
        role = Role(code=f"category-role-{uuid4()}", privileges=grants)
        db.add_all([user, role])
        await db.flush()
        db.add(Assignment(user_id=user.id, role_id=role.id))
        token = create_access_token({"sub": user.email, "user_id": user.id, "role_id": role.id})
        return {"Authorization": f"Bearer {token}"}, user.id


FIRST_CATEGORY = "authorize.privilegeLists.defaults.functionalSettings"


async def synchronize():
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    return await run_datasets(registry)


@pytest_asyncio.fixture
async def category_client(committed_database, monkeypatch):
    """Expose committed HTTP edits to the DbAdmin process on its own connection."""
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with AsyncClient(transport=ASGITransport(app=app), base_url="http://localhost") as client:
        yield client


async def reset_defaults(db):
    await db.execute(update(Privilege).values(privilege_list_id=None))
    await db.execute(delete(PrivilegeList))
    await db.execute(delete(PrivilegeListDefault))


@pytest.mark.asyncio
async def test_installation_assigns_defaults_and_repeated_sync_preserves_admin_changes(dbadmin_db):
    db = dbadmin_db
    await reset_defaults(db)
    await db.commit()
    assert not await synchronize()
    categories = {item.display_name: item for item in await db.scalars(select(PrivilegeList))}
    assignments = dict((await db.execute(select(Privilege.code, Privilege.privilege_list_id))).all())
    unassigned = sorted(code for code, category_id in assignments.items() if category_id is None)
    assert unassigned == []
    assert len(categories) == 15
    assert all(category.translation_key == category.display_name for category in categories.values())
    receipt_fields = select(PrivilegeListDefault.code, PrivilegeListDefault.initialized_at)
    receipts = dict((await db.execute(receipt_fields)).all())
    assert len(receipts) == len(categories) and all(receipts.values())
    assert assignments["LANGUAGE_CONFIG_ACCESS"] == categories[FIRST_CATEGORY].id
    assert assignments["MAIL_ACCESS"] == categories["authorize.privilegeLists.defaults.mailCalendars"].id
    assert assignments["LLM_BUDGET_EDIT_OWN"] == categories["authorize.privilegeLists.defaults.administration"].id

    category = categories[FIRST_CATEGORY]
    category.display_name = "Synthetic customized category"
    await db.execute(update(Privilege).where(Privilege.code == "TASK_ACCESS").values(privilege_list_id=category.id))
    await db.execute(update(Privilege).where(Privilege.code == "GOAL_ACCESS").values(privilege_list_id=None))
    await db.commit()
    assert not await synchronize()
    assert await db.scalar(select(PrivilegeList.display_name).where(
        PrivilegeList.id == category.id,
    )) == "Synthetic customized category"
    assert await db.scalar(select(Privilege.privilege_list_id).where(Privilege.code == "TASK_ACCESS")) == category.id
    assert await db.scalar(select(Privilege.privilege_list_id).where(Privilege.code == "GOAL_ACCESS")) is None
    assert dict((await db.execute(receipt_fields)).all()) == receipts


@pytest.mark.asyncio
@pytest.mark.parametrize("existing_plugins_category", [False, True])
async def test_upgrade_groups_only_plugin_privileges_once(dbadmin_db, existing_plugins_category):
    db = dbadmin_db
    plugins_key = "authorize.privilegeLists.defaults.plugins"
    await db.execute(delete(PrivilegeList).where(PrivilegeList.display_name == plugins_key))
    await db.execute(delete(PrivilegeListDefault).where(PrivilegeListDefault.code == "plugins"))
    administration_id = await db.scalar(
        select(PrivilegeList.id).where(PrivilegeList.display_name == "authorize.privilegeLists.defaults.administration")
    )
    assert administration_id is not None
    custom = PrivilegeList(display_name="Synthetic custom category")
    existing = PrivilegeList(display_name="Plugins") if existing_plugins_category else None
    db.add(custom)
    if existing is not None:
        db.add(existing)
    await db.flush()
    await db.execute(update(Privilege).where(Privilege.code == "PLUGIN_ACCESS").values(privilege_list_id=administration_id))
    await db.execute(update(Privilege).where(Privilege.code == "PLUGIN_EDIT").values(privilege_list_id=custom.id))
    if existing is not None:
        await db.execute(update(Privilege).where(Privilege.code == "TASK_ACCESS").values(privilege_list_id=existing.id))
    assignments_query = select(Privilege.code, Privilege.privilege_list_id)
    grants_query = select(RolePrivilege.role_id, RolePrivilege.privilege_id)
    before = dict((await db.execute(assignments_query)).all())
    grants_before = set((await db.execute(grants_query)).all())

    await db.commit()
    assert not await synchronize()
    plugins = await db.scalar(select(PrivilegeList).where(PrivilegeList.translation_key == plugins_key))
    assert plugins is not None
    if existing is not None:
        assert plugins.id == existing.id
    assert dict((await db.execute(assignments_query)).all()) == {
        **before,
        "PLUGIN_ACCESS": plugins.id,
        "PLUGIN_EDIT": plugins.id,
    }
    assert set((await db.execute(grants_query)).all()) == grants_before

    await db.execute(update(Privilege).where(Privilege.code == "PLUGIN_ACCESS").values(privilege_list_id=custom.id))
    await db.execute(delete(PrivilegeList).where(PrivilegeList.id == plugins.id))
    await db.commit()
    assert not await synchronize()
    assert await db.scalar(select(PrivilegeList.id).where(PrivilegeList.translation_key == plugins_key)) is None
    assignments = dict((await db.execute(assignments_query)).all())
    assert assignments["PLUGIN_ACCESS"] == custom.id
    assert assignments["PLUGIN_EDIT"] is None


@pytest.mark.asyncio
async def test_existing_categories_are_adopted_without_moving_custom_assignments(dbadmin_db):
    db = dbadmin_db
    await reset_defaults(db)
    existing = PrivilegeList(display_name="Réglages par fonction")
    custom = PrivilegeList(display_name="Synthetic custom organization")
    db.add_all([existing, custom])
    await db.flush()
    existing_id = existing.id
    await db.execute(update(Privilege).where(Privilege.code == "PARAMS_ACCESS").values(privilege_list_id=custom.id))
    await db.execute(update(Privilege).where(Privilege.code == "GOAL_ACCESS").values(privilege_list_id=existing_id))
    await db.commit()
    assert not await synchronize()
    assert await db.scalar(select(PrivilegeList.id).where(PrivilegeList.display_name == FIRST_CATEGORY)) == existing_id
    assert await db.scalar(select(Privilege.privilege_list_id).where(Privilege.code == "PARAMS_ACCESS")) == custom.id
    assert await db.scalar(select(Privilege.privilege_list_id).where(Privilege.code == "GOAL_ACCESS")) == existing_id
    assert await db.scalar(select(PrivilegeList.display_name).where(PrivilegeList.id == custom.id)) == custom.display_name


@pytest.mark.asyncio
async def test_initialization_failure_rolls_back_categories_assignments_and_receipts(dbadmin_db):
    db = dbadmin_db
    await reset_defaults(db)
    await db.execute(text("""
        CREATE FUNCTION public.fail_privilege_category_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF NEW.code = 'usersAccess' THEN RAISE EXCEPTION 'Synthetic initialization failure'; END IF;
            RETURN NEW;
        END
        $$
    """))
    await db.execute(text("""
        CREATE TRIGGER reject_test_category_receipt BEFORE UPDATE OF initialized_at
        ON public.privilege_list_defaults FOR EACH ROW EXECUTE FUNCTION public.fail_privilege_category_receipt()
    """))
    await db.commit()
    issues = await synchronize()
    assert len(issues) == 1 and issues[0].object_name == "core.authorize.default_privilege_lists"
    assert issues[0].fatal and "P0001" in issues[0].message
    assert list(await db.scalars(select(PrivilegeList.id))) == []
    assert list(await db.scalars(select(PrivilegeListDefault.id))) == []
    assert set(await db.scalars(select(Privilege.privilege_list_id))) == {None}
    await db.execute(text("DROP TRIGGER reject_test_category_receipt ON public.privilege_list_defaults"))
    await db.commit()
    assert not await synchronize()
    assert len((await db.scalars(select(PrivilegeListDefault.id))).all()) == 15


@pytest.mark.asyncio
async def test_role_editor_catalogue_and_privilege_changes(client):
    manager, _ = await actor(["MANAGE_ROLE"])
    reader, _ = await actor(["READ_ROLE"])
    unrelated, _ = await actor([])
    async with get_db_session() as db:
        privilege = Privilege(code=f"ROLE_EDITOR_{uuid4().hex.upper()}")
        db.add(privilege)
        await db.flush()
        privilege_id = privilege.id

    catalogue_path = "/api/authorize/privileges"
    assert (await client.get(catalogue_path, headers=unrelated)).status_code == 403
    catalogue = await client.get(catalogue_path, headers=reader)
    assert catalogue.status_code == 200
    assert any(item["id"] == privilege_id and item["privilege_list_id"] is None for item in catalogue.json())

    role = await client.post("/api/authorize/roles", headers=manager, json={"code": f"ROLE_EDITOR_{uuid4().hex.upper()}"})
    assert role.status_code == 201
    role_path = f"/api/authorize/roles/{role.json()['id']}"
    grants_path = f"{role_path}/privileges"
    payload = {"privilege_ids": [privilege_id]}
    assert (await client.post(grants_path, headers=reader, json=payload)).status_code == 403
    assert (await client.post(grants_path, headers=manager, json=payload)).status_code == 200
    saved = await client.get(role_path, headers=reader)
    assert [item["id"] for item in saved.json()["privileges"]] == [privilege_id]

    assert (await client.request("DELETE", grants_path, headers=reader, json=payload)).status_code == 403
    assert (await client.request("DELETE", grants_path, headers=manager, json=payload)).status_code == 200
    saved = await client.get(role_path, headers=reader)
    assert saved.json()["privileges"] == []


@pytest.mark.asyncio
async def test_admin_can_delete_a_default_without_recreation_or_reassignment(category_client):
    client = category_client
    reader, _ = await actor(["READ_PRIVILEGE"])
    admin, _ = await actor(["MANAGE_PRIVILEGE"])
    listed = await client.get("/api/authorize/privilege-lists", headers=reader)
    assert listed.status_code == 200
    category = next(item for item in listed.json() if item["display_name"] == FIRST_CATEGORY)
    async with get_db_session() as db:
        formerly_assigned = tuple(await db.scalars(select(Privilege.code).where(
            Privilege.privilege_list_id == category["id"],
        )))
    assert formerly_assigned
    endpoint = f"/api/authorize/privilege-lists/{category['id']}"
    assert (await client.delete(endpoint, headers=reader)).status_code == 403
    assert (await client.delete(endpoint, headers=admin)).status_code == 204

    assert not await synchronize()
    async with get_db_session() as db:
        assert await db.scalar(select(PrivilegeList.id).where(PrivilegeList.display_name == FIRST_CATEGORY)) is None
        assert set(await db.scalars(select(Privilege.privilege_list_id).where(Privilege.code.in_(formerly_assigned)))) == {None}
    assert (await client.delete(endpoint, headers=admin)).status_code == 404

    # Reusing the software's literal key is still a user-created label.
    recreated = await client.post("/api/authorize/privilege-lists", headers=admin, json={"display_name": FIRST_CATEGORY})
    assert recreated.status_code == 201
    assert recreated.json()["translation_key"] is None


@pytest.mark.asyncio
async def test_renaming_a_default_turns_its_label_into_user_text(category_client):
    client = category_client
    admin, _ = await actor(["MANAGE_PRIVILEGE"])
    listed = (await client.get("/api/authorize/privilege-lists", headers=admin)).json()
    category = next(item for item in listed if item["display_name"] == FIRST_CATEGORY)
    endpoint = f"/api/authorize/privilege-lists/{category['id']}"
    unchanged = await client.put(endpoint, headers=admin, json={"display_name": category["display_name"]})
    assert unchanged.status_code == 200
    assert unchanged.json()["translation_key"] == category["display_name"]
    renamed = await client.put(endpoint, headers=admin, json={"display_name": "Synthetic renamed default"})
    assert renamed.status_code == 200
    assert renamed.json()["translation_key"] is None
    assert not await synchronize()
    updated = (await client.get("/api/authorize/privilege-lists", headers=admin)).json()
    assert next(item for item in updated if item["id"] == category["id"])["display_name"] == "Synthetic renamed default"
