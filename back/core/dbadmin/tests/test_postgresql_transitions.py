from __future__ import annotations

from datetime import datetime, timezone

import pytest
from sqlalchemy import Column, DateTime, Enum, Integer, MetaData, String, Table, Text, text
from sqlalchemy.ext.asyncio import async_sessionmaker, create_async_engine

from core.database import AsyncSessionLocal, engine
from core.dbadmin._internal.atlas import apply_target
from core.dbadmin._internal.native_postgres import SchemaTarget
from core.dbadmin._internal.enums import prepare_enum_transitions
from core.dbadmin.tests.enum_probe import enum_context
from core.dbadmin.tests.schema_fixtures import (
    load_target_metadata,
    render_target_sql,
    staged_metadata,
)
from core.dbadmin.contracts import DbAdminFatalError, DbAdminVerdict, EnumTransition
from core.dbadmin.contracts import DbAdminPhase
from core.dbadmin.dataset import DbAdminDataset, reconcile_dataset
from core.dbadmin.orchestrator import synchronize_database
from core.dbadmin.registry import DbAdminEnumMapping, DbAdminRegistry
from core.dbadmin.registry import DbAdminAction
from core.dbadmin.scope import DbAdminDdlFilters
from core.dbadmin.tests.schema_snapshot import compute_transitions, inspect_public_schema


@pytest.mark.asyncio
async def test_snapshot_preserves_public_catalog_and_constraint_validation() -> None:
    from sqlalchemy import CheckConstraint
    from sqlalchemy.dialects.postgresql import ExcludeConstraint, TSRANGE
    canonical = load_target_metadata()
    target = _copy_metadata(canonical)
    Table("dbadmin_constraint_probe", target, Column("id", Integer, primary_key=True),
          Column("period", TSRANGE),
          Column("state", Enum("zèbre", "alpha", name="dbadmin_catalog_state")),
          CheckConstraint("id > 0", name="ck_probe_positive"),
          ExcludeConstraint(("period", "&&"), name="ex_probe_period"))
    scope = DbAdminDdlFilters()
    reader_created = False
    try:
        await apply_target(render_target_sql(target), scope=scope)
        async with engine.begin() as connection:
            await connection.execute(text("CREATE SCHEMA dbadmin_catalog_scope"))
            await connection.execute(text("CREATE TABLE dbadmin_catalog_scope.dbadmin_hidden_probe (id integer)"))
            await connection.execute(text("CREATE TYPE dbadmin_catalog_scope.dbadmin_hidden_state AS ENUM ('hidden')"))
            await connection.execute(text(
                "ALTER TABLE public.dbadmin_constraint_probe "
                "ADD CONSTRAINT ck_probe_pending CHECK (id < 999) NOT VALID"
            ))
            await connection.execute(text("CREATE ROLE dbadmin_catalog_reader NOLOGIN"))
            await connection.execute(text("GRANT USAGE ON SCHEMA public TO dbadmin_catalog_reader"))
            await connection.execute(text(
                "GRANT SELECT (state) ON public.dbadmin_constraint_probe TO dbadmin_catalog_reader"
            ))
        reader_created = True
        async with engine.connect() as connection:
            snapshot = await inspect_public_schema(connection)
            await connection.execute(text("SET LOCAL ROLE dbadmin_catalog_reader"))
            restricted = await inspect_public_schema(connection)
        probe = snapshot.tables["dbadmin_constraint_probe"]
        assert probe.columns == {"id", "period", "state"}
        assert probe.nullable_columns == {"period", "state"}
        assert snapshot.enums["dbadmin_catalog_state"] == ("zèbre", "alpha")
        assert "dbadmin_hidden_probe" not in snapshot.tables
        assert "dbadmin_hidden_state" not in snapshot.enums
        assert restricted.tables["dbadmin_constraint_probe"].columns == {"state"}
        assert {
            key: value
            for key, value in restricted.tables["dbadmin_constraint_probe"].definitions.items()
            if key[0] == "column_type"
        } == {("column_type", "state"): "DBADMIN_CATALOG_STATE"}
        constraints = probe.constraints
        assert constraints["ck_probe_positive"].kind == "check"
        assert "id > 0" in constraints["ck_probe_positive"].definition
        assert constraints["ck_probe_positive"].validated
        assert not constraints["ck_probe_pending"].validated
        assert constraints["ex_probe_period"].kind == "exclusion"
        assert "period WITH &&" in constraints["ex_probe_period"].definition
    finally:
        async with engine.begin() as connection:
            if reader_created:
                await connection.execute(text("DROP OWNED BY dbadmin_catalog_reader"))
                await connection.execute(text("DROP ROLE dbadmin_catalog_reader"))
            await connection.execute(text("DROP SCHEMA IF EXISTS dbadmin_catalog_scope CASCADE"))
        await apply_target(render_target_sql(canonical), scope=scope)
        await engine.dispose()


def _copy_metadata(source: MetaData) -> MetaData:
    copied = MetaData()
    for table in source.tables.values():
        table.to_metadata(copied)
    return copied


@pytest.mark.asyncio
async def test_schema_modified_by_postprocessing_cannot_be_reported_converged(monkeypatch):
    from core.dbadmin import orchestrator
    from sqlalchemy import Index

    target = _copy_metadata(load_target_metadata())
    probe = Table("dbadmin_final_probe", target, Column("id", Integer, primary_key=True))
    Index("ix_dbadmin_final_probe", probe.c.id)
    monkeypatch.setattr(orchestrator, "SchemaTarget", lambda: SchemaTarget(render_target_sql(target)))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    done = False

    async def remove_index(session, delta):
        nonlocal done
        await session.execute(text("DROP INDEX public.ix_dbadmin_final_probe"))
        done = True

    async def complete(session, delta):
        return done

    registry = DbAdminRegistry()
    registry.register_action(DbAdminAction(
        key="test.final_schema", phase=DbAdminPhase.AFTER_CONTRACT, checksum="v1",
        predicate=lambda _: True, handler=remove_index, postcondition=complete,
    ))
    try:
        first = await synchronize_database(target_registry=registry)
        assert first.exit_code == 1
        assert any("final schema verification" in issue.message for issue in first.issues)
        second = await synchronize_database(target_registry=registry)
        assert second.verdict is DbAdminVerdict.CONVERGED
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT to_regclass('public.ix_dbadmin_final_probe') IS NOT NULL"))
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE IF EXISTS public.dbadmin_final_probe"))
            await connection.execute(text("DELETE FROM dbadmin_actions WHERE key='test.final_schema'"))
        await engine.dispose()


