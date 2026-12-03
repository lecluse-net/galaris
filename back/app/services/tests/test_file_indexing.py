"""Administrator indexing preferences preserve integrated definitions and provider limits."""

import asyncio
import json

import pytest
from sqlalchemy import select, text

from app.services import service
from app.services.dbadmin import datasets
from app.services.contracts import FILE_INDEXING_PARAM, MANAGEMENT_SCOPE_PARAM
from app.services.protocols import protocol_parameters
from app.services.schemas import ServiceGlobalParamsUpdate
from app.services.models import Service
from app.services.projections import to_public
from core.database import NativePostgresError, run_postgres_command
from core.dbadmin import reconcile_dataset
from core.native_runtime import RuntimeFeature, runtime_binary


async def converge_parameters():
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    receipt = await run_postgres_command(binary, "dbadmin-run-native-data",
        {"key": "app.services.standard_params"}, timeout=30)
    frames = [json.loads(line) for line in receipt.splitlines()]
    assert frames[-1]["kind"] == "reconciler"
    assert all(frame["kind"] == "progress" for frame in frames[:-1])


def setting(value, forced=False):
    return ServiceGlobalParamsUpdate.model_validate({"params": {FILE_INDEXING_PARAM: {"value": value, "forced": forced}}})


@pytest.mark.asyncio
async def test_console_indexing_preference_survives_integrated_sync(dbadmin_db):
    db = dbadmin_db
    console = await db.scalar(select(Service).where(Service.code == "console"))
    assert to_public(console).global_params[FILE_INDEXING_PARAM].value == "known_uris"
    original_config = dict(console.file_share_config)
    changed = await service.update_global_params(console.id, setting("known_uris"))
    assert to_public(changed).global_params[FILE_INDEXING_PARAM].value == "known_uris"
    assert [option.value for option in to_public(changed).connection_schema.params[FILE_INDEXING_PARAM].options] == ["excluded", "known_uris"]
    with pytest.raises(ValueError):
        await service.update_global_params(console.id, setting("recursive"))
    for dataset in datasets():
        await reconcile_dataset(db, dataset)
    await db.refresh(console)
    assert to_public(console).global_params[FILE_INDEXING_PARAM].value == "known_uris"
    assert console.file_share_config == original_config
    await service.update_global_params(console.id, setting("excluded"))
    for dataset in datasets():
        await reconcile_dataset(db, dataset)
    await db.commit()
    await converge_parameters()
    await db.refresh(console)
    assert to_public(console).global_params[FILE_INDEXING_PARAM].value == "excluded"


@pytest.mark.asyncio
@pytest.mark.parametrize("config,allowed", [
    (None, []),
    ({"service": "mail", "base_url": ""}, []),
    ({"service": "affine", "base_url": ""}, ["excluded", "known_uris"]),
    ({"service": "grav", "base_url": ""}, []),
    ({"service": "nextcloud", "base_url": ""}, ["excluded", "known_uris", "recursive"]),
    ({"service": "samba", "base_url": ""}, ["excluded", "known_uris", "recursive"]),
])
async def test_provider_limits_apply_to_custom_service_codes(db, config, allowed):
    tool = Service(code="synthetic-indexed-files", label="Synthetic files",
                file_share_config=config, messenger_config={"service": "matrix"})
    db.add(tool)
    await db.flush()
    definition = to_public(tool).connection_schema.params.get(FILE_INDEXING_PARAM)
    assert ([option.value for option in definition.options] if definition else []) == allowed
    if definition:
        assert definition.default == "known_uris"
    for mode in ("known_uris", "recursive"):
        if mode in allowed:
            await service.update_global_params(tool.id, setting(mode))
            assert to_public(tool).global_params[FILE_INDEXING_PARAM].value == mode
        else:
            with pytest.raises(ValueError):
                await service.update_global_params(tool.id, setting(mode))


