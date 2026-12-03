"""Operator diagnostics and dry runs must not mutate application data."""

import asyncio
import json
import sys
from datetime import datetime, timedelta, timezone
from io import StringIO
from types import SimpleNamespace
from uuid import uuid4

from loguru import logger
import pytest
from sqlalchemy import delete, func, select, text

from core.database import engine
from core.dbadmin import DbAdminReconciler, orchestrator, journal
from core.dbadmin import __main__ as cli
from core.dbadmin._internal import atlas, native_postgres, orchestration
from core.dbadmin._internal.sync_lock import global_lock
from core.dbadmin.contracts import DbAdminFatalError, DbAdminIssue, DbAdminMode, DbAdminResult, DbAdminVerdict
from core.dbadmin.models import DbAdminIssueRecord, DbAdminRun
from core.dbadmin.registry import DbAdminRegistry
from core.dbadmin.scope import DbAdminDdlFilters
from core.dbadmin.tests.atlas_probe import run_atlas_probe


@pytest.mark.asyncio
@pytest.mark.parametrize("environment,expected", [
    ("dev", DbAdminMode.DEVELOPMENT),
    *((env, DbAdminMode.PRODUCTION) for env in ("prod", "pp", "test", "demo", "custom")),
])
async def test_dry_run_inspects_actual_schema_without_persisting_runs_or_applying_changes(db, monkeypatch, environment, expected):
    monkeypatch.setattr(orchestrator.settings, "APP_ENV", environment)
    before = await db.scalar(select(func.count()).select_from(DbAdminRun))
    result = await orchestrator.synchronize_database(dry_run=True, target_registry=DbAdminRegistry())
    assert result.mode == expected and result.exit_code == 0
    assert await db.scalar(select(func.count()).select_from(DbAdminRun)) == before
    assert result.action_results == ()


@pytest.mark.asyncio
@pytest.mark.parametrize("plan", [{}, {"fingerprint": "a" * 64, "transitions": {}}])
async def test_incomplete_native_schema_evidence_blocks_atlas_and_startup(monkeypatch, plan):
    async def unexpected_atlas(*_args, **_kwargs):
        pytest.fail("Atlas must not run without a complete schema transition result")

    postgres_operation = native_postgres.postgres_operation

    async def incomplete_plan(command, payload):
        if command == "schema-plan":
            return json.dumps(plan).encode()
        return await postgres_operation(command, payload)

    monkeypatch.setattr(native_postgres, "postgres_operation", incomplete_plan)
    result = await orchestrator.synchronize_database(
        dry_run=True, target_registry=DbAdminRegistry(), _atlas_effect=unexpected_atlas,
    )

    assert result.verdict is DbAdminVerdict.FATAL
    assert result.exit_code == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("native_atlas", [False, True])
async def test_invalid_data_dependencies_block_atlas_before_expansion(committed_database, monkeypatch, native_atlas):
    async def unexpected(*_args, **_kwargs):
        pytest.fail("No contribution or Atlas pass may start with an invalid DbAdmin graph")

    registry = DbAdminRegistry()
    registry.register_reconciler(DbAdminReconciler(
        "synthetic.invalid_data_graph", unexpected, depends_on=("synthetic.missing",),
    ))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    if native_atlas:
        from .schema_fixtures import load_target_metadata, render_target_sql

        # If the graph were validated after expansion, Atlas would leave this
        # synthetic table committed even though the run later fails.
        ddl = render_target_sql(load_target_metadata()) + "\nCREATE TABLE dbadmin_bad_graph_probe (id integer primary key);"
        monkeypatch.setattr(orchestrator, "SchemaTarget", lambda: native_postgres.SchemaTarget(ddl))
    result = await orchestrator.synchronize_database(
        target_registry=registry, _atlas_effect=None if native_atlas else unexpected,
    )
    assert result.verdict is DbAdminVerdict.FATAL
    assert any("unknown keys: synthetic.missing" in issue.message for issue in result.issues)
    if native_atlas:
        async with committed_database() as session:
            assert await session.scalar(text("SELECT to_regclass('public.dbadmin_bad_graph_probe')")) is None