@pytest.mark.asyncio
async def test_unrepresented_function_is_explicitly_rejected(monkeypatch):
    from core.dbadmin import orchestrator
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    try:
        async with engine.begin() as connection:
            await connection.execute(text("CREATE FUNCTION public.dbadmin_unmanaged_probe() RETURNS integer LANGUAGE sql AS $$ SELECT 1 $$"))
        result = await synchronize_database(target_registry=DbAdminRegistry())
        assert result.exit_code == 1
        assert any("dbadmin_unmanaged_probe" in issue.message for issue in result.issues)
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP FUNCTION IF EXISTS public.dbadmin_unmanaged_probe()"))
        await engine.dispose()


@pytest.mark.asyncio
@pytest.mark.parametrize("dry_run", [False, True])
@pytest.mark.parametrize("blocker", ["enum_owner", "table_owner", "view", "default"])
async def test_enum_preflight_failure_preserves_data_before_upgrade_actions(monkeypatch, dry_run, blocker):
    from core.database import database
    from core.dbadmin import orchestrator

    target = _copy_metadata(load_target_metadata())
    Table("dbadmin_ownership_probe", target, Column("id", Integer, primary_key=True),
          Column("state", Enum("current", name="dbadmin_ownership_state")))
    enum_owner = "dbadmin_type_owner" if blocker == "enum_owner" else "dbadmin_runtime_probe"
    table_owner = "dbadmin_type_owner" if blocker == "table_owner" else "dbadmin_runtime_probe"
    async with engine.begin() as connection:
        await connection.execute(text("CREATE ROLE dbadmin_type_owner NOLOGIN"))
        await connection.execute(text("CREATE ROLE dbadmin_runtime_probe NOLOGIN"))
        await connection.execute(text("GRANT USAGE, CREATE ON SCHEMA public TO dbadmin_type_owner, dbadmin_runtime_probe"))
        await connection.execute(text("CREATE TYPE dbadmin_ownership_state AS ENUM ('current', 'retired')"))
        await connection.execute(text(f"ALTER TYPE dbadmin_ownership_state OWNER TO {enum_owner}"))
        await connection.execute(text("CREATE TABLE dbadmin_ownership_probe (id integer PRIMARY KEY, state dbadmin_ownership_state, legacy_payload text)"))
        await connection.execute(text(f"ALTER TABLE dbadmin_ownership_probe OWNER TO {table_owner}"))
        await connection.execute(text("INSERT INTO dbadmin_ownership_probe VALUES (1, 'retired', 'synthetic archive')"))
        await connection.execute(text("GRANT ALL ON ALL TABLES IN SCHEMA public TO dbadmin_runtime_probe"))
        await connection.execute(text("GRANT USAGE ON ALL SEQUENCES IN SCHEMA public TO dbadmin_runtime_probe"))
        if blocker == "view":
            await connection.execute(text("CREATE VIEW dbadmin_ownership_view AS SELECT state::text FROM dbadmin_ownership_probe"))
        if blocker == "default":
            await connection.execute(text("ALTER TABLE dbadmin_ownership_probe ALTER COLUMN state SET DEFAULT ('retired'::text || '')::dbadmin_ownership_state"))

    restricted = create_async_engine(engine.url, connect_args={
        "server_settings": {"role": "dbadmin_runtime_probe"},
    })
    monkeypatch.setattr(database, "AsyncSessionLocal", async_sessionmaker(restricted, expire_on_commit=False))
    monkeypatch.setattr(orchestrator, "SchemaTarget", lambda: SchemaTarget(render_target_sql(target)))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)

    async def purge(session, transitions):
        await session.execute(text("UPDATE dbadmin_ownership_probe SET legacy_payload=NULL"))

    async def purged(session, transitions):
        return await session.scalar(text("SELECT legacy_payload IS NULL FROM dbadmin_ownership_probe WHERE id=1"))

    registry = DbAdminRegistry()
    registry.register_enum_mapping(DbAdminEnumMapping("dbadmin_ownership_state", {"retired": "current"}))
    registry.register_action(DbAdminAction(
        key="test.enum_ownership_purge", phase=DbAdminPhase.BEFORE_EXPAND, checksum="v1",
        predicate=lambda delta: "dbadmin_ownership_probe.legacy_payload" in delta.removed_columns,
        handler=purge, postcondition=purged,
    ))
    try:
        async with restricted.connect() as connection:
            context = await enum_context(connection)
        result = await synchronize_database(target_registry=registry, dry_run=dry_run, _enum_context=context)
        async with engine.connect() as connection:
            row = (await connection.execute(text(
                "SELECT state::text, legacy_payload FROM dbadmin_ownership_probe WHERE id=1"
            ))).one()
            assert row == ("retired", "synthetic archive")
            assert await connection.scalar(text(
                "SELECT count(*) FROM dbadmin_actions WHERE key='test.enum_ownership_purge'"
            )) == 0
            assert await connection.scalar(text(
                "SELECT pg_get_userbyid(typowner) FROM pg_type WHERE typname='dbadmin_ownership_state'"
            )) == enum_owner
        assert result.verdict is DbAdminVerdict.FATAL
        assert result.action_results == ()
        diagnostic = " ".join(issue.message for issue in result.issues)
        expected_terms = {
            "enum_owner": ("preflight", "dbadmin_type_owner", "dbadmin_runtime_probe"),
            "table_owner": ("cannot alter", "dbadmin_type_owner"),
            "view": ("dependency", "dbadmin_ownership_view"),
            "default": ("default dependency", "dbadmin_ownership_probe"),
        }
        for expected in ("public.dbadmin_ownership_state", *expected_terms[blocker]):
            assert expected in diagnostic
    finally:
        await restricted.dispose()
        async with engine.begin() as connection:
            await connection.execute(text("DROP VIEW IF EXISTS dbadmin_ownership_view"))
            await connection.execute(text("DROP TABLE dbadmin_ownership_probe"))
            await connection.execute(text("DROP TYPE dbadmin_ownership_state"))
            await connection.execute(text("DELETE FROM dbadmin_actions WHERE key='test.enum_ownership_purge'"))
            await connection.execute(text("DROP OWNED BY dbadmin_runtime_probe, dbadmin_type_owner"))
            await connection.execute(text("DROP ROLE dbadmin_runtime_probe, dbadmin_type_owner"))
        await engine.dispose()


