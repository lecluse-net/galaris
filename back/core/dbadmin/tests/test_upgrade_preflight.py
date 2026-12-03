"""Exercise standalone upgrade inspection, action staging and exact recovery."""

import asyncio
import json
import os
from pathlib import Path
from uuid import uuid4

import pytest
from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession, create_async_engine

from core.database import engine
from core.dbadmin.contracts import DbAdminPhase, SchemaTransitionSet
from core.dbadmin.datasource import DbAdminNativeDataset
from core.dbadmin.orchestrator import build_expansion_preparation
from core.dbadmin.registry import DbAdminAction, DbAdminReconciler, DbAdminRegistry
from core.settings import settings
from modules import load_dbadmin_contributions


async def _upgrade_command(
    name: str, command: str, lock_timeout_ms: int = 60_000, *, preparation: dict[str, object] | None = None,
    run_compiled_after_expand: bool = False, run_compiled_data: bool = False,
    run_compiled_after_dataset: bool = False,
    environment: dict[str, str] | None = None,
) -> tuple[int, bytes, bytes]:
    process = await asyncio.create_subprocess_exec(
        "/usr/local/bin/galaris-runtime", command,
        env={**os.environ, **(environment or {}), "PATH": "/nonexistent"},
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    connection = {
        "database": {
            "host": settings.POSTGRES_HOST, "port": settings.POSTGRES_PORT,
            "database": name, "user": settings.POSTGRES_USER, "password": settings.POSTGRES_PASSWORD,
            "statement_timeout_ms": 120_000, "lock_timeout_ms": 10_000,
        },
        "lock_timeout_ms": lock_timeout_ms, "command_timeout_ms": 60_000,
    }
    request: dict[str, object] = connection if preparation is None else {
        "connection": connection, "preparation": preparation, "run_compiled_after_expand": run_compiled_after_expand,
    }
    if run_compiled_data:
        request["run_compiled_data"] = True
    if run_compiled_after_dataset:
        request["run_compiled_after_dataset"] = True
    try:
        async with asyncio.timeout(90):
            out, err = await process.communicate((json.dumps(request) + "\n").encode())
        assert process.returncode is not None
        return process.returncode, out, err
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()


@pytest.mark.asyncio
async def test_reports_legacy_upgrade_evidence_without_mutating_the_database() -> None:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB == "test_db"
    name = f"test_upgrade_preflight_{uuid4().hex}"
    admin = create_async_engine(engine.url.set(database="postgres"), isolation_level="AUTOCOMMIT")
    database = create_async_engine(engine.url.set(database=name))

    async def preflight(lock_timeout_ms: int = 60_000) -> tuple[int, bytes, bytes]:
        return await _upgrade_command(name, "dbadmin-upgrade-preflight", lock_timeout_ms)

    try:
        async with admin.connect() as connection:
            await connection.execute(text(f'CREATE DATABASE "{name}" TEMPLATE template0'))

        status, out, err = await preflight()
        assert status == 0, err
        blank = json.loads(out)
        assert blank["mode"] == "preflight_only" and blank["scope"] == "compiled_catalogues"
        assert "users" in blank["schema_plan"]["transitions"]["added_tables"]
        assert blank["pending_actions"] == []

        # A caller cannot prove the absence of a Python contribution by
        # omitting it from prepared JSON. Compare the embedded inventory
        # with the effective release graph before ports can advance the gate.
        release = DbAdminRegistry()
        load_dbadmin_contributions(release)
        datasets, reconcilers = release.data_contributions()
        legacy = {
            "missing_actions": {item.key for item in release.actions if isinstance(item, DbAdminAction)},
            "missing_datasets": {key for key, item in datasets.items() if not isinstance(item, DbAdminNativeDataset)},
            "missing_reconcilers": {key for key, item in reconcilers.items() if isinstance(item, DbAdminReconciler)},
        }
        audit = blank["release_obligations"]
        assert audit["inventory_version"] == 1
        # The binary can report the same release coverage with stdin closed
        # and no database settings or interpreter in its environment.
        report = await asyncio.create_subprocess_exec(
            "/usr/local/bin/galaris-runtime", "dbadmin-release-obligations",
            env={"PATH": "/nonexistent"}, stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )
        try:
            async with asyncio.timeout(10):
                out, err = await report.communicate()
        finally:
            if report.returncode is None:
                report.kill()
                await report.wait()
        assert report.returncode == 0, err
        assert json.loads(out) == audit
        inventory = json.loads((Path(__file__).parents[1] / "release_obligations.json").read_text())
        for field, expected in legacy.items():
            known = set(inventory[field.removeprefix("missing_")])
            assert expected <= known, (field, expected - known)
            assert set(audit[field]) <= known
        # Process still has a compatibility action so prepared hybrid
        # expansions do not register both owners for the same key. The
        # operator's release audit must already count the Rust owner.
        process_storage = "app.process.native_definition_storage"
        assert process_storage in legacy["missing_actions"]
        assert process_storage not in audit["missing_actions"]
        assert process_storage not in {entry["action"]["key"] for entry in blank["compiled_action_declarations"]}
        assert audit["all_compiled"] == (
            not any(audit[field] for field in legacy) and audit["unresolved_dependencies"] is None
        )
        status, out, err = await _upgrade_command(name, "dbadmin-prepare-native-upgrade")
        if audit["all_compiled"]:
            assert status == 0, err
            native_preparation = json.loads(out)
            assert native_preparation["version"] == 2 and native_preparation["legacy_actions"] == []
            assert native_preparation["source_fingerprint"] == blank["source_fingerprint"]
            assert native_preparation["target_fingerprint"] == blank["schema_plan"]["fingerprint"]
            assert all(item["owner"] == "rust" for item in native_preparation["data"]["contributions"])
        else:
            assert status == 1 and not out and b"requires the complete release catalogue" in err

        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT to_regclass('public.dbadmin_actions') IS NULL"))
            assert await connection.scalar(text("SELECT to_regclass('public.dbadmin_runs') IS NULL"))
            await connection.execute(text(
                "CREATE TABLE dbadmin_actions (key text PRIMARY KEY, phase text NOT NULL, "
                "checksum text NOT NULL, status text NOT NULL, attempts integer NOT NULL, last_error text)"
            ))
            await connection.execute(text(
                "INSERT INTO dbadmin_actions VALUES "
                "('test.historical_action', 'after_expand', 'test-prior-revision', "
                "'failed', 1, 'historical diagnostic must not leave the journal')"
            ))
            await connection.execute(text("CREATE TABLE synthetic_legacy_preferences (value text NOT NULL)"))
            await connection.execute(text("INSERT INTO synthetic_legacy_preferences VALUES ('retained')"))

        async with database.connect() as connection:
            await connection.execute(text("SELECT pg_advisory_lock(6749151842021806167)"))
            status, out, err = await preflight(lock_timeout_ms=50)
            assert status == 1 and not out and b"waiting for the DbAdmin advisory lock" in err
            await connection.execute(text("SELECT pg_advisory_unlock(6749151842021806167)"))

        status, out, err = await preflight()
        assert status == 0, err
        assert b"historical diagnostic" not in out
        planned = json.loads(out)
        assert "synthetic_legacy_preferences" in planned["schema_plan"]["transitions"]["removed_tables"]
        assert planned["pending_actions"] == [{
            "key": "test.historical_action", "phase": "after_expand", "status": "failed",
            "checksum": "test-prior-revision", "required": None, "compiled": False,
            "mismatch": {"expected_checksum": None, "fatal": True},
        }]

        status, out, err = await _upgrade_command(name, "dbadmin-stage-compiled-upgrade")
        assert status == 1 and not out and b"test.historical_action" in err
        assert b"historical diagnostic" not in err
        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT value FROM synthetic_legacy_preferences")) == "retained"
            assert await connection.scalar(text("SELECT status FROM dbadmin_actions")) == "failed"
            assert await connection.scalar(text("SELECT to_regclass('public.dbadmin_action_revisions') IS NULL"))
            assert await connection.scalar(text(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname IN ('vector', 'pg_trgm'))"
            ))
            assert await connection.scalar(text(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname LIKE 'dbadmin_dev_%')"
            ))
            await connection.execute(text("CREATE VIEW unsupported_fixture AS SELECT value FROM synthetic_legacy_preferences"))
        status, out, err = await preflight()
        assert status == 1 and not out and b"unsupported_fixture" in err
        assert settings.POSTGRES_PASSWORD.encode() not in err
    finally:
        await database.dispose()
        async with admin.connect() as connection:
            await connection.execute(text(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'))
        await admin.dispose()


@pytest.mark.asyncio
async def test_resumes_only_declared_current_schema_actions_and_replays_terminal_receipt() -> None:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB == "test_db"
    name = f"test_upgrade_resume_{uuid4().hex}"
    admin = create_async_engine(engine.url.set(database="postgres"), isolation_level="AUTOCOMMIT")
    database = create_async_engine(engine.url.set(database=name))
    command = "dbadmin-resume-compiled-actions"
    titles = "app.agent.initial_titles"
    source_required = "app.agent.team_memberships"

    try:
        async with admin.connect() as connection:
            await connection.execute(text(f'CREATE DATABASE "{name}" TEMPLATE template0'))
        status, out, err = await _upgrade_command(name, command)
        assert status == 1 and not out and b"existing canonical schema" in err
        async with database.connect() as connection:
            assert await connection.scalar(text("SELECT to_regclass('public.dbadmin_actions') IS NULL"))

        status, _, err = await _upgrade_command(name, "dbadmin-initialize-schema")
        assert status == 0, err
        async with database.begin() as connection:
            await connection.execute(text(
                "INSERT INTO dbadmin_actions(key, phase, checksum, status) VALUES "
                "(:titles, 'after_expand', 'initial-i18n-mr-ms', 'deferred'), "
                "(:source, 'after_expand', 'preserve-team-sources-without-replaying-memberships-v2', 'deferred')"
            ), {"titles": titles, "source": source_required})
        status, out, err = await _upgrade_command(name, command)
        assert status == 1 and not out and source_required.encode() in err
        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT count(*) FROM titles")) == 0
            assert await connection.scalar(text("SELECT count(*) FROM dbadmin_actions WHERE status='deferred'")) == 2
            await connection.execute(text("DELETE FROM dbadmin_actions WHERE key = :key"), {"key": source_required})
            await connection.execute(text(
                "UPDATE dbadmin_actions SET phase = 'before_expand' WHERE key = :key"
            ), {"key": titles})
        status, out, err = await _upgrade_command(name, command)
        assert status == 1 and not out and titles.encode() in err
        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT count(*) FROM titles")) == 0
            await connection.execute(text(
                "UPDATE dbadmin_actions SET phase = 'after_expand' WHERE key = :key"
            ), {"key": titles})

        attempts = await asyncio.gather(_upgrade_command(name, command), _upgrade_command(name, command))
        assert all(status == 0 for status, _, _ in attempts), attempts
        receipts = [json.loads(out) for _, out, _ in attempts]
        assert all(receipt["mode"] == "resumed_compiled_actions" and "verdict" not in receipt for receipt in receipts)
        assert sorted((receipt["actions"] for receipt in receipts), key=len) == [
            [], [{"key": titles, "status": "applied"}],
        ]
        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT count(*) FROM titles")) == 2
            assert await connection.scalar(text(
                "SELECT attempts FROM dbadmin_actions WHERE key = :key AND status = 'applied'"
            ), {"key": titles}) == 1
            await connection.execute(text("DELETE FROM titles WHERE label = 'agent_titles.ms'"))

        status, out, err = await _upgrade_command(name, command)
        assert status == 0, err
        assert json.loads(out)["actions"] == []
        async with database.connect() as connection:
            assert await connection.scalar(text("SELECT count(*) FROM titles")) == 1
            assert await connection.scalar(text("SELECT count(*) FROM dbadmin_runs")) == 0
            assert await connection.scalar(text(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname LIKE 'dbadmin_dev_%')"
            ))
    finally:
        await database.dispose()
        async with admin.connect() as connection:
            await connection.execute(text(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'))
        await admin.dispose()


@pytest.mark.asyncio
@pytest.mark.parametrize("broken_revisions", [False, True])
async def test_stages_compiled_obligations_atomically_before_expansion(broken_revisions: bool) -> None:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB == "test_db"
    name = f"test_upgrade_staging_{uuid4().hex}"
    admin = create_async_engine(engine.url.set(database="postgres"), isolation_level="AUTOCOMMIT")
    database = create_async_engine(engine.url.set(database=name))
    stage = "dbadmin-stage-compiled-upgrade"
    titles = "app.agent.initial_titles"

    try:
        async with admin.connect() as connection:
            await connection.execute(text(f'CREATE DATABASE "{name}" TEMPLATE template0'))
        async with database.begin() as connection:
            await connection.execute(text("CREATE TABLE synthetic_legacy_preferences (value text NOT NULL)"))
            await connection.execute(text("INSERT INTO synthetic_legacy_preferences VALUES ('retained')"))
            if broken_revisions:
                # The missing uniqueness contract fails the real revision insert
                # after the same transaction starts creating other journal tables.
                await connection.execute(text(
                    "CREATE TABLE dbadmin_action_revisions (action_key text, checksum text, required boolean)"
                ))

        status, out, err = await _upgrade_command(name, stage)
        if broken_revisions:
            assert status == 1 and not out and b"write DbAdmin action" in err
            assert settings.POSTGRES_PASSWORD.encode() not in err
            async with database.connect() as connection:
                assert await connection.scalar(text("SELECT to_regclass('public.dbadmin_runs') IS NULL"))
                assert await connection.scalar(text("SELECT to_regclass('public.dbadmin_actions') IS NULL"))
                assert await connection.scalar(text("SELECT count(*) FROM dbadmin_action_revisions")) == 0
        else:
            assert status == 0, err
            receipt = json.loads(out)
            assert receipt["mode"] == "staged_compiled_actions" and "verdict" not in receipt
            assert titles in receipt["triggered_compiled_actions"]
            state = text(
                "SELECT actions.status, actions.attempts, actions.xmin::text, revisions.required "
                "FROM dbadmin_actions actions JOIN dbadmin_action_revisions revisions "
                "ON (actions.key, actions.checksum) = (revisions.action_key, revisions.checksum) "
                "WHERE actions.key = :key"
            )
            async with database.connect() as connection:
                row = (await connection.execute(state, {"key": titles})).one()
                assert row.status == "deferred" and row.attempts == 0 and row.required is True
            status, _, err = await _upgrade_command(name, stage)
            assert status == 0, err
            async with database.connect() as connection:
                assert (await connection.execute(state, {"key": titles})).one() == row
                assert await connection.scalar(text("SELECT count(*) FROM dbadmin_runs")) == 0

        async with database.connect() as connection:
            assert await connection.scalar(text("SELECT value FROM synthetic_legacy_preferences")) == "retained"
            assert await connection.scalar(text("SELECT to_regclass('public.titles') IS NULL"))
            assert await connection.scalar(text(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname LIKE 'dbadmin_dev_%')"
            ))
    finally:
        await database.dispose()
        async with admin.connect() as connection:
            await connection.execute(text(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'))
        await admin.dispose()


@pytest.mark.asyncio
async def test_applies_prepared_expansion_before_releasing_legacy_source_data() -> None:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB == "test_db"
    name = f"test_upgrade_expand_{uuid4().hex}"
    admin = create_async_engine(engine.url.set(database="postgres"), isolation_level="AUTOCOMMIT")
    database = create_async_engine(engine.url.set(database=name))
    command = "dbadmin-expand-prepared-upgrade"

    def requires_titles(delta: SchemaTransitionSet) -> bool:
        return "titles" in delta.added_tables

    async def unavailable_handler(_session: AsyncSession, _delta: SchemaTransitionSet) -> None:
        raise AssertionError("a legacy handler must not run during native expansion")

    async def needs_work(_session: AsyncSession, _delta: SchemaTransitionSet) -> bool:
        return False

    def legacy(phase: DbAdminPhase) -> DbAdminAction:
        return DbAdminAction(
            key="synthetic.legacy_transfer", phase=phase, checksum="synthetic-v1",
            predicate=requires_titles, handler=unavailable_handler, postcondition=needs_work,
        )

    async def prepare(phase: DbAdminPhase) -> dict[str, object]:
        status, out, err = await _upgrade_command(name, "dbadmin-upgrade-preflight")
        assert status == 0, err
        return build_expansion_preparation(out, (legacy(phase),))

    try:
        async with admin.connect() as connection:
            await connection.execute(text(f'CREATE DATABASE "{name}" TEMPLATE template0'))
        status, _, err = await _upgrade_command(name, "dbadmin-initialize-schema")
        assert status == 0, err
        async with database.begin() as connection:
            await connection.execute(text("DROP TABLE titles CASCADE"))
            await connection.execute(text("CREATE TABLE synthetic_legacy_preferences (value text NOT NULL)"))
            await connection.execute(text("INSERT INTO synthetic_legacy_preferences VALUES ('retained')"))
            # Observe the real Atlas statement, before it commits. The
            # observer lives outside the managed public schema.
            await connection.execute(text("CREATE SCHEMA qualification"))
            await connection.execute(text("CREATE TABLE qualification.reject_atlas (blocked boolean NOT NULL)"))
            await connection.execute(text("INSERT INTO qualification.reject_atlas VALUES (true)"))
            await connection.execute(text("""
                CREATE FUNCTION qualification.require_prior_journal() RETURNS event_trigger
                LANGUAGE plpgsql AS $$
                BEGIN
                  IF EXISTS (SELECT 1 FROM pg_event_trigger_ddl_commands()
                             WHERE object_identity = 'public.titles' AND command_tag = 'CREATE TABLE')
                    AND (SELECT count(*) FROM public.dbadmin_actions WHERE key IN
                          ('app.agent.initial_titles', 'synthetic.legacy_transfer')
                          AND status = 'deferred' AND attempts = 0) <> 2
                  THEN
                      RAISE EXCEPTION 'did not commit required journal before Atlas';
                  END IF;
                  IF EXISTS (SELECT 1 FROM pg_event_trigger_ddl_commands()
                             WHERE object_identity = 'public.titles' AND command_tag = 'CREATE TABLE')
                    AND (SELECT blocked FROM qualification.reject_atlas)
                  THEN
                    RAISE EXCEPTION 'synthetic failure in Atlas apply';
                  END IF;
                END
                $$
            """))
            await connection.execute(text("""
                CREATE EVENT TRIGGER require_prior_journal ON ddl_command_end
                EXECUTE FUNCTION qualification.require_prior_journal()
            """))

        before = await prepare(DbAdminPhase.BEFORE_EXPAND)
        status, out, err = await _upgrade_command(name, command, preparation=before)
        assert status == 1 and not out and b"legacy BEFORE_EXPAND" in err
        after = await prepare(DbAdminPhase.AFTER_EXPAND)
        status, out, err = await _upgrade_command(
            name, command, preparation=after, run_compiled_after_expand=True,
        )
        assert status == 1 and not out and b"legacy AFTER_EXPAND action" in err
        status, out, err = await _upgrade_command(
            name, command, preparation={**after, "compiled_action_declarations": []},
        )
        assert status == 1 and not out and b"different compiled action catalogue" in err
        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT count(*) FROM dbadmin_actions")) == 0
            assert await connection.scalar(text("SELECT to_regclass('public.titles') IS NULL"))
            await connection.execute(text("ALTER TABLE synthetic_legacy_preferences ADD COLUMN consent text"))
        status, out, err = await _upgrade_command(name, command, preparation=after)
        assert status == 1 and not out and b"no longer matches" in err

        after = await prepare(DbAdminPhase.AFTER_EXPAND)
        diagnostics = Path("/data/update-diagnostics")
        # A diagnostic storage failure must not mask the real Atlas failure
        # or allow later phases to run. The test container owns this directory.
        original_permissions = diagnostics.stat().st_mode & 0o777
        diagnostics.chmod(0o750)
        try:
            status, out, err = await _upgrade_command(name, command, preparation=after)
            assert status == 1 and not out and b"synthetic failure in Atlas apply" in err
            assert b"DbAdmin diagnostic storage failed" in err
        finally:
            diagnostics.chmod(original_permissions)
        prior = set(diagnostics.glob("dbadmin-expansion-*.json"))
        status, out, err = await _upgrade_command(name, command, preparation=after)
        assert status == 1 and not out and b"synthetic failure in Atlas apply" in err
        fresh = set(diagnostics.glob("dbadmin-expansion-*.json")) - prior
        matching = [path for path in fresh if "synthetic failure in Atlas apply" in path.read_text()]
        assert len(matching) == 1
        assert matching[0].stat().st_mode & 0o777 == 0o600
        diagnostic = json.loads(matching[0].read_text())
        assert diagnostic["stage"] == "atlas_expand" and diagnostic["exit_status"] == 1
        assert diagnostic["command"] == command and "upgrade_expansion.rs:" in diagnostic["location"]
        assert settings.POSTGRES_PASSWORD not in diagnostic["cause"]
        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT to_regclass('public.titles') IS NULL"))
            assert await connection.scalar(text(
                "SELECT count(*) FROM dbadmin_actions WHERE key IN "
                "('app.agent.initial_titles', 'synthetic.legacy_transfer') AND status = 'deferred' AND attempts = 0"
            )) == 2
            await connection.execute(text("UPDATE qualification.reject_atlas SET blocked = false"))

        status, out, err = await _upgrade_command(name, command, preparation=after)
        assert status == 0, err
        receipt = json.loads(out)
        assert receipt["mode"] == "expanded_only" and receipt["schema_changed"] is True
        assert "verdict" not in receipt
        assert any(
            row["key"] == "synthetic.legacy_transfer" and row["status"] == "deferred"
            and row["compiled"] is False and row["mismatch"] is None
            for row in receipt["pending_actions"]
        )
        async with database.connect() as connection:
            assert await connection.scalar(text("SELECT count(*) FROM titles")) == 0
            assert await connection.scalar(text("SELECT value FROM synthetic_legacy_preferences")) == "retained"
            assert await connection.scalar(text(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname LIKE 'dbadmin_dev_%')"
            ))
        assert (await _upgrade_command(name, command, preparation=after))[0] == 1
        retry = await prepare(DbAdminPhase.AFTER_EXPAND)
        status, out, err = await _upgrade_command(name, command, preparation=retry)
        assert status == 0, err
        assert json.loads(out)["schema_changed"] is False
        async with database.connect() as connection:
            assert await connection.scalar(text(
                "SELECT count(*) FROM dbadmin_actions WHERE key IN "
                "('app.agent.initial_titles', 'synthetic.legacy_transfer') AND status = 'deferred' AND attempts = 0"
            )) == 2
    finally:
        await database.dispose()
        async with admin.connect() as connection:
            await connection.execute(text(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'))
        await admin.dispose()


@pytest.mark.asyncio
async def test_prepared_data_requires_complete_owner_graph_and_retains_its_committed_receipt() -> None:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB == "test_db"
    name = f"test_upgrade_data_{uuid4().hex}"
    admin = create_async_engine(engine.url.set(database="postgres"), isolation_level="AUTOCOMMIT")
    database = create_async_engine(engine.url.set(database=name))
    command = "dbadmin-expand-prepared-upgrade"
    late_action = "app.chat.enable_native_channel_by_default"

    async def perform(preparation: dict[str, object], *, fail_data: bool = False) -> tuple[int, bytes, bytes]:
        environment = {"ENCRYPTION_MASTER_KEY": "synthetic-prepared-data-encryption-123456"}
        if fail_data:
            environment["GALARIS_DBADMIN_SKILLS_ROOT"] = "/proc/synthetic-unwritable-skills"
        return await _upgrade_command(
            name, command, preparation=preparation, run_compiled_after_expand=True,
            run_compiled_data=True, run_compiled_after_dataset=True, environment=environment,
        )

    try:
        async with admin.connect() as connection:
            await connection.execute(text(f'CREATE DATABASE "{name}" TEMPLATE template0'))
        async with database.begin() as connection:
            await connection.execute(text("CREATE TABLE synthetic_legacy_preferences (value text PRIMARY KEY)"))
            await connection.execute(text("INSERT INTO synthetic_legacy_preferences VALUES ('preserve until contraction')"))
        status, out, error = await _upgrade_command(name, "dbadmin-upgrade-preflight")
        assert status == 0, error

        release = DbAdminRegistry()
        load_dbadmin_contributions(release)
        hybrid = build_expansion_preparation(out, (), data=release.data_contributions())
        status, _, error = await _upgrade_command(
            name, command, preparation=hybrid, run_compiled_after_expand=True, run_compiled_after_dataset=True,
        )
        assert status == 1 and b"AFTER_DATASET requires the compiled data phase" in error
        status, _, error = await perform(hybrid)
        assert status == 1 and b"without legacy contribution" in error
        async with database.connect() as connection:
            assert await connection.scalar(text("SELECT to_regclass('public.dbadmin_runs') IS NULL"))
            assert await connection.scalar(text("SELECT to_regclass('public.titles') IS NULL"))

        # A synthetic release uses the same real compiled graph with no legacy
        # data handler. The real release above must still refuse this phase.
        declarations = json.loads(out)["compiled_data_declarations"]
        contributions = [{"owner": "rust", "key": entry["contribution"]["key"]} for entry in declarations]
        compiled = {
            **hybrid,
            "data": {"compiled_data_declarations": declarations, "contributions": contributions},
        }
        missing = {**compiled, "data": {"compiled_data_declarations": declarations, "contributions": []}}
        status, _, error = await perform(missing)
        assert status == 1 and b"does not cover the compiled contribution graph" in error

        compiled_keys = {item["key"] for item in contributions}
        unresolved = {
            dependency for entry in declarations for dependency in entry["contribution"]["depends_on"]
            if dependency not in compiled_keys
        }
        if unresolved:
            # The production catalogue can already run mixed Rust effects
            # without having ported their predecessors. Those must block a
            # full data phase even if a preparation omits all Python entries.
            status, _, error = await perform(compiled)
            assert status == 1 and b"depend on unknown keys" in error
            async with database.connect() as connection:
                assert await connection.scalar(text("SELECT to_regclass('public.dbadmin_runs') IS NULL"))
                assert await connection.scalar(text("SELECT to_regclass('public.titles') IS NULL"))
            return

        status, _, error = await perform(compiled, fail_data=True)
        assert status == 1 and b"required dataset app.skill.installed" in error
        async with database.connect() as connection:
            assert await connection.scalar(text("SELECT count(*) FROM titles")) == 2
            assert await connection.scalar(text(
                "SELECT summary #> '{prepared_expansion_v1,data_completed}' FROM dbadmin_runs"
            )) is None
            assert await connection.scalar(text(
                "SELECT status FROM dbadmin_actions WHERE key = :key"
            ), {"key": late_action}) == "deferred"
            assert await connection.scalar(text("SELECT value FROM synthetic_legacy_preferences")) == "preserve until contraction"

        status, out, error = await perform(compiled)
        assert status == 0, error
        applied = json.loads(out)
        assert applied["mode"] == "expanded_with_compiled_after_dataset"
        assert applied["schema_changed"] is False and applied["actions"] == []
        assert {entry["key"] for entry in applied["compiled_data"]} == {item["key"] for item in contributions}
        assert late_action in {entry["key"] for entry in applied["after_dataset_actions"]}
        async with database.connect() as connection:
            assert await connection.scalar(text(
                "SELECT verdict = 'staged' AND summary #>> '{prepared_expansion_v1,data_completed}' = 'true' FROM dbadmin_runs"
            ))

        # Would fail on the injected Skill root if any data handler ran again.
        status, out, error = await perform(compiled, fail_data=True)
        assert status == 0, error
        replay = json.loads(out)
        assert replay["mode"] == "expanded_with_compiled_after_dataset"
        assert replay["actions"] == replay["compiled_data"] == replay["after_dataset_actions"] == []
        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT value FROM synthetic_legacy_preferences")) == "preserve until contraction"
            await connection.execute(text("DELETE FROM dbadmin_actions WHERE key = :key"), {"key": late_action})
        status, _, error = await perform(compiled, fail_data=True)
        assert status == 1 and b"missing or changed DbAdmin phase receipt" in error
    finally:
        await database.dispose()
        async with admin.connect() as connection:
            await connection.execute(text(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'))
        await admin.dispose()


@pytest.mark.asyncio
async def test_resumes_real_post_expansion_transfer_only_from_the_bound_receipt() -> None:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB == "test_db"
    name = f"test_upgrade_after_{uuid4().hex}"
    admin = create_async_engine(engine.url.set(database="postgres"), isolation_level="AUTOCOMMIT")
    database = create_async_engine(engine.url.set(database=name))
    command = "dbadmin-expand-prepared-upgrade"
    transfer = "app.agent.team_memberships"
    evidence = text("SELECT attempts, status FROM dbadmin_actions WHERE key = :key")

    async def preflight() -> dict[str, object]:
        status, out, err = await _upgrade_command(name, "dbadmin-upgrade-preflight")
        assert status == 0, err
        return build_expansion_preparation(out, ())

    async def apply(preparation: dict[str, object]) -> tuple[int, bytes, bytes]:
        return await _upgrade_command(name, command, preparation=preparation, run_compiled_after_expand=True)

    try:
        async with admin.connect() as connection:
            await connection.execute(text(f'CREATE DATABASE "{name}" TEMPLATE template0'))
        status, _, err = await _upgrade_command(name, "dbadmin-initialize-schema")
        assert status == 0, err
        async with database.begin() as connection:
            manager = await connection.scalar(text(
                "INSERT INTO users(email, hashed_password, is_active) "
                "VALUES ('synthetic-manager@example.test', 'not-an-authentication-credential', true) RETURNING id"
            ))
            title = await connection.scalar(text(
                "INSERT INTO titles(label, gender) VALUES ('Synthetic title', 'X') RETURNING id"
            ))
            team = await connection.scalar(text(
                "INSERT INTO agent_groups(name) VALUES ('Synthetic old team') RETURNING id"
            ))
            await connection.execute(text("DROP TABLE agent_teams"))
            await connection.execute(text("ALTER TABLE agents ADD COLUMN group_id integer REFERENCES agent_groups(id)"))
            agent = await connection.scalar(text(
                "INSERT INTO agents(user_id, title_id, first_name, last_name, code, group_id) "
                "VALUES (:user, :title, 'Synthetic', 'Agent', 'synthetic-legacy-agent', :team) RETURNING id"
            ), {"user": manager, "title": title, "team": team})
            # The domain's own archive rejects its first write. This fault
            # does not change public or interfere with Atlas verification.
            await connection.execute(text("CREATE SCHEMA galaris_migration"))
            await connection.execute(text(
                "CREATE TABLE galaris_migration.agent_team_sources "
                "(identity integer PRIMARY KEY, team integer NOT NULL, transferred boolean NOT NULL, "
                " CONSTRAINT synthetic_refuse_archive CHECK (false))"
            ))

        original = await preflight()
        status, out, err = await apply(original)
        assert status == 1 and not out and transfer.encode() in err and b"synthetic_refuse_archive" in err
        async with database.begin() as connection:
            assert await connection.scalar(text("SELECT count(*) FROM agent_teams")) == 0
            assert await connection.scalar(text("SELECT count(*) FROM galaris_migration.agent_team_sources")) == 0
            assert await connection.scalar(text("SELECT group_id FROM agents WHERE id = :id"), {"id": agent}) == team
            assert (await connection.execute(evidence, {"key": transfer})).one() == (1, "failed")
            assert await connection.scalar(text(
                "SELECT count(*) FROM dbadmin_runs WHERE verdict='staged' "
                "AND summary ? 'prepared_expansion_v1'"
            )) == 1
            await connection.execute(text("ALTER TABLE agents ADD COLUMN synthetic_drift text"))
        status, out, err = await apply(original)
        assert status == 1 and not out and b"receipt no longer matches the expanded public schema" in err
        async with database.begin() as connection:
            assert (await connection.execute(evidence, {"key": transfer})).one() == (1, "failed")
            await connection.execute(text("ALTER TABLE agents DROP COLUMN synthetic_drift"))
            await connection.execute(text(
                "ALTER TABLE galaris_migration.agent_team_sources DROP CONSTRAINT synthetic_refuse_archive"
            ))

        status, out, err = await apply(original)
        assert status == 0, err
        receipt = json.loads(out)
        assert receipt["mode"] == "expanded_and_compiled_actions" and receipt["schema_changed"] is False
        assert [action for action in receipt["actions"] if action["key"] == transfer] == [
            {"key": transfer, "status": "applied"},
        ]
        assert receipt["pending_actions"] == [] and "verdict" not in receipt
        async with database.begin() as connection:
            assert (await connection.execute(evidence, {"key": transfer})).one() == (2, "applied")
            assert (await connection.execute(text("SELECT agent_id, team_id FROM agent_teams"))).one() == (agent, team)
            assert (await connection.execute(text(
                "SELECT identity, team, transferred FROM galaris_migration.agent_team_sources"
            ))).one() == (agent, team, True)
            await connection.execute(text("DELETE FROM agent_teams WHERE agent_id = :agent"), {"agent": agent})

        status, out, err = await apply(original)
        assert status == 0, err
        assert json.loads(out)["actions"] == []
        async with database.connect() as connection:
            assert (await connection.execute(evidence, {"key": transfer})).one() == (2, "applied")
            assert await connection.scalar(text("SELECT count(*) FROM agent_teams")) == 0
            assert await connection.scalar(text("SELECT group_id FROM agents WHERE id = :id"), {"id": agent}) == team
            assert await connection.scalar(text("SELECT count(*) FROM dbadmin_runs")) == 1

        # A partial restore may retain the phase record but lose its action
        # row. The same proof must not silently interpret this as success.
        async with database.begin() as connection:
            await connection.execute(text("DELETE FROM dbadmin_actions WHERE key = :key"), {"key": transfer})
        status, out, err = await apply(original)
        assert status == 1 and not out and b"missing or changed DbAdmin phase receipt" in err
        async with database.begin() as connection:
            await connection.execute(text("""
                INSERT INTO dbadmin_runs
                  (id, mode, verdict, scope_fingerprint, target_fingerprint, started_at, finished_at, summary)
                VALUES (gen_random_uuid(), 'test', 'staged', repeat('0', 64), repeat('0', 64), now(), now(), '{}')
            """))
        status, out, err = await apply(original)
        assert status == 1 and not out and b"superseded by another run" in err
    finally:
        await database.dispose()
        async with admin.connect() as connection:
            await connection.execute(text(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'))
        await admin.dispose()