@pytest.mark.asyncio
async def test_packaged_atlas_target_matches_orm_compatibility_schema(db, monkeypatch):
    from core.dbadmin.tests.schema_fixtures import load_target_metadata, render_target_sql

    old_sql = render_target_sql(load_target_metadata())
    old_target = await atlas.apply_target(old_sql, scope=DbAdminDdlFilters(), dry_run=True)
    assert not old_target.changed, old_target.plan

    def reject_metadata_loading():
        pytest.fail("DbAdmin cannot load models to construct its target")

    monkeypatch.setattr("core.database.load_models", reject_metadata_loading)
    monkeypatch.setattr("core.database.model_loader.load_models", reject_metadata_loading)
    native_target = await atlas.apply_target(None, scope=DbAdminDdlFilters(), dry_run=True)
    assert not native_target.changed, native_target.plan
    result = await orchestrator.synchronize_database(dry_run=True, target_registry=DbAdminRegistry())
    assert result.verdict is DbAdminVerdict.CONVERGED
    transitions = result.transitions
    assert not (transitions.added_tables or transitions.removed_tables)
    assert not (transitions.added_columns or transitions.removed_columns)
    assert not transitions.required_columns and not transitions.enums


@pytest.mark.asyncio
async def test_bootstrap_partial_journal_is_atomic_and_preserves_history(committed_database, monkeypatch):
    database = committed_database.kw["bind"]
    monkeypatch.setattr(orchestrator.settings, "POSTGRES_DB", database.url.database)
    async with committed_database.begin() as session:
        original_runs = list(await session.scalars(select(DbAdminRun.id).order_by(DbAdminRun.id)))
        assert original_runs
        await session.execute(text("DROP TABLE public.dbadmin_issues, public.dbadmin_action_revisions"))
        await session.execute(text("CREATE TABLE public.ix_dbadmin_issues_run_fatal (id integer)"))

    # The conflicting relation prevents an index from being created after the new
    # table. PostgreSQL must roll back the entire native bootstrap transaction.
    with pytest.raises(DbAdminFatalError, match="ix_dbadmin_issues_run_fatal"):
        await orchestrator._bootstrap_journal()

    async with committed_database.begin() as session:
        assert await session.scalar(text("SELECT to_regclass('public.dbadmin_issues')")) is None
        assert await session.scalar(text("SELECT to_regclass('public.dbadmin_action_revisions')")) is None
        await session.execute(text("DROP TABLE public.ix_dbadmin_issues_run_fatal"))

    await orchestrator._bootstrap_journal()
    await orchestrator._bootstrap_journal()

    async with committed_database() as session:
        assert await session.scalar(text("SELECT to_regclass('public.dbadmin_issues')")) is not None
        assert await session.scalar(text("SELECT to_regclass('public.dbadmin_action_revisions')")) is not None
        assert await session.scalar(text("SELECT to_regclass('public.ix_dbadmin_issues_run_fatal')")) is not None
        assert list(await session.scalars(select(DbAdminRun.id).order_by(DbAdminRun.id))) == original_runs