@pytest.mark.asyncio
async def test_enum_additions_preserve_rows_order_and_quoted_labels_on_replay():
    registry = DbAdminRegistry()
    transition = EnumTransition("dbadmin_added_labels", ("middle",), ("before", "middle", "after", "quote's value"))
    async with engine.begin() as connection:
        await connection.execute(text("CREATE TYPE dbadmin_added_labels AS ENUM ('middle')"))
        await connection.execute(text("CREATE TABLE dbadmin_enum_additions (id integer PRIMARY KEY, state dbadmin_added_labels)"))
        await connection.execute(text("INSERT INTO dbadmin_enum_additions VALUES (1, 'middle'), (2, NULL)"))
    try:
        for _ in range(2):
            await prepare_enum_transitions((transition,), registry)
        async with engine.begin() as connection:
            labels = await connection.scalar(text("SELECT enum_range(NULL::dbadmin_added_labels)::text"))
            assert labels == '{before,middle,after,"quote\'s value"}'
            rows = (await connection.execute(text("SELECT id, state::text FROM dbadmin_enum_additions ORDER BY id"))).all()
            assert rows == [(1, "middle"), (2, None)]
            await connection.execute(text("INSERT INTO dbadmin_enum_additions VALUES (3, 'after')"))
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE IF EXISTS dbadmin_enum_additions"))
            await connection.execute(text("DROP TYPE IF EXISTS dbadmin_added_labels"))
        await engine.dispose()


@pytest.mark.asyncio
@pytest.mark.parametrize("change", ["add", "replace"])
@pytest.mark.parametrize("identity", ["owner", "inherited", "set_only", "unrelated", "superuser"])
async def test_enum_changes_respect_effective_owner_privileges(change, identity):
    transition = EnumTransition(
        "dbadmin_privilege_state", ("current", "retired"),
        ("current", "retired", "future") if change == "add" else ("current",),
    )
    registry = DbAdminRegistry()
    registry.register_enum_mapping(DbAdminEnumMapping(transition.name, {"retired": "current"}))
    allowed = identity in {"owner", "inherited", "superuser"}
    try:
        async with engine.begin() as connection:
            await connection.execute(text("CREATE ROLE dbadmin_enum_owner NOLOGIN"))
            await connection.execute(text("CREATE ROLE dbadmin_enum_actor NOLOGIN"))
            await connection.execute(text("GRANT USAGE, CREATE ON SCHEMA public TO dbadmin_enum_owner, dbadmin_enum_actor"))
            await connection.execute(text("CREATE TYPE dbadmin_privilege_state AS ENUM ('current', 'retired')"))
            await connection.execute(text("ALTER TYPE dbadmin_privilege_state OWNER TO dbadmin_enum_owner"))
            await connection.execute(text("CREATE TABLE dbadmin_privilege_probe (state dbadmin_privilege_state)"))
            await connection.execute(text("ALTER TABLE dbadmin_privilege_probe OWNER TO dbadmin_enum_actor"))
            await connection.execute(text("INSERT INTO dbadmin_privilege_probe VALUES ('retired'), (NULL)"))
            if identity == "owner":
                await connection.execute(text("ALTER TYPE dbadmin_privilege_state OWNER TO dbadmin_enum_actor"))
            elif identity == "inherited":
                await connection.execute(text("GRANT dbadmin_enum_owner TO dbadmin_enum_actor WITH INHERIT TRUE"))
            elif identity == "set_only":
                await connection.execute(text("GRANT dbadmin_enum_owner TO dbadmin_enum_actor WITH INHERIT FALSE, SET TRUE"))
        async with engine.connect() as connection:
            if identity != "superuser":
                await connection.execute(text("SET LOCAL ROLE dbadmin_enum_actor"))
            context = await enum_context(connection)
            if allowed:
                await prepare_enum_transitions((transition,), registry, context=context)
            else:
                with pytest.raises(DbAdminFatalError, match="ownership preflight"):
                    await prepare_enum_transitions((transition,), registry, context=context)
            # Confirm data and types from a separate session after the native command.
            rows = (await connection.execute(text(
                "SELECT state::text FROM dbadmin_privilege_probe ORDER BY state NULLS LAST"
            ))).scalars().all()
            assert rows == ["current" if allowed and change == "replace" else "retired", None]
            labels = tuple((await connection.execute(text(
                "SELECT e.enumlabel FROM pg_enum e JOIN pg_type t ON t.oid=e.enumtypid "
                "WHERE t.typname='dbadmin_privilege_state' ORDER BY e.enumsortorder"
            ))).scalars())
            assert labels == (transition.target_values if allowed else transition.live_values)
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE IF EXISTS dbadmin_privilege_probe"))
            await connection.execute(text("DROP TYPE IF EXISTS dbadmin_privilege_state"))
            # The setup is transactional, so failed setup may have rolled roles back.
            for role in ("dbadmin_enum_actor", "dbadmin_enum_owner"):
                if await connection.scalar(text("SELECT 1 FROM pg_roles WHERE rolname=:role"), {"role": role}):
                    await connection.execute(text(f'DROP OWNED BY "{role}"'))
                    await connection.execute(text(f'DROP ROLE "{role}"'))
        await engine.dispose()