@pytest.mark.asyncio
async def test_existing_mail_provider_gets_indexing_default_and_keeps_administrator_override(dbadmin_db):
    db = dbadmin_db
    tool = Service(code="synthetic-mail-indexing", label="Synthetic Mail", mail_config={})
    db.add(tool)
    await db.commit()
    await converge_parameters()
    await db.refresh(tool)
    assert to_public(tool).global_params[FILE_INDEXING_PARAM].value == "known_uris"

    await service.update_global_params(tool.id, setting("excluded"))
    await db.commit()
    await converge_parameters()
    await db.refresh(tool)
    assert to_public(tool).global_params[FILE_INDEXING_PARAM].value == "excluded"


@pytest.mark.asyncio
async def test_missing_tool_is_not_created_by_preference(db):
    assert await service.update_global_params(999999999, setting("excluded")) is None


@pytest.mark.asyncio
async def test_http_indexing_preference_requires_tool_management(client):
    credentials = {"email": "indexing-admin@example.com", "password": "synthetic-indexing-password"}
    assert (await client.post("/api/auth/register", json=credentials)).status_code == 201
    login = await client.post("/api/auth/login-json", json=credentials)
    assert login.status_code == 200
    headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
    listed = await client.get("/api/services", headers=headers)
    assert listed.status_code == 200
    console = next(tool for tool in listed.json() if tool["code"] == "console")
    path = f"/api/services/{console['id']}/global-params"
    changed = await client.put(path, headers=headers, json=setting("known_uris").model_dump())
    assert changed.status_code == 200
    assert changed.json()["params"][FILE_INDEXING_PARAM]["value"] == "known_uris"
    assert (await client.put(path, headers=headers, json=setting("recursive").model_dump())).status_code == 422
    assert (await client.put(path, json=setting("excluded").model_dump())).status_code == 401
    reader = {"email": "indexing-reader@example.com", "password": "synthetic-reader-password"}
    assert (await client.post("/api/auth/users", headers=headers, json=reader)).status_code == 201
    login = await client.post("/api/auth/login-json", json=reader)
    assert login.status_code == 200
    reader_headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
    assert (await client.put(path, headers=reader_headers, json=setting("excluded").model_dump())).status_code == 403
    # Switching browser accounts revokes the previous web session; open a new admin session.
    login = await client.post("/api/auth/login-json", json=credentials)
    assert login.status_code == 200
    headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
    reopened = await client.get(f"/api/services/{console['id']}", headers=headers)
    assert reopened.json()["global_params"][FILE_INDEXING_PARAM]["value"] == "known_uris"


@pytest.mark.asyncio
async def test_standard_indexing_local_global_forced_and_default_resolution(db):
    from app.agent import Agent
    from app.agent.models import Title
    from app.connection import Connection
    from app.connection import connection_service
    from app.connection.facade import effective_param_value_expression
    from app.file_share.file_share_service import effective_file_indexing_mode

    title = Title(label="Synthetic indexing fixture", gender="X")
    db.add(title)
    await db.flush()
    agents = [Agent(title_id=title.id, code=f"indexing-agent-{i}", first_name="Synthetic",
                    last_name=f"Indexing {i}", agent_driver="internal") for i in range(2)]
    db.add_all(agents)
    await db.flush()
    tool = await db.scalar(select(Service).where(Service.code == "console"))
    local, inherited = [Connection(agent_id=agent.id, service_id=tool.id) for agent in agents]
    db.add_all([local, inherited])
    await db.flush()
    expression = effective_param_value_expression(Service.global_params, Service.connection_schema, Connection.id, FILE_INDEXING_PARAM)

    async def values():
        return dict((await db.execute(select(Connection.id, expression).join(Service).where(Connection.service_id == tool.id))).all())

    await connection_service.set_params_bulk(local.id, {FILE_INDEXING_PARAM: "excluded"})
    assert await values() == {local.id: "excluded", inherited.id: "known_uris"}
    assert (await connection_service.get_params_as_dict(local))[1][FILE_INDEXING_PARAM] == "excluded"
    assert (await connection_service.get_params_as_dict(inherited))[1][FILE_INDEXING_PARAM] == "known_uris"
    assert await effective_file_indexing_mode(agents[0].id, "console") == "excluded"
    assert await effective_file_indexing_mode(agents[1].id, "console") == "known_uris"
    with pytest.raises(ValueError):
        await connection_service.set_params_bulk(local.id, {FILE_INDEXING_PARAM: "recursive"})
    await service.update_global_params(tool.id, setting("known_uris", forced=True))
    assert set((await values()).values()) == {"known_uris"}
    assert (await connection_service.get_params_as_dict(local))[1][FILE_INDEXING_PARAM] == "known_uris"
    assert await effective_file_indexing_mode(agents[0].id, "console") == "known_uris"
    local.active = False
    await db.flush()
    assert await effective_file_indexing_mode(agents[0].id, "console") == "excluded"
    local.active = True
    await db.flush()
    with pytest.raises(ValueError):
        await connection_service.set_params_bulk(local.id, {FILE_INDEXING_PARAM: "excluded"})
    await service.update_global_params(tool.id, ServiceGlobalParamsUpdate.model_validate({"params": {FILE_INDEXING_PARAM: {"clear": True}}}))
    await connection_service.set_params_bulk(local.id, {FILE_INDEXING_PARAM: None})
    assert set((await values()).values()) == {"known_uris"}