@pytest.mark.asyncio
async def test_operator_summary_is_bounded_and_returns_latest_persisted_verdict(committed_database, monkeypatch):
    database = committed_database.kw["bind"]
    monkeypatch.setattr(journal.settings, "POSTGRES_DB", database.url.database)
    now = datetime(2026, 1, 1, 12, 0, 0, 123000, tzinfo=timezone(timedelta(hours=5, minutes=30)))
    legacy_id = uuid4()
    async with committed_database.begin() as session:
        await session.execute(delete(DbAdminIssueRecord))
        await session.execute(delete(DbAdminRun))
        session.add(DbAdminRun(
            id=legacy_id, mode="test", verdict="converged", started_at=now,
            finished_at=now + timedelta(seconds=1), scope_fingerprint="legacy",
            target_fingerprint="legacy", summary={"legacy_field": "retained"},
        ))
    legacy = await journal.latest_summary()
    assert legacy is not None
    assert legacy["run_id"] == str(legacy_id)
    assert legacy["started_at"] == now.astimezone(timezone.utc).isoformat()
    assert legacy["summary"] == {"legacy_field": "retained"}
    async with committed_database.begin() as session:
        await session.execute(delete(DbAdminRun))
    assert await journal.latest_summary() is None
    results = []
    for index in (1, 0):
        result = DbAdminResult(run_id=str(uuid4()), mode=DbAdminMode.TEST,
            verdict=DbAdminVerdict.DEGRADED if index else DbAdminVerdict.CONVERGED,
            started_at=now + timedelta(seconds=index), finished_at=now + timedelta(seconds=index + 1),
            scope_fingerprint="scope", target_fingerprint="target",
            issues=tuple(DbAdminIssue("dataset", "problème " * 1000, f"source-{i}", fatal=i == 109)
                         for i in range(110)) if index else ())
        await journal.persist_result(result)
        results.append(result)
    latest = results[0]
    with pytest.raises(DbAdminFatalError, match="insert DbAdmin run:.*duplicate key"):
        await journal.persist_result(latest)
    summary = await journal.latest_summary()
    assert summary is not None
    assert summary["run_id"] == latest.run_id and summary["verdict"] == "degraded"
    assert summary["finished_at"] == latest.finished_at.astimezone(timezone.utc).isoformat()
    assert summary["summary"]["issues"] == 110
    assert summary["summary"]["fatal_issues"] == 1
    async with committed_database() as session:
        issues = list(await session.scalars(select(DbAdminIssueRecord).order_by(DbAdminIssueRecord.id)))
    assert len(issues) == 100 and all(len(issue.message) == 4000 for issue in issues)
    assert [issue.object_name for issue in issues] == [f"source-{i}" for i in range(100)]
    assert not any(issue.fatal for issue in issues)
    output = StringIO()
    sink = logger.add(output, format="{message}", filter=lambda record: record["name"] == cli.__name__)
    try:
        assert await cli._run(cli._parser().parse_args(["status", "--latest"])) == 0
    finally:
        logger.remove(sink)
    assert latest.run_id in output.getvalue() and '"verdict": "degraded"' in output.getvalue()


@pytest.mark.asyncio
async def test_journal_failure_rolls_back_the_run_and_logs_a_scrubbed_diagnostic(committed_database, monkeypatch):
    database = committed_database.kw["bind"]
    monkeypatch.setattr(journal.settings, "POSTGRES_DB", database.url.database)
    previous = await journal.latest_summary()
    synthetic_secret = "diagnostic_probe_secret"
    async with committed_database.begin() as session:
        await session.execute(text(
            "ALTER TABLE public.dbadmin_issues ADD CONSTRAINT diagnostic_probe_secret CHECK (phase <> 'blocked')"
        ))
    now = datetime.now(timezone.utc)
    result = DbAdminResult(run_id=str(uuid4()), mode=DbAdminMode.TEST, verdict=DbAdminVerdict.FATAL,
        started_at=now, finished_at=now, scope_fingerprint="scope", target_fingerprint="target",
        issues=(DbAdminIssue("dataset", "valid before failure"), DbAdminIssue("blocked", "failing issue")))
    # Treat a synthetic constraint name as sensitive in the operator adapter.
    # The native connection must still use the real test database configuration.
    monkeypatch.setattr(journal, "settings", SimpleNamespace(POSTGRES_PASSWORD=synthetic_secret))
    output = StringIO()
    sink = logger.add(output, format="{message}", filter=lambda record: record["name"] == journal.__name__)
    try:
        await journal.persist_result_best_effort(result)
    finally:
        logger.remove(sink)
    assert result.verdict == DbAdminVerdict.FATAL
    assert "could not persist" in output.getvalue()
    assert "insert DbAdmin issues" in output.getvalue()
    assert "exited 1" in output.getvalue()
    assert synthetic_secret not in output.getvalue()
    assert "***" in output.getvalue()
    assert len(output.getvalue()) < 4100
    assert await journal.latest_summary() == previous