@pytest.mark.asyncio
async def test_not_null_column_expands_then_contracts_on_postgresql() -> None:
    canonical = load_target_metadata()
    initial = _copy_metadata(canonical)
    Table(
        "dbadmin_required_probe",
        initial,
        Column("id", Integer, primary_key=True),
    )
    scope = DbAdminDdlFilters()

    try:
        await apply_target(render_target_sql(initial), scope=scope)
        async with engine.begin() as connection:
            await connection.execute(
                text("INSERT INTO dbadmin_required_probe (id) VALUES (1)")
            )

        evolved = _copy_metadata(canonical)
        Table(
            "dbadmin_required_probe",
            evolved,
            Column("id", Integer, primary_key=True),
            Column("code", String(50), nullable=False),
        )
        async with engine.connect() as connection:
            live = await inspect_public_schema(connection)
        transitions = compute_transitions(live, evolved)
        assert [item.key for item in transitions.required_columns] == [
            "dbadmin_required_probe.code"
        ]

        expansion = staged_metadata(evolved, transitions.required_columns)
        await apply_target(render_target_sql(expansion), scope=scope)
        async with engine.begin() as connection:
            nullable = await connection.scalar(
                text(
                    "SELECT is_nullable FROM information_schema.columns "
                    "WHERE table_schema='public' "
                    "AND table_name='dbadmin_required_probe' AND column_name='code'"
                )
            )
            assert nullable == "YES"
            await connection.execute(
                text("UPDATE dbadmin_required_probe SET code = 'ready'")
            )

        await apply_target(render_target_sql(evolved), scope=scope)
        async with engine.connect() as connection:
            nullable = await connection.scalar(
                text(
                    "SELECT is_nullable FROM information_schema.columns "
                    "WHERE table_schema='public' "
                    "AND table_name='dbadmin_required_probe' AND column_name='code'"
                )
            )
        assert nullable == "NO"
    finally:
        await apply_target(render_target_sql(canonical), scope=scope)
        await engine.dispose()


@pytest.mark.asyncio
async def test_enum_replacement_maps_data_atomically() -> None:
    enum_name = "dbadmin_test_state"
    table_name = "dbadmin_enum_probe"
    async with engine.begin() as connection:
        await connection.execute(text(f'DROP TABLE IF EXISTS "{table_name}"'))
        await connection.execute(text(f'DROP TYPE IF EXISTS "{enum_name}"'))
        await connection.execute(
            text(f'CREATE TYPE "{enum_name}" AS ENUM (\'open\', \'closed\')')
        )
        await connection.execute(
            text(
                f'CREATE TABLE "{table_name}" '
                f'(id integer PRIMARY KEY, state "{enum_name}" NOT NULL)'
            )
        )
        await connection.execute(
            text(f'INSERT INTO "{table_name}" VALUES (1, \'closed\')')
        )

    transition = EnumTransition(
        enum_name,
        ("open", "closed"),
        ("open", "archived"),
    )
    registry = DbAdminRegistry()
    registry.register_enum_mapping(
        DbAdminEnumMapping(enum_name, {"closed": "archived"})
    )
    try:
        await prepare_enum_transitions((transition,), registry)
        async with engine.connect() as connection:
            value = await connection.scalar(
                text(f'SELECT state::text FROM "{table_name}" WHERE id = 1')
            )
            labels = tuple(
                (
                    await connection.execute(
                        text(
                            "SELECT e.enumlabel FROM pg_type t "
                            "JOIN pg_enum e ON e.enumtypid=t.oid "
                            "WHERE t.typname=:name ORDER BY e.enumsortorder"
                        ),
                        {"name": enum_name},
                    )
                ).scalars()
            )
        assert value == "archived"
        assert labels == ("open", "archived")
    finally:
        async with engine.begin() as connection:
            await connection.execute(text(f'DROP TABLE IF EXISTS "{table_name}"'))
            await connection.execute(text(f'DROP TYPE IF EXISTS "{enum_name}"'))
        await engine.dispose()


@pytest.mark.asyncio
async def test_enum_upgrade_converges_through_atlas_and_restarts(monkeypatch):
    from core.dbadmin import orchestrator

    target = _copy_metadata(load_target_metadata())
    Table("dbadmin_upgrade_probe", target, Column("id", Integer, primary_key=True),
          Column("state", Enum("current", name="dbadmin_upgrade_state"), nullable=False, server_default="current"))
    monkeypatch.setattr(orchestrator, "SchemaTarget", lambda: SchemaTarget(render_target_sql(target)))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    registry = DbAdminRegistry()
    registry.register_enum_mapping(DbAdminEnumMapping("dbadmin_upgrade_state", {"retired": "current"}))
    async with engine.begin() as connection:
        await connection.execute(text("CREATE TYPE dbadmin_upgrade_state AS ENUM ('current','retired')"))
        await connection.execute(text("CREATE TABLE dbadmin_upgrade_probe (id serial PRIMARY KEY, state dbadmin_upgrade_state NOT NULL DEFAULT 'retired')"))
        await connection.execute(text("INSERT INTO dbadmin_upgrade_probe DEFAULT VALUES"))
    try:
        for _ in range(2):
            result = await synchronize_database(target_registry=registry)
            assert result.verdict is DbAdminVerdict.CONVERGED
            async with engine.begin() as connection:
                assert await connection.scalar(text("SELECT count(*) FROM dbadmin_upgrade_probe WHERE state::text <> 'current'")) == 0
                await connection.execute(text("INSERT INTO dbadmin_upgrade_probe DEFAULT VALUES"))
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE dbadmin_upgrade_probe"))
            await connection.execute(text("DROP TYPE dbadmin_upgrade_state"))
        await engine.dispose()


@pytest.mark.asyncio
async def test_canonical_target_has_no_atlas_diff_after_bootstrap() -> None:
    target = load_target_metadata()

    try:
        result = await apply_target(
            render_target_sql(target),
            scope=DbAdminDdlFilters(),
            dry_run=True,
        )
    finally:
        await engine.dispose()

    assert result.changed is False


@pytest.mark.asyncio
async def test_dataset_reconciliation_is_idempotent_and_restores_history() -> None:
    metadata = MetaData()
    table = Table(
        "dbadmin_dataset_probe",
        metadata,
        Column("id", Integer, primary_key=True),
        Column("code", String(50), nullable=False, unique=True),
        Column("label", String(100), nullable=False),
        Column("deleted_at", DateTime(timezone=True), nullable=True),
        Column("deleted_by", Integer, nullable=True),
    )
    definition = DbAdminDataset(
        key="dbadmin.dataset_probe",
        table=table,
        natural_key=("code",),
        rows=(
            {"code": "alpha", "label": "Alpha"},
            {"code": "beta", "label": "Beta"},
        ),
        delete_missing=True,
    )

    try:
        async with engine.begin() as connection:
            await connection.execute(text('DROP TABLE IF EXISTS "dbadmin_dataset_probe"'))
            await connection.run_sync(metadata.create_all)
            await connection.execute(
                table.insert(),
                (
                    {
                        "code": "alpha",
                        "label": "Old alpha",
                        "deleted_at": datetime.now(timezone.utc),
                        "deleted_by": 7,
                    },
                    {
                        "code": "obsolete",
                        "label": "Obsolete",
                        "deleted_at": None,
                        "deleted_by": None,
                    },
                ),
            )

        async with AsyncSessionLocal() as session:
            first = await reconcile_dataset(session, definition)
            await session.commit()
        async with AsyncSessionLocal() as session:
            second = await reconcile_dataset(session, definition)
            await session.commit()

        async with engine.connect() as connection:
            rows = {
                row.code: row
                for row in (
                    await connection.execute(
                        text(
                            'SELECT code, label, deleted_at, deleted_by '
                            'FROM "dbadmin_dataset_probe"'
                        )
                    )
                )
            }

        assert first.inserted == 1
        assert first.updated == 1
        assert first.restored == 1
        assert first.removed == 1
        assert second == type(second)()
        assert rows["alpha"].label == "Alpha"
        assert rows["alpha"].deleted_at is None
        assert rows["alpha"].deleted_by is None
        assert rows["beta"].deleted_at is None
        assert rows["obsolete"].deleted_at is not None
    finally:
        async with engine.begin() as connection:
            await connection.execute(text('DROP TABLE IF EXISTS "dbadmin_dataset_probe"'))
        await engine.dispose()