@pytest.mark.asyncio
async def test_legacy_preferences_backfill_once_without_overwriting_standard_values(dbadmin_db):
    db = dbadmin_db
    console = await db.scalar(select(Service).where(Service.code == "console"))
    console.file_indexing_mode = "known_uris"
    console.global_params = {name: entry for name, entry in console.global_params.items() if name != FILE_INDEXING_PARAM}
    custom = Service(code="synthetic-legacy-share", label="Synthetic legacy share",
        file_share_config={"service": "nextcloud", "base_url": ""}, file_indexing_mode="recursive",
        connection_schema={"params": {"note": {"type": "string", "label": "Custom note"}}},
        global_params={"note": {"value": "Preserved value", "forced": True}})
    db.add(custom)
    await db.flush()
    for dataset in datasets():
        await reconcile_dataset(db, dataset)
    await db.commit()
    await converge_parameters()
    await db.refresh(console)
    await db.refresh(custom)
    assert console.global_params[FILE_INDEXING_PARAM]["value"] == "known_uris"
    assert custom.global_params[FILE_INDEXING_PARAM]["value"] == "recursive"
    assert custom.global_params["note"] == {"value": "Preserved value", "forced": True}
    assert custom.connection_schema["params"]["note"]["label"] == "Custom note"
    await service.update_global_params(console.id, setting("excluded"))
    await service.update_global_params(custom.id, setting("known_uris", forced=True))
    await db.commit()
    await converge_parameters()
    await db.refresh(console)
    await db.refresh(custom)
    for dataset in datasets():
        await reconcile_dataset(db, dataset)
    assert console.global_params[FILE_INDEXING_PARAM]["value"] == "excluded"
    assert custom.global_params[FILE_INDEXING_PARAM] == {"value": "known_uris", "forced": True}