@pytest.mark.asyncio
async def test_native_lock_waits_for_the_previous_release_key_and_times_out_cleanly():
    # This is the PostgreSQL key used by the legacy Python CLI. An older image
    # must not run a migration alongside a new image during replacement.
    key = 6749151842021806167
    async with engine.connect() as legacy:
        assert await legacy.scalar(text("SELECT pg_try_advisory_lock(:key)"), {"key": key})
        try:
            with pytest.raises(DbAdminFatalError, match="Timed out waiting for the DbAdmin advisory lock"):
                async with global_lock(timeout=0):
                    pytest.fail("A contender entered the synchronization")

            async def waiting_update():
                async with global_lock(timeout=8) as owner:
                    return owner.backend_pid

            waiting = asyncio.create_task(waiting_update())
            try:
                with pytest.raises(TimeoutError):
                    await asyncio.wait_for(asyncio.shield(waiting), timeout=0.15)
            finally:
                assert await legacy.scalar(text("SELECT pg_advisory_unlock(:key)"), {"key": key})
            assert await asyncio.wait_for(waiting, timeout=8) > 0
        finally:
            await legacy.execute(text("SELECT pg_advisory_unlock_all()"))


@pytest.mark.asyncio
@pytest.mark.parametrize("failure", ["postgres-session", "lock-process", "orchestrator-process"])
async def test_lost_native_supervision_cancels_the_active_phase_and_prevents_atlas(monkeypatch, failure):
    cancelled = asyncio.Event()
    native_worker = None
    spawn = asyncio.create_subprocess_exec

    async def observe(program, command, *args, **kwargs):
        nonlocal native_worker
        worker = await spawn(program, command, *args, **kwargs)
        if command == ("dbadmin-orchestrate" if failure == "orchestrator-process" else "dbadmin-advisory-lock"):
            native_worker = worker
        return worker

    monkeypatch.setattr(asyncio, "create_subprocess_exec", observe)

    async def interrupted_plan(_target):
        try:
            if failure.endswith("-process"):
                assert native_worker is not None
                native_worker.kill()
            else:
                async with engine.connect() as observer:
                    pid = await observer.scalar(text(
                        "SELECT pid FROM pg_stat_activity WHERE application_name='galaris-dbadmin-lock' "
                        "AND datname=current_database()"
                    ))
                    assert pid is not None
                    assert await observer.scalar(text("SELECT pg_terminate_backend(:pid)"), {"pid": pid})
            await asyncio.Future()
        finally:
            cancelled.set()

    async def unexpected_atlas(*_args, **_kwargs):
        pytest.fail("Atlas cannot run after the synchronization lost its lock")

    monkeypatch.setattr(orchestrator.SchemaTarget, "plan", interrupted_plan)
    result = await asyncio.wait_for(
        orchestrator.synchronize_database(
            dry_run=True, target_registry=DbAdminRegistry(), _atlas_effect=unexpected_atlas,
        ), timeout=12,
    )
    assert result.verdict is DbAdminVerdict.FATAL
    assert cancelled.is_set()
    diagnostic = {
        "postgres-session": "Lost the DbAdmin advisory-lock session",
        "lock-process": "dbadmin-advisory-lock exited -9",
        "orchestrator-process": "dbadmin-orchestrate exited -9 during plan",
    }[failure]
    assert any(diagnostic in issue.message for issue in result.issues)
    async with global_lock(timeout=2):
        pass