@pytest.mark.asyncio
async def test_complete_registered_dataset_cycle_is_idempotent() -> None:
    try:
        first = await synchronize_database()
        second = await synchronize_database()
    finally:
        await engine.dispose()

    assert first.verdict is DbAdminVerdict.CONVERGED
    assert second.verdict is DbAdminVerdict.CONVERGED
    assert second.issues == ()


@pytest.mark.asyncio
async def test_incomplete_backfill_blocks_startup_and_can_resume(monkeypatch):
    from core.dbadmin import orchestrator

    canonical = load_target_metadata()
    evolved = _copy_metadata(canonical)
    Table("dbadmin_operational_probe", evolved,
          Column("id", Integer, primary_key=True),
          Column("code", String(50), nullable=False))
    async with engine.begin() as connection:
        await connection.execute(text("CREATE TABLE dbadmin_operational_probe (id integer PRIMARY KEY)"))
        await connection.execute(text("INSERT INTO dbadmin_operational_probe VALUES (1)"))
    monkeypatch.setattr(orchestrator, "SchemaTarget", lambda: SchemaTarget(render_target_sql(evolved)))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    try:
        first = await synchronize_database(target_registry=DbAdminRegistry())
        assert first.verdict is DbAdminVerdict.STAGED
        assert first.exit_code == 1
        assert [item.key for item in first.transitions.required_columns] == ["dbadmin_operational_probe.code"]
        async with engine.begin() as connection:
            assert await connection.scalar(text("SELECT count(*) FROM dbadmin_operational_probe WHERE code IS NULL")) == 1
            # The running app can write the new column before a future synchronization.
            await connection.execute(text("UPDATE dbadmin_operational_probe SET code='ready'"))
        second = await synchronize_database(target_registry=DbAdminRegistry())
        assert second.verdict is DbAdminVerdict.CONVERGED
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT is_nullable FROM information_schema.columns WHERE table_name='dbadmin_operational_probe' AND column_name='code'")) == "NO"
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE IF EXISTS dbadmin_operational_probe"))
        await engine.dispose()


@pytest.mark.asyncio
@pytest.mark.parametrize("failure", ["exception", "deferred"])
async def test_unfinished_backup_preserves_source_data(monkeypatch, failure):
    from core.dbadmin import orchestrator
    from core.dbadmin.contracts import DbAdminPhase
    from core.dbadmin.registry import DbAdminAction

    canonical = load_target_metadata()
    evolved = _copy_metadata(canonical)
    Table("dbadmin_new_probe", evolved, Column("id", Integer, primary_key=True))
    async with engine.begin() as connection:
        await connection.execute(text("CREATE TABLE dbadmin_source_probe (id integer PRIMARY KEY, payload text)"))
        await connection.execute(text("INSERT INTO dbadmin_source_probe VALUES (1, 'valuable')"))
    monkeypatch.setattr(orchestrator, "SchemaTarget", lambda: SchemaTarget(render_target_sql(evolved)))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    ready = False

    async def handler(session, transitions):
        if failure == "exception":
            raise RuntimeError("backup unavailable")

    async def postcondition(session, transitions):
        return ready

    registry = DbAdminRegistry()
    registry.register_action(DbAdminAction(
        key="test.backup_source", phase=DbAdminPhase.BEFORE_EXPAND, checksum="v1",
        predicate=lambda delta: "dbadmin_source_probe" in delta.removed_tables,
        handler=handler, postcondition=postcondition,
    ))
    try:
        first = await synchronize_database(target_registry=registry)
        assert first.verdict is (DbAdminVerdict.FATAL if failure == "exception" else DbAdminVerdict.DEGRADED)
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT payload FROM dbadmin_source_probe WHERE id=1")) == "valuable"
            expanded = await connection.scalar(text("SELECT to_regclass('dbadmin_new_probe')")) is not None
            assert expanded is (failure == "deferred")
        ready = True
        second = await synchronize_database(target_registry=registry)
        assert second.verdict is DbAdminVerdict.CONVERGED
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT to_regclass('dbadmin_source_probe')")) is None
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE IF EXISTS dbadmin_source_probe, dbadmin_new_probe"))
            await connection.execute(text("DELETE FROM dbadmin_actions WHERE key='test.backup_source'"))
        await engine.dispose()


@pytest.mark.asyncio
async def test_failed_contraction_blocks_startup_without_discarding_expansion(monkeypatch):
    from core.dbadmin import orchestrator
    from core.dbadmin.contracts import DbAdminFatalError

    evolved = _copy_metadata(load_target_metadata())
    Table("dbadmin_contract_probe", evolved, Column("id", Integer, primary_key=True))
    monkeypatch.setattr(orchestrator, "SchemaTarget", lambda: SchemaTarget(render_target_sql(evolved)))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    calls = 0

    async def fail_contract(*args, **kwargs):
        nonlocal calls
        if not kwargs.get("dry_run"):
            calls += 1
        if calls == 2 and not kwargs.get("dry_run"):
            raise DbAdminFatalError("simulated constraint lock timeout")
        return await apply_target(*args, **kwargs)

    try:
        result = await synchronize_database(target_registry=DbAdminRegistry(), _atlas_effect=fail_contract)
        assert result.verdict is DbAdminVerdict.FATAL
        assert result.exit_code == 1
        assert any(issue.phase == "contract" and issue.fatal for issue in result.issues)
        async with engine.begin() as connection:
            await connection.execute(text("INSERT INTO dbadmin_contract_probe VALUES (1)"))
            assert await connection.scalar(text("SELECT id FROM dbadmin_contract_probe")) == 1
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE IF EXISTS dbadmin_contract_probe"))
        await engine.dispose()