@pytest.mark.asyncio
async def test_parameter_reconciliation_preserves_shared_secrets_and_rolls_back_until_repaired(dbadmin_db):
    db = dbadmin_db
    calendar = protocol_parameters("calendar")
    opaque_number = 31415926535897932384626433832795
    tool = Service(code="synthetic-shared-service-parameters", label="Synthetic shared settings",
        connection_schema={"vendor_metadata": {"number": opaque_number}, "params": {
            **calendar, "mcp_bearer": {"type": "string"}, "note": {"type": "string", "default": "safe default"},
            "rest_url": {"type": "string"}, "legacy_bool": {"type": "boolean", "default": True},
        }},
        global_params={"password": {"value": "synthetic-opaque-password", "forced": True},
            "rest_url": {"value": "https://api.example.test", "forced": False}, "opaque_extension": None,
            "vendor_metadata": {"number": opaque_number}},
        rest_config={"base_url": "${connection:rest_url}", "auth": {"type": "basic", "login_param": "username"}},
        mcp_config={"type": "http", "auth": {"type": "bearer", "param": "mcp_bearer"}},
        listener_config={"connection_key": "${connection:client_secret}"},
        messenger_config={"service": "matrix"}, file_share_config={"service": "samba"},
        file_indexing_mode="recursive")
    broken = Service(code="synthetic-unsafe-auth-shape", label="Synthetic damaged Service",
        mcp_config={"type": "http", "auth": "SYNTHETIC_VALUE_NOT_FOR_DIAGNOSTICS"})
    db.add_all([tool, broken])
    await db.flush()
    historical = (tool.connection_schema, tool.global_params, tool.updated_at)
    await db.commit()

    with pytest.raises(NativePostgresError, match="invalid saved MCP authentication configuration") as exc:
        await converge_parameters()
    assert "SYNTHETIC_VALUE_NOT_FOR_DIAGNOSTICS" not in str(exc.value)
    await db.refresh(tool)
    assert (tool.connection_schema, tool.global_params, tool.updated_at) == historical

    broken.mcp_config = None
    expected = service.connection_schema_for_service(tool)
    await db.commit()
    await converge_parameters()
    await db.refresh(tool)
    assert tool.connection_schema == expected
    params = tool.connection_schema["params"]
    assert params["mcp_bearer"]["type"] == params["client_secret"]["type"] == params["password"]["type"] == "password"
    assert not params["username"]["builtin"] and not params["password"]["builtin"]
    assert params["client_secret"]["builtin"] and "timezone" not in params
    assert params[MANAGEMENT_SCOPE_PARAM]["default"] == "team"
    assert MANAGEMENT_SCOPE_PARAM not in tool.global_params
    assert tool.global_params["password"] == historical[1]["password"]
    assert tool.global_params["rest_url"] == historical[1]["rest_url"]
    assert tool.global_params["opaque_extension"] is None
    assert tool.global_params["vendor_metadata"] == tool.connection_schema["vendor_metadata"] == {"number": opaque_number}
    assert tool.global_params["legacy_bool"] == {"value": "True", "forced": False}
    assert tool.global_params[FILE_INDEXING_PARAM] == {"value": "recursive", "forced": False}
    stamp = tool.updated_at
    await db.commit()
    await converge_parameters()
    await db.refresh(tool)
    assert tool.updated_at == stamp


@pytest.mark.asyncio
async def test_parameter_reconciliation_retries_instead_of_overwriting_a_concurrent_edit(committed_database):
    async with committed_database.begin() as db:
        tool = Service(code="synthetic-concurrent-parameters", label="Synthetic concurrent settings",
            file_share_config={"service": "nextcloud"}, file_indexing_mode="recursive")
        db.add(tool)
        await db.flush()
        identity = tool.id
    chosen = {"value": "excluded", "forced": True}
    async with committed_database() as editor, committed_database() as observer:
        await editor.execute(text("UPDATE services SET global_params = CAST(:value AS jsonb) WHERE id = :id"),
            {"id": identity, "value": json.dumps({FILE_INDEXING_PARAM: chosen})})
        native = asyncio.create_task(converge_parameters())
        try:
            async with asyncio.timeout(10):
                while not native.done():
                    queued = await observer.scalar(text("""
                        SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                            WHERE application_name = 'galaris-dbadmin' AND datname = current_database()
                              AND wait_event_type = 'Lock' AND cardinality(pg_blocking_pids(pid)) > 0)"""))
                    await observer.rollback()
                    if queued:
                        break
                    await asyncio.sleep(.025)
                assert not native.done(), "Rust must wait for the in-flight write before checking its version"
                await editor.commit()
            with pytest.raises(NativePostgresError, match="changed during parameter reconciliation"):
                await native
        finally:
            await editor.rollback()
            if not native.done():
                await native
    await converge_parameters()
    async with committed_database() as db:
        saved = await db.get(Service, identity)
        assert saved.global_params[FILE_INDEXING_PARAM] == chosen
        assert saved.connection_schema["params"][FILE_INDEXING_PARAM]["default"] == "known_uris"
