"""Verify the independently runnable native schema stage on a blank database."""

import asyncio
import json
import os
from pathlib import Path
from socket import AF_INET, SOCK_STREAM, socket
from uuid import uuid4

import pytest
from httpx import AsyncClient, ConnectError
from sqlalchemy import text
from sqlalchemy.ext.asyncio import create_async_engine

from core.database import engine
from core.settings import settings


async def _native_dbadmin(name: str, command: str, **payload: object) -> tuple[int, bytes, bytes]:
    # The binary can use packaged Atlas, but cannot resolve a Python executable.
    process = await asyncio.create_subprocess_exec(
        "/usr/local/bin/galaris-runtime", command,
        env={**os.environ, "PATH": "/nonexistent"},
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        request = {
            "database": {
                "host": settings.POSTGRES_HOST, "port": settings.POSTGRES_PORT,
                "database": name, "user": settings.POSTGRES_USER, "password": settings.POSTGRES_PASSWORD,
                "statement_timeout_ms": 120_000, "lock_timeout_ms": 10_000,
            },
            **payload,
        }
        async with asyncio.timeout(90):
            out, err = await process.communicate((json.dumps(request) + "\n").encode())
        assert process.returncode is not None
        return process.returncode, out, err
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()


@pytest.mark.asyncio
async def test_native_fresh_schema_serializes_installs_and_refuses_populated_drift() -> None:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB == "test_db"
    name = f"test_native_schema_{uuid4().hex}"
    admin = create_async_engine(engine.url.set(database="postgres"), isolation_level="AUTOCOMMIT")
    database = create_async_engine(engine.url.set(database=name))

    async def initialize(lock_timeout_ms: int = 60_000) -> tuple[int, bytes, bytes]:
        return await _native_dbadmin(
            name, "dbadmin-initialize-schema", lock_timeout_ms=lock_timeout_ms, command_timeout_ms=60_000,
        )

    try:
        async with admin.connect() as connection:
            await connection.execute(text(f'CREATE DATABASE "{name}" TEMPLATE template0'))

        async with database.connect() as connection:
            # The same lock key is used by the currently shipped synchronizer.
            await connection.execute(text("SELECT pg_advisory_lock(6749151842021806167)"))
            status, out, err = await initialize(lock_timeout_ms=50)
            assert status != 0 and not out and b"waiting for the DbAdmin advisory lock" in err
            assert await connection.scalar(text("SELECT to_regclass('public.users') IS NULL"))
            await connection.execute(text("SELECT pg_advisory_unlock(6749151842021806167)"))

        async with database.begin() as connection:
            await connection.execute(text("CREATE TABLE preexisting_fixture (value text)"))
        status, out, err = await initialize()
        assert status != 0 and not out and b"refused changes to an existing database" in err
        async with database.begin() as connection:
            assert await connection.scalar(text(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname IN ('vector', 'pg_trgm'))"
            ))
            await connection.execute(text("DROP TABLE preexisting_fixture"))

        results = await asyncio.gather(initialize(), initialize())
        assert all(status == 0 for status, _, _ in results), results
        assert {json.loads(out)["schema"] for _, out, _ in results} == {"initialized", "current"}

        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT to_regclass('public.dbadmin_runs') IS NOT NULL"))
            await connection.execute(text("CREATE TABLE preserve_fixture (value text NOT NULL)"))
            await connection.execute(text("INSERT INTO preserve_fixture VALUES ('synthetic committed value')"))

        status, out, err = await initialize()
        assert status != 0 and not out and b"refused changes to an existing database" in err
        assert settings.POSTGRES_PASSWORD.encode() not in err
        async with database.connect() as connection:
            assert await connection.scalar(text("SELECT value FROM preserve_fixture")) == "synthetic committed value"
            assert await connection.scalar(text(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname LIKE 'dbadmin_dev_%')"
            ))
    finally:
        await database.dispose()
        async with admin.connect() as connection:
            await connection.execute(text(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'))
        await admin.dispose()


@pytest.mark.asyncio
async def test_empty_document_archive_is_not_a_historical_transfer_receipt() -> None:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB == "test_db"
    name = f"test_native_historical_split_{uuid4().hex}"
    admin = create_async_engine(engine.url.set(database="postgres"), isolation_level="AUTOCOMMIT")
    database = create_async_engine(engine.url.set(database=name))
    try:
        async with admin.connect() as connection:
            await connection.execute(text(f'CREATE DATABASE "{name}" TEMPLATE template0'))
        # Schema-only installation deliberately does not admit fresh actions.
        status, out, error = await _native_dbadmin(
            name, "dbadmin-initialize-schema", lock_timeout_ms=60_000, command_timeout_ms=60_000,
        )
        assert status == 0 and json.loads(out)["schema"] == "initialized", error
        status, out, error = await _native_dbadmin(
            name, "dbadmin-run-native-action", key="app.document.independence_preserve",
            phase="before_expand", delta={"added_tables": ["documents"]},
        )
        assert status == 0 and json.loads(out)["status"] == "applied", error
        async with database.begin() as connection:
            assert await connection.scalar(text(
                "SELECT backed_up AND NOT transferred FROM galaris_migration.document_independence_manifest"
            ))
            assert await connection.scalar(text("SELECT count(*) FROM galaris_migration.document_independence_rows")) == 0
            assert await connection.scalar(text("SELECT count(*) FROM public.documents")) == 0
            assert await connection.scalar(text("SELECT count(*) FROM public.dbadmin_runs")) == 0
            await connection.execute(text("""
                INSERT INTO public.dbadmin_actions (key, phase, checksum, status)
                VALUES ('app.memory.document_split', 'after_expand',
                        'separate-documents-preserve-resource-identities-and-history', 'failed')
            """))

        # Even with an empty verified archive and an accepted legacy checksum,
        # the historical executor must require the canonical transfer receipt.
        status, out, error = await _native_dbadmin(
            name, "dbadmin-run-native-action", key="app.memory.document_split",
            phase="after_expand", delta={},
        )
        assert status == 0, error
        receipt = json.loads(out)
        assert receipt["status"] == "failed"
        assert "canonical Document transfer must complete" in receipt["message"]
        async with database.connect() as connection:
            assert await connection.scalar(text(
                "SELECT NOT transferred FROM galaris_migration.document_independence_manifest"
            ))
            assert await connection.scalar(text(
                "SELECT status FROM dbadmin_actions WHERE key = 'app.memory.document_split'"
            )) == "failed"
    finally:
        await database.dispose()
        async with admin.connect() as connection:
            await connection.execute(text(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'))
        await admin.dispose()


@pytest.mark.asyncio
@pytest.mark.parametrize("interrupted", [False, True])
async def test_native_http_bootstraps_compiled_data_before_binding(interrupted: bool) -> None:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB == "test_db"
    name = f"test_native_bootstrap_{uuid4().hex}"
    admin = create_async_engine(engine.url.set(database="postgres"), isolation_level="AUTOCOMMIT")
    database = create_async_engine(engine.url.set(database=name))
    processes: list[asyncio.subprocess.Process] = []
    with socket(AF_INET, SOCK_STREAM) as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    base_url = f"http://127.0.0.1:{port}"
    ready_url = f"{base_url}/api/health/ready"
    diagnostics = Path("/data/update-diagnostics")
    synthetic_secret = "synthetic-bootstrap-sensitive-936"

    async def start(master_key: str, *, fail_data: bool = False) -> asyncio.subprocess.Process:
        env = {
            **os.environ,
            "APP_ENV": "test", "POSTGRES_DB": name, "ENCRYPTION_MASTER_KEY": master_key,
            "DBADMIN_COMMAND_TIMEOUT_SECONDS": "60", "PATH": "/nonexistent",
            "SYNTHETIC_PROBE_TOKEN": synthetic_secret,
        }
        if fail_data:
            env["GALARIS_DBADMIN_SKILLS_ROOT"] = "/proc/synthetic-unwritable-skills"
        process = await asyncio.create_subprocess_exec(
            "/usr/local/bin/galaris-runtime", "serve-native-http", "--bootstrap-compiled",
            f"127.0.0.1:{port}",
            env=env,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )
        processes.append(process)
        return process

    async def expect_ready(client: AsyncClient, process: asyncio.subprocess.Process) -> None:
        async with asyncio.timeout(90):
            while process.returncode is None:
                try:
                    response = await client.get(ready_url)
                    if response.status_code == 200:
                        return
                except ConnectError:
                    pass
                await asyncio.sleep(0.05)
        _, error = await process.communicate()
        pytest.fail(error.decode())

    async def stop(process: asyncio.subprocess.Process) -> dict:
        process.terminate()
        _, error = await asyncio.wait_for(process.communicate(), 10)
        assert process.returncode == 0, error
        prefix = b"Native DbAdmin bootstrap "
        return json.loads(next(line.removeprefix(prefix) for line in error.splitlines() if line.startswith(prefix)))

    def assert_diagnostic(process: asyncio.subprocess.Process, stage: str, cause: str) -> None:
        paths = list(diagnostics.glob(f"dbadmin-bootstrap-*-{process.pid}.json"))
        assert len(paths) == 1
        raw = paths[0].read_text()
        evidence = json.loads(raw)
        assert synthetic_secret not in raw
        assert evidence["command"] == "serve-native-http --bootstrap-compiled"
        assert evidence["stage"] == stage and evidence["exit_status"] == 1
        assert "bootstrap.rs:" in evidence["location"] and cause in evidence["cause"]

    try:
        async with admin.connect() as connection:
            await connection.execute(text(f'CREATE DATABASE "{name}" TEMPLATE template0'))
        rejected = await start("too-short")
        _, error = await asyncio.wait_for(rejected.communicate(), 10)
        assert rejected.returncode == 1
        assert b"ENCRYPTION_MASTER_KEY" in error and b"too-short" not in error
        rejected_padding = await start("\x1c" * 24 + "too-short")
        _, error = await asyncio.wait_for(rejected_padding.communicate(), 10)
        assert rejected_padding.returncode == 1 and b"ENCRYPTION_MASTER_KEY" in error
        master = "isolated-candidate-encryption-fixture-123456"
        async with AsyncClient(trust_env=False) as client:
            if interrupted:
                # Fail Atlas only when it writes the public schema, not when
                # it collects evidence in the temporary comparison schema.
                async with database.begin() as connection:
                    await connection.execute(text("CREATE SCHEMA synthetic_bootstrap_fixture"))
                    await connection.execute(text("""
                        CREATE FUNCTION synthetic_bootstrap_fixture.stop_install() RETURNS event_trigger
                        LANGUAGE plpgsql AS $$
                        BEGIN
                            IF EXISTS (
                                SELECT 1 FROM pg_event_trigger_ddl_commands()
                                 WHERE schema_name = 'public' AND object_identity = 'public.titles'
                            ) THEN
                                RAISE EXCEPTION 'synthetic fresh Atlas interruption synthetic-bootstrap-sensitive-936';
                            END IF;
                        END;
                        $$
                    """))
                    await connection.execute(text("""
                        CREATE EVENT TRIGGER synthetic_stop_install ON ddl_command_end
                        WHEN TAG IN ('CREATE TABLE')
                        EXECUTE FUNCTION synthetic_bootstrap_fixture.stop_install()
                    """))
                failed_ddl = await start(master)
                _, error = await asyncio.wait_for(failed_ddl.communicate(), 90)
                assert failed_ddl.returncode == 1 and b"synthetic fresh Atlas interruption" in error
                assert synthetic_secret.encode() not in error
                assert_diagnostic(failed_ddl, "atlas_apply", "synthetic fresh Atlas interruption")
                with pytest.raises(ConnectError):
                    await client.get(ready_url)
                async with database.begin() as connection:
                    assert await connection.scalar(text("SELECT to_regclass('public.titles') IS NULL"))
                    assert await connection.scalar(text(
                        "SELECT status FROM dbadmin_actions WHERE key = 'app.agent.initial_titles'"
                    )) == "deferred"
                    assert await connection.scalar(text(
                        "SELECT status FROM dbadmin_actions WHERE key = 'app.document.typed_sources'"
                    )) == "applied"
                    assert await connection.scalar(text(
                        "SELECT summary->>'scope' FROM dbadmin_runs WHERE summary ? 'fresh_install_v1'"
                    )) == "fresh_compiled"
                    await connection.execute(text("DROP EVENT TRIGGER synthetic_stop_install"))
                    await connection.execute(text("CREATE TABLE public.synthetic_existing (value text)"))
                    await connection.execute(text("INSERT INTO public.synthetic_existing VALUES ('keep')"))

                permissions = diagnostics.stat().st_mode & 0o777
                diagnostics.chmod(0o750)
                try:
                    drift = await start(master)
                    _, error = await asyncio.wait_for(drift.communicate(), 90)
                    assert drift.returncode == 1 and b"refused changes to an existing database" in error
                    assert b"DbAdmin diagnostic storage failed" in error
                finally:
                    diagnostics.chmod(permissions)
                async with database.begin() as connection:
                    assert await connection.scalar(text("SELECT value FROM public.synthetic_existing")) == "keep"
                    assert await connection.scalar(text("SELECT to_regclass('public.titles') IS NULL"))
                    await connection.execute(text("DROP TABLE public.synthetic_existing"))

                failed_data = await start(master, fail_data=True)
                _, error = await asyncio.wait_for(failed_data.communicate(), 90)
                assert failed_data.returncode == 1 and b"required dataset app.skill.installed" in error
                assert_diagnostic(failed_data, "compiled_data", "required dataset app.skill.installed")
                with pytest.raises(ConnectError):
                    await client.get(ready_url)
                async with database.connect() as connection:
                    assert await connection.scalar(text(
                        "SELECT status FROM dbadmin_actions WHERE key = 'app.agent.initial_titles'"
                    )) == "applied"
                    assert await connection.scalar(text(
                        "SELECT status FROM dbadmin_actions WHERE key = 'app.chat.enable_native_channel_by_default'"
                    )) == "deferred"
                    assert await connection.scalar(text(
                        "SELECT count(*) FROM dbadmin_runs WHERE summary ? 'fresh_install_v1'"
                    )) == 1

            async with database.connect() as connection:
                if not interrupted:
                    assert await connection.scalar(text("SELECT to_regclass('public.params') IS NULL"))
                await connection.execute(text("SELECT pg_advisory_lock(6749151842021806167)"))
                initial = await start(master)
                # Observe the real contender, so the closed port is not just
                # a consequence of launching the process very recently.
                async with asyncio.timeout(10):
                    while not await connection.scalar(text(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE "
                        "datname = current_database() AND application_name = 'galaris-dbadmin-lock')"
                    )):
                        await connection.execute(text("SELECT pg_stat_clear_snapshot()"))
                        await asyncio.sleep(0.05)
                with pytest.raises(ConnectError):
                    await client.get(ready_url)
                await connection.execute(text("SELECT pg_advisory_unlock(6749151842021806167)"))
            await expect_ready(client, initial)
            account = {"email": "first-native-admin@example.com", "password": "aube-lune-foret-417"}
            signup = await client.post(f"{base_url}/api/auth/register", json=account)
            assert signup.status_code == 201 and "set-cookie" not in signup.headers
            login = await client.post(f"{base_url}/api/auth/login-json", json=account)
            assert login.status_code == 200 and login.json()["access_token"]
            receipt = await stop(initial)
            assert receipt["schema"] == ("current" if interrupted else "initialized")
            action_phases = {entry["key"]: entry["phase"] for entry in receipt["compiled_actions"]}
            assert action_phases["app.chat.enable_native_channel_by_default"] == "after_dataset"
            if interrupted:
                assert "app.document.typed_sources" not in action_phases
                assert "app.agent.initial_titles" not in action_phases
                assert "app.llm.initial_configuration" not in action_phases
            else:
                assert action_phases["app.document.typed_sources"] == "before_expand"
                assert action_phases["app.memory.document_split_backup"] == "before_expand"
                assert action_phases["app.document.independence_transfer"] == "after_expand"
                assert action_phases["app.agent.initial_titles"] == "after_expand"
                assert action_phases["app.llm.initial_configuration"] == "after_expand"
                split = next(action for action in receipt["compiled_actions"] if action["key"] == "app.memory.document_split")
                assert (split["phase"], split["status"]) == ("after_expand", "already_satisfied")
                assert action_phases["app.memory.inline_text_contents"] == "after_expand"
            contributions = [entry["key"] for entry in receipt["compiled_data"]]
            assert {
                "core.authorize.admin_grants", "core.params.declarations", "core.params.identity",
                "app.llm.current_profile", "core.storage.disk_identity",
                "app.services.mandatory.services", "app.calendar.personal_function_defaults",
            } <= set(contributions)
            assert contributions.index("core.params.declarations") < contributions.index("app.llm.current_profile")
            assert contributions.index("app.services.mandatory.services") < contributions.index(
                "app.calendar.personal_function_defaults"
            )
            services_chain = [
                "app.services.mandatory.connections", "app.services.merge_builtin_services",
                "app.services.merge_conversation_into_chat", "app.services.rename_chat_tools",
                "app.services.rename_domain_tools", "app.agent.initial_galaris",
            ]
            assert [key for key in contributions if key in services_chain] == services_chain
            retention = contributions.index("app.memory.source_projection_retention")
            assert contributions.index("app.agent.initial_galaris") < retention
            assert contributions.index("app.memory.goal_document_paths") < retention

            async with database.begin() as connection:
                titles = set(await connection.scalars(text("SELECT label FROM public.titles")))
                assert titles == {"agent_titles.mr", "agent_titles.ms"}
                assert await connection.scalar(text(
                    "SELECT EXISTS (SELECT 1 FROM llm_profiles p JOIN llms m ON m.id = p.text_standard_llm_id "
                    "JOIN llm_providers provider ON provider.id = m.llm_provider_id "
                    "WHERE provider.catalog_code = 'openrouter' AND p.id::text = "
                    "(SELECT value FROM params WHERE name = 'llm_profile_id'))"
                ))
                assert await connection.scalar(text(
                    "SELECT count(*) FROM dbadmin_runs WHERE summary ? 'fresh_install_v1'"
                )) == 0
                assert await connection.scalar(text(
                    "SELECT EXISTS (SELECT 1 FROM role_privileges JOIN roles ON roles.id = role_id "
                    "WHERE roles.code = 'admin')"
                ))
                assert await connection.scalar(text(
                    "SELECT roles.code FROM assignments JOIN roles ON roles.id = assignments.role_id "
                    "JOIN users ON users.id = assignments.user_id "
                    "WHERE users.email = :email AND assignments.is_default AND assignments.deleted_at IS NULL"
                ), {"email": account["email"]}) == "admin"
                assert await connection.scalar(text("""
                    SELECT count(*) FROM goals g
                    JOIN params p ON p.name = 'galaris.agent_id' AND p.value = g.agent_id::text
                    JOIN goal_calendar_plans plan ON plan.goal_id = g.id
                    JOIN documents d ON d.id = g.tracking_document_id
                    JOIN share_configs s ON s.id = d.share_id
                    WHERE g.is_weekly_retrospective AND g.deleted_at IS NULL
                      AND d.deletion_protected AND d.owner_agent_id = g.agent_id
                      AND s.global_access = 0 AND s.group_access = 0
                """)) == 1
                assert await connection.scalar(text("SELECT count(*) FROM file_stores WHERE code = 'disk'")) == 1
                assert await connection.scalar(text(
                    "SELECT count(*) FROM service_function_state f JOIN services s ON s.id = f.service_id "
                    "WHERE s.code = 'calendar' AND f.capability_kind = 'tool' "
                    "AND f.state = 'enabled' AND f.enabled"
                )) == 4
                signing_key = await connection.scalar(text("SELECT value FROM params WHERE name = 'AUTH_SECRET_KEY'"))
                assert signing_key
                assert await connection.scalar(text(
                    "SELECT count(*) FROM llm_profiles WHERE id::text = "
                    "(SELECT value FROM params WHERE name = 'llm_profile_id')"
                )) == 1
                preferred_id = await connection.scalar(text(
                    "INSERT INTO llm_profiles (code, label, created_at, updated_at) "
                    "VALUES ('synthetic-choice', 'Operator selection', now(), now()) RETURNING id::text"
                ))
                await connection.execute(text(
                    "UPDATE params SET value = :profile WHERE name = 'llm_profile_id'"
                ), {"profile": preferred_id})
                await connection.execute(text(
                    "UPDATE titles SET label = 'Synthetic administrator title' WHERE label = 'agent_titles.ms'"
                ))

            restarted = await start(master)
            await expect_ready(client, restarted)
            restarted_receipt = await stop(restarted)
            assert restarted_receipt["schema"] == "current" and restarted_receipt["compiled_actions"] == []
            assert [entry["key"] for entry in restarted_receipt["compiled_data"]
                    if entry["key"] in services_chain] == services_chain
            async with database.connect() as connection:
                assert set(await connection.scalars(text("SELECT label FROM titles"))) == {
                    "agent_titles.mr", "Synthetic administrator title",
                }
                assert await connection.scalar(text(
                    "SELECT value FROM params WHERE name = 'llm_profile_id'"
                )) == preferred_id
                assert await connection.scalar(text(
                    "SELECT value FROM params WHERE name = 'AUTH_SECRET_KEY'"
                )) == signing_key

            async with database.begin() as connection:
                await connection.execute(text(
                    "INSERT INTO dbadmin_actions(key, phase, checksum, status, last_error) VALUES "
                    "('test.unfinished_bootstrap_action', 'after_expand', 'prior', 'deferred', 'private prior diagnostic')"
                ))
                await connection.execute(text(
                    "UPDATE params SET value = 'invalid-selection' WHERE name = 'llm_profile_id'"
                ))
            blocked = await start(master)
            _, error = await asyncio.wait_for(blocked.communicate(), 90)
            assert blocked.returncode == 1
            assert b"unfinished DbAdmin action" in error and b"test.unfinished_bootstrap_action" in error
            assert b"private prior diagnostic" not in error
            assert_diagnostic(blocked, "verify_action_receipts", "test.unfinished_bootstrap_action")
            with pytest.raises(ConnectError):
                await client.get(ready_url)
            async with database.begin() as connection:
                assert await connection.scalar(text(
                    "SELECT value FROM params WHERE name = 'llm_profile_id'"
                )) == "invalid-selection"
                await connection.execute(text(
                    "DELETE FROM dbadmin_actions WHERE key = 'test.unfinished_bootstrap_action'"
                ))
                await connection.execute(text(
                    "UPDATE params SET value = :profile WHERE name = 'llm_profile_id'"
                ), {"profile": preferred_id})

            wrong_master = "isolated-wrong-candidate-encryption-fixture"
            refused = await start(wrong_master)
            _, error = await asyncio.wait_for(refused.communicate(), 90)
            assert refused.returncode == 1 and b"required dataset core.params.identity" in error
            assert wrong_master.encode() not in error and b"Native DbAdmin bootstrap {" not in error
            with pytest.raises(ConnectError):
                await client.get(ready_url)
            async with database.connect() as connection:
                assert await connection.scalar(text(
                    "SELECT value FROM params WHERE name = 'AUTH_SECRET_KEY'"
                )) == signing_key
    finally:
        for process in processes:
            if process.returncode is None:
                process.kill()
                await process.wait()
        await database.dispose()
        async with admin.connect() as connection:
            await connection.execute(text(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'))
        await admin.dispose()