@pytest.mark.asyncio
@pytest.mark.parametrize("phase", [DbAdminPhase.AFTER_EXPAND, DbAdminPhase.AFTER_DATASET])
@pytest.mark.parametrize("failure", ["required", "optional", "deferred"])
async def test_post_expansion_failure_preserves_sources_and_resumes(monkeypatch, phase, failure):
    from core.dbadmin import orchestrator

    evolved = _copy_metadata(load_target_metadata())
    Table("dbadmin_phase_destination", evolved, Column("id", Integer, primary_key=True))
    monkeypatch.setattr(orchestrator, "SchemaTarget", lambda: SchemaTarget(render_target_sql(evolved)))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    ready = False
    checked = False

    async def handler(session, transitions):
        if failure != "deferred":
            await session.execute(text("UPDATE dbadmin_phase_source SET payload='uncommitted'"))
            raise RuntimeError("Injected preparation failure")

    async def complete(session, transitions):
        return ready

    async def check_contract(session, transitions):
        nonlocal checked
        checked = True

    async def contract_complete(session, transitions):
        return checked

    registry = DbAdminRegistry()
    registry.register_action(DbAdminAction(
        key="test.phase_failure", phase=phase, checksum="v1",
        predicate=lambda delta: "dbadmin_phase_source" in delta.removed_tables,
        handler=handler, postcondition=complete, required=failure != "optional",
    ))
    registry.register_action(DbAdminAction(
        key="test.phase_contract", phase=DbAdminPhase.AFTER_CONTRACT, checksum="v1",
        predicate=lambda delta: True, handler=check_contract, postcondition=contract_complete,
    ))
    async with engine.begin() as connection:
        await connection.execute(text("CREATE TABLE dbadmin_phase_source (id integer PRIMARY KEY, payload text)"))
        await connection.execute(text("INSERT INTO dbadmin_phase_source VALUES (1, 'valuable')"))
    try:
        first = await synchronize_database(target_registry=registry)
        assert first.verdict is (DbAdminVerdict.FATAL if failure == "required" else DbAdminVerdict.DEGRADED)
        assert first.exit_code == 1
        assert not checked
        async with engine.begin() as connection:
            assert await connection.scalar(text("SELECT payload FROM dbadmin_phase_source")) == "valuable"
            await connection.execute(text("INSERT INTO dbadmin_phase_destination VALUES (1)"))
        ready = True
        second = await synchronize_database(target_registry=registry)
        assert second.verdict is DbAdminVerdict.CONVERGED
        assert checked
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT to_regclass('dbadmin_phase_source')")) is None
            assert await connection.scalar(text("SELECT id FROM dbadmin_phase_destination")) == 1
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE IF EXISTS dbadmin_phase_source, dbadmin_phase_destination"))
            await connection.execute(text("DELETE FROM dbadmin_actions WHERE key IN ('test.phase_failure', 'test.phase_contract')"))
        await engine.dispose()


@pytest.mark.asyncio
async def test_definition_deltas_describe_types_defaults_indexes_and_foreign_keys():
    import json
    from sqlalchemy import ForeignKey, Index
    async with engine.begin() as connection:
        await connection.execute(text("CREATE DOMAIN public.dbadmin_definition_domain AS integer DEFAULT 7"))
        await connection.execute(text("""
            CREATE TABLE public.dbadmin_definition_parent (
                tenant integer,
                "remote, key" integer,
                PRIMARY KEY (tenant, "remote, key")
            )
        """))
        await connection.execute(text("""
            CREATE TABLE public.dbadmin_definition_probe (
                id integer PRIMARY KEY,
                user_id integer REFERENCES users(id),
                label varchar(12) DEFAULT 'old',
                sequence_value serial,
                identity_value integer GENERATED ALWAYS AS IDENTITY,
                generated_value integer GENERATED ALWAYS AS (id + 1) STORED,
                domain_value public.dbadmin_definition_domain,
                labels varchar(8)[] COLLATE "C",
                recorded_at timestamp(3) with time zone,
                amount numeric(9,-2),
                elapsed interval day to second(3),
                embedding public.vector(3),
                unsupported_point point,
                tenant integer,
                "local, key" integer,
                CONSTRAINT dbadmin_probe_composite FOREIGN KEY (tenant, "local, key")
                    REFERENCES public.dbadmin_definition_parent (tenant, "remote, key")
                    MATCH FULL ON UPDATE CASCADE ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED
            )
        """))
        await connection.execute(text("CREATE INDEX dbadmin_probe_label ON public.dbadmin_definition_probe(label)"))
    try:
        async with engine.connect() as connection:
            live = await inspect_public_schema(connection)
        definitions = live.tables["dbadmin_definition_probe"].definitions
        assert {
            name: definitions[("column_type", name)] for name in (
                "domain_value", "labels", "recorded_at", "amount", "elapsed", "embedding",
            )
        } == {
            "domain_value": "DBADMIN_DEFINITION_DOMAIN",
            "labels": 'VARCHAR(8)[] COLLATE "C"',
            "recorded_at": "TIMESTAMP(3) WITH TIME ZONE",
            "amount": "NUMERIC(9, -2)",
            "elapsed": "INTERVAL DAY TO SECOND (3)",
            "embedding": "PUBLIC.VECTOR(3)",
        }
        assert "unsupported_point" in live.tables["dbadmin_definition_probe"].columns
        assert ("column_type", "unsupported_point") not in definitions
        assert definitions[("column_default", "label")] == "'old'::character varying"
        assert definitions[("column_default", "domain_value")] == "7"
        assert definitions[("column_default", "sequence_value")] == (
            """nextval('"public".dbadmin_definition_probe_sequence_value_seq'::regclass)"""
        )
        assert ("column_default", "identity_value") not in definitions
        assert ("column_default", "generated_value") not in definitions
        assert json.loads(definitions[("foreign_key", "dbadmin_probe_composite")]) == {
            "columns": ["tenant", "local, key"],
            "table": "dbadmin_definition_parent",
            "remote": ["tenant", "remote, key"],
            "options": {
                "match": "FULL", "onupdate": "CASCADE", "ondelete": "RESTRICT",
                "deferrable": True, "initially": "DEFERRED",
            },
        }
        target = MetaData()
        Table("users", target, Column("id", Integer, primary_key=True))
        table = Table("dbadmin_definition_probe", target,
            Column("id", Integer, primary_key=True),
            Column("user_id", Integer, ForeignKey("users.id", name="dbadmin_definition_probe_user_id_fkey", ondelete="CASCADE")),
            Column("label", String(40), server_default="new"))
        Index("dbadmin_probe_label", table.c.label, unique=True)
        deltas = [item for item in compute_transitions(live, target).definitions if item.table_name == table.name]
        assert {item.kind for item in deltas} >= {"column_type", "column_default", "index", "foreign_key"}
        type_delta = next(item for item in deltas if item.kind == "column_type" and item.object_name == "label")
        assert type_delta.live_definition == "VARCHAR(12)"
        assert type_delta.target_definition == "VARCHAR(40)"
        foreign_key = next(
            item for item in deltas if item.object_name == "dbadmin_definition_probe_user_id_fkey"
        )
        assert json.loads(foreign_key.live_definition)["options"] == {}
        assert json.loads(foreign_key.target_definition)["options"] == {"ondelete": "CASCADE"}
        # Inspection and evidence do not perform a transformation themselves.
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT character_maximum_length FROM information_schema.columns WHERE table_name='dbadmin_definition_probe' AND column_name='label'")) == 12
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE public.dbadmin_definition_probe"))
            await connection.execute(text("DROP TABLE public.dbadmin_definition_parent"))
            await connection.execute(text("DROP DOMAIN public.dbadmin_definition_domain"))