@pytest.mark.asyncio
async def test_lost_atlas_driver_cleans_up_its_committed_comparison_schema(committed_database, monkeypatch):
    database = committed_database.kw["bind"]
    # Hold the native pass in cleanup after it has committed its comparison
    # schema. A fallback cleanup can continue as soon as the test releases it.
    async with committed_database.begin() as session:
        await session.execute(text("CREATE SCHEMA synthetic_atlas"))
        await session.execute(text("""
            CREATE FUNCTION synthetic_atlas.pause_drop() RETURNS event_trigger LANGUAGE plpgsql
            AS $$ BEGIN
              IF current_setting('application_name') = 'galaris-dbadmin' THEN
                PERFORM pg_advisory_xact_lock(391714281);
              END IF;
            END $$
        """))
        await session.execute(text("""
            CREATE EVENT TRIGGER synthetic_atlas_cleanup ON ddl_command_start
            WHEN TAG IN ('DROP SCHEMA') EXECUTE FUNCTION synthetic_atlas.pause_drop()
        """))
    started = asyncio.Event()
    schema = None
    driver = None
    receive = orchestration._receive

    async def observe(worker, previous, timeout):
        nonlocal schema, driver
        frame = await receive(worker, previous, timeout)
        if frame["kind"] == "atlas_begin":
            schema, driver = frame["schema"], worker.process
            started.set()
        return frame

    monkeypatch.setattr(orchestration, "_receive", observe)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    async with database.begin() as gate:
        await gate.execute(text("SELECT pg_advisory_xact_lock(391714281)"))
        run = asyncio.create_task(orchestrator.synchronize_database(dry_run=True, target_registry=DbAdminRegistry()))
        try:
            await asyncio.wait_for(started.wait(), timeout=60)
            assert schema is not None and driver is not None
            async with asyncio.timeout(30):
                while await gate.scalar(text("SELECT to_regnamespace(:schema) IS NULL"), {"schema": schema}):
                    await asyncio.sleep(.05)
            driver.kill()
        finally:
            await gate.commit()
            result = await asyncio.wait_for(run, timeout=30)
    assert result.verdict is DbAdminVerdict.FATAL
    assert any("exited -9" in issue.message for issue in result.issues)
    async with database.connect() as observer:
        assert await observer.scalar(text("SELECT to_regnamespace(:schema)"), {"schema": schema}) is None


@pytest.mark.asyncio
async def test_killing_the_host_releases_the_native_postgresql_session():
    host = await asyncio.create_subprocess_exec(
        sys.executable, "-c",
        """
import asyncio
from core.dbadmin._internal.sync_lock import global_lock

async def main():
    async with global_lock() as held:
        print(held.backend_pid, flush=True)
        await asyncio.Future()

asyncio.run(main())
""",
        stdout=asyncio.subprocess.PIPE,
    )
    try:
        assert host.stdout is not None
        pid = int(await asyncio.wait_for(host.stdout.readline(), timeout=12))
        async with engine.connect() as observer:
            assert await observer.scalar(text(
                "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory' AND granted AND pid=:pid)"
            ), {"pid": pid})
        host.kill()
        await host.wait()
        async with global_lock(timeout=4) as successor:
            assert successor.backend_pid != pid
    finally:
        if host.returncode is None:
            host.kill()
            await host.wait()


@pytest.mark.asyncio
async def test_cancelling_a_run_keeps_the_lock_until_the_active_phase_finishes_cleanup():
    started = asyncio.Event()
    cleaning = asyncio.Event()
    finish_cleanup = asyncio.Event()

    async def active_phase():
        try:
            started.set()
            await asyncio.Future()
        finally:
            cleaning.set()
            await finish_cleanup.wait()

    async def update():
        async with global_lock() as held:
            await held.supervise(active_phase)

    owner = asyncio.create_task(update())
    try:
        await asyncio.wait_for(started.wait(), timeout=6)
        owner.cancel()
        await asyncio.wait_for(cleaning.wait(), timeout=6)
        with pytest.raises(DbAdminFatalError, match="Timed out waiting"):
            async with global_lock(timeout=0):
                pytest.fail("A contender entered during the active phase's cleanup")
        finish_cleanup.set()
        with pytest.raises(asyncio.CancelledError):
            await owner
        async with global_lock(timeout=2):
            pass
    finally:
        finish_cleanup.set()
        if not owner.done():
            owner.cancel()
        await asyncio.gather(owner, return_exceptions=True)


