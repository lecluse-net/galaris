"""An in-place PostgreSQL rename retains identities, credentials and delegation."""

import pytest
from sqlalchemy import text
from app.agent.models import Agent, Title
from app.connection import Connection, ConnectionParam, ServiceFunctionState

from app.services.naming_migration import rename_services, service_names_complete, needs_service_names
from core.dbadmin import SchemaTransitionSet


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