@pytest.mark.asyncio
async def test_catalog_preserves_index_definitions_and_detects_storage_changes():
    import json
    from sqlalchemy import Index
    async with engine.begin() as connection:
        await connection.execute(text(
            "CREATE TABLE public.dbadmin_index_probe (id integer PRIMARY KEY, label text UNIQUE, payload text)"
        ))
        await connection.execute(text("CREATE INDEX dbadmin_covering_probe ON public.dbadmin_index_probe (label text_pattern_ops) INCLUDE (id) WITH (fillfactor=70)"))
        await connection.execute(text("""
            CREATE UNIQUE INDEX dbadmin_expression_probe ON public.dbadmin_index_probe
                (lower(label) DESC NULLS LAST, id NULLS FIRST)
                INCLUDE (payload) NULLS NOT DISTINCT WHERE label IS NOT NULL
        """))
    try:
        async with engine.connect() as connection:
            live = await inspect_public_schema(connection)
        definitions = live.tables["dbadmin_index_probe"].definitions
        assert ("index", "dbadmin_index_probe_pkey") not in definitions
        assert ("index", "dbadmin_index_probe_label_key") not in definitions
        assert json.loads(definitions[("index", "dbadmin_expression_probe")]) == {
            "columns": [None, "id"],
            "unique": True,
            "where": "(label IS NOT NULL)",
            "expressions": ["lower(label)", "id"],
            "sorting": {"lower(label)": ["desc", "nulls_last"], "id": ["nulls_first"]},
            "using": "btree",
            "include": ["payload"],
            "ops": {},
            "with": {},
            "nulls_not_distinct": True,
        }
        target = MetaData()
        table = Table("dbadmin_index_probe", target, Column("id", Integer, primary_key=True), Column("label", Text))
        Index("dbadmin_covering_probe", table.c.label, postgresql_include=["id"], postgresql_ops={"label": "text_pattern_ops"}, postgresql_with={"fillfactor": 70})
        # Equal definitions must not create a perpetual false delta.
        assert not [change for change in compute_transitions(live, target).definitions if change.kind == "index" and change.object_name == "dbadmin_covering_probe"]
        index = next(iter(table.indexes))
        index.dialect_options["postgresql"]["with"] = {"fillfactor": 80}
        change = next(change for change in compute_transitions(live, target).definitions if change.object_name == "dbadmin_covering_probe")
        previous = json.loads(change.live_definition)
        desired = json.loads(change.target_definition)
        assert previous["include"] == ["id"] and previous["ops"] == {"label": "text_pattern_ops"}
        assert previous["with"] == {"fillfactor": "70"} and desired["with"] == {"fillfactor": "80"}
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE public.dbadmin_index_probe"))


@pytest.mark.asyncio
async def test_crash_after_expansion_keeps_transfer_and_cleanup_obligations(monkeypatch):
    from core.dbadmin import orchestrator

    target = _copy_metadata(load_target_metadata())
    Table("dbadmin_crash_probe", target, Column("id", Integer, primary_key=True))
    monkeypatch.setattr(orchestrator, "SchemaTarget", lambda: SchemaTarget(render_target_sql(target)))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    crashed = False

    async def crash_after_ddl(*args, **kwargs):
        nonlocal crashed
        result = await apply_target(*args, **kwargs)
        if not crashed:
            crashed = True
            raise RuntimeError("Synthetic crash after committed expansion")
        return result

    registry = DbAdminRegistry()
    for phase, value in ((DbAdminPhase.AFTER_EXPAND, 1), (DbAdminPhase.AFTER_CONTRACT, 2)):
        async def handler(session, _delta, value=value):
            await session.execute(text("INSERT INTO dbadmin_crash_probe VALUES (:value) ON CONFLICT DO NOTHING"), {"value": value})

        async def complete(session, _delta, value=value):
            return bool(await session.scalar(text("SELECT EXISTS(SELECT 1 FROM dbadmin_crash_probe WHERE id=:value)"), {"value": value}))

        registry.register_action(DbAdminAction(
            key=f"test.crash_before_handler.{value}", phase=phase, checksum="v1",
            predicate=lambda delta: delta.table_added("dbadmin_crash_probe"),
            handler=handler, postcondition=complete,
        ))
    try:
        first = await synchronize_database(target_registry=registry, _atlas_effect=crash_after_ddl)
        assert first.verdict is DbAdminVerdict.FATAL
        second = await synchronize_database(target_registry=registry)
        assert not second.transitions.table_added("dbadmin_crash_probe")
        assert second.verdict is DbAdminVerdict.CONVERGED
        async with engine.connect() as connection:
            assert list(await connection.scalars(text("SELECT id FROM dbadmin_crash_probe ORDER BY id"))) == [1, 2]
    finally:
        async with engine.begin() as connection:
            await connection.execute(text("DROP TABLE IF EXISTS dbadmin_crash_probe"))
            await connection.execute(text("DELETE FROM dbadmin_actions WHERE key LIKE 'test.crash_before_handler.%'"))
        await engine.dispose()