@pytest.mark.asyncio
@pytest.mark.parametrize("target_sql,diagnostic", [
    ("CREATE TABLE synthetic_target (id integer); CREATE TABLE synthetic_target (id integer);",
     "materialize Atlas target DDL:.*already exists"),
    ("CREATE TABLE synthetic_target (owner_id integer REFERENCES public.users(id));",
     "foreign key .* references a table outside the target schema"),
])
async def test_invalid_target_sql_rolls_back_materialization_before_atlas(target_sql, diagnostic):
    schema = f"dbadmin_dev_{uuid4().hex}"
    with pytest.raises(DbAdminFatalError, match=diagnostic):
        await native_postgres.materialize_atlas_target(schema, target_sql)
    async with engine.connect() as connection:
        assert await connection.scalar(text("SELECT to_regnamespace(:schema)"), {"schema": schema}) is None
        assert await connection.scalar(text("SELECT to_regclass('public.users')")) == "users"
        assert await connection.scalar(text("SELECT to_regclass('public.synthetic_target')")) is None

    with pytest.raises(DbAdminFatalError, match=diagnostic):
        await atlas.apply_target(target_sql, scope=DbAdminDdlFilters())


@pytest.mark.asyncio
async def test_materialization_preserves_postgresql_error_location():
    schema = f"dbadmin_dev_{uuid4().hex}"
    target_sql = "-- État synthétique\nTHIS IS NOT VALID SQL;"
    with pytest.raises(DbAdminFatalError, match=r"generated SQL line 2, SQLSTATE 42601: .*syntax error"):
        await native_postgres.materialize_atlas_target(schema, target_sql)


@pytest.mark.asyncio
@pytest.mark.parametrize("plan_fails", [False, True])
async def test_atlas_reports_cleanup_failure_without_masking_the_primary_failure(committed_database, plan_fails):
    async with committed_database.begin() as session:
        await session.execute(text("CREATE SCHEMA synthetic_atlas"))
        await session.execute(text("""
            CREATE FUNCTION synthetic_atlas.reject_drop() RETURNS event_trigger LANGUAGE plpgsql
            AS $$ BEGIN
              IF current_setting('application_name') = 'galaris-dbadmin' THEN
                RAISE EXCEPTION 'synthetic cleanup failure';
              END IF;
            END $$
        """))
        await session.execute(text("""
            CREATE EVENT TRIGGER synthetic_atlas_cleanup ON ddl_command_start
            WHEN TAG IN ('DROP SCHEMA') EXECUTE FUNCTION synthetic_atlas.reject_drop()
        """))
    sql = "SYNTHETIC INVALID SQL;" if plan_fails else None
    expected = "materialize Atlas target DDL" if plan_fails else "remove Atlas comparison schema"
    with pytest.raises(DbAdminFatalError, match=expected) as failure:
        await atlas.apply_target(sql, scope=DbAdminDdlFilters(), dry_run=True)
    assert "synthetic cleanup failure" in str(failure.value)


@pytest.mark.asyncio
async def test_atlas_command_failure_is_a_blocking_error():
    with pytest.raises(DbAdminFatalError, match=r"Atlas plan failed with exit code 1 .*: (?!$)"):
        await run_atlas_probe("unsupported://source", "unsupported://target")


def test_large_action_failure_preserves_its_cause_and_trailer_without_secrets(monkeypatch):
    from core.dbadmin import actions
    monkeypatch.setattr(actions.settings, "POSTGRES_PASSWORD", "synthetic-diagnostic-secret")
    rendered = actions._bounded_error(RuntimeError(
        "NotNullViolation: required legacy column synthetic-diagnostic-secret\n" + "x" * 10_000
        + "\nSQL state: 23502 synthetic-diagnostic-secret"))
    assert rendered.startswith("NotNullViolation: required legacy column")
    assert rendered.endswith("SQL state: 23502 ***")
    assert "synthetic-diagnostic-secret" not in rendered
    assert len(rendered) <= 4000