@pytest.mark.asyncio
async def test_expansion_preserves_referenced_unique_keys_until_source_columns_contract():
    from sqlalchemy import ForeignKeyConstraint, UniqueConstraint
    canonical=load_target_metadata()
    initial=_copy_metadata(canonical)
    Table("dbadmin_source_parent",initial,Column("id",Integer,primary_key=True),Column("legacy",Integer),UniqueConstraint("id","legacy",name="uq_dbadmin_source_identity"))
    Table("dbadmin_source_child",initial,Column("id",Integer,primary_key=True),Column("parent_id",Integer),Column("legacy",Integer),ForeignKeyConstraint(["parent_id","legacy"],["dbadmin_source_parent.id","dbadmin_source_parent.legacy"],name="fk_dbadmin_source_identity"))
    evolved=_copy_metadata(canonical)
    Table("dbadmin_source_parent",evolved,Column("id",Integer,primary_key=True))
    Table("dbadmin_source_child",evolved,Column("id",Integer,primary_key=True),Column("parent_id",Integer))
    scope=DbAdminDdlFilters()
    try:
        await apply_target(render_target_sql(initial),scope=scope)
        async with engine.begin() as connection:
            await connection.execute(text("INSERT INTO dbadmin_source_parent VALUES(1,17)"))
            await connection.execute(text("INSERT INTO dbadmin_source_child VALUES(2,1,17)"))
        await apply_target(render_target_sql(evolved),scope=scope,preserve_data=True)
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT legacy FROM dbadmin_source_child WHERE id=2"))==17
            assert await connection.scalar(text("SELECT EXISTS(SELECT 1 FROM pg_constraint WHERE conname='uq_dbadmin_source_identity')"))
        await apply_target(render_target_sql(evolved),scope=scope)
        async with engine.connect() as connection:
            assert not await connection.scalar(text("SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_name='dbadmin_source_child' AND column_name='legacy')"))
            assert await connection.scalar(text("SELECT parent_id FROM dbadmin_source_child WHERE id=2"))==1
    finally:
        await apply_target(render_target_sql(canonical),scope=scope)
        await engine.dispose()


@pytest.mark.asyncio
async def test_expansion_can_still_replace_an_index_with_the_same_name():
    from sqlalchemy import Index
    canonical=load_target_metadata()
    initial=_copy_metadata(canonical)
    parent=Table("dbadmin_index_replacement",initial,Column("id",Integer,primary_key=True),Column("code",String),Column("label",String))
    Index("ix_dbadmin_replacement",parent.c.code,unique=True)
    evolved=_copy_metadata(canonical)
    parent=Table("dbadmin_index_replacement",evolved,Column("id",Integer,primary_key=True),Column("code",String),Column("label",String))
    Index("ix_dbadmin_replacement",parent.c.label,unique=True)
    scope=DbAdminDdlFilters()
    try:
        await apply_target(render_target_sql(initial),scope=scope)
        await apply_target(render_target_sql(evolved),scope=scope,preserve_data=True)
        async with engine.connect() as connection:
            definition=await connection.scalar(text("SELECT indexdef FROM pg_indexes WHERE indexname='ix_dbadmin_replacement'"))
            assert "(label)" in definition
            assert "UNIQUE" in definition
    finally:
        await apply_target(render_target_sql(canonical),scope=scope)
        await engine.dispose()


@pytest.mark.asyncio
async def test_expansion_preserves_foreign_key_until_cyclic_replacement_is_populated():
    from sqlalchemy import ForeignKey

    canonical = load_target_metadata()
    initial = _copy_metadata(canonical)
    Table("dbadmin_legacy_parent", initial, Column("id", Integer, primary_key=True))
    Table("dbadmin_existing_child", initial,
          Column("id", Integer, primary_key=True),
          Column("parent_id", Integer, ForeignKey(
              "dbadmin_legacy_parent.id", name="fk_dbadmin_retarget")))
    evolved = _copy_metadata(canonical)
    Table("dbadmin_legacy_parent", evolved, Column("id", Integer, primary_key=True))
    Table("dbadmin_new_parent", evolved, Column("id", Integer, primary_key=True),
          Column("child_id", Integer, ForeignKey(
              "dbadmin_existing_child.id", name="fk_dbadmin_cycle")))
    Table("dbadmin_existing_child", evolved,
          Column("id", Integer, primary_key=True),
          Column("parent_id", Integer, ForeignKey(
              "dbadmin_new_parent.id", name="fk_dbadmin_retarget")))
    scope = DbAdminDdlFilters()
    try:
        await apply_target(render_target_sql(initial), scope=scope)
        async with engine.begin() as connection:
            await connection.execute(text("INSERT INTO dbadmin_legacy_parent VALUES (1)"))
            await connection.execute(text("INSERT INTO dbadmin_existing_child VALUES (2, 1)"))
        await apply_target(render_target_sql(evolved), scope=scope, preserve_data=True)
        async with engine.begin() as connection:
            assert await connection.scalar(text(
                "SELECT confrelid::regclass::text FROM pg_constraint "
                "WHERE conname='fk_dbadmin_retarget'"
            )) == "dbadmin_legacy_parent"
            await connection.execute(text("INSERT INTO dbadmin_new_parent VALUES (1, 2)"))
        await apply_target(render_target_sql(evolved), scope=scope)
        async with engine.connect() as connection:
            assert await connection.scalar(text(
                "SELECT confrelid::regclass::text FROM pg_constraint "
                "WHERE conname='fk_dbadmin_retarget'"
            )) == "dbadmin_new_parent"
            assert await connection.scalar(text(
                "SELECT parent_id FROM dbadmin_existing_child WHERE id=2"
            )) == 1
        replay = await apply_target(render_target_sql(evolved), scope=scope, preserve_data=True)
        assert not replay.changed
    finally:
        await apply_target(render_target_sql(canonical), scope=scope)
        await engine.dispose()
