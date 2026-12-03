"""A malformed contribution cannot partially overwrite permanent data."""

from dataclasses import replace
from datetime import datetime, timezone
from unittest.mock import AsyncMock

import pytest
from sqlalchemy import Column, DateTime, Integer, MetaData, String, Table, select, text

from core import settings
from core.dbadmin import DbAdminVerdict, orchestrator
from core.dbadmin import DbAdminDataSource, DbAdminDataset, DbAdminDatasetResult, DbAdminRegistry
from core.dbadmin.dataset import reconcile_dataset
from core.dbadmin.registry import DbAdminAction, DbAdminEnumMapping, DbAdminReconciler
from core.dbadmin.contracts import DbAdminPhase
from core.dbadmin._internal.dataset_merge import merge_plain_dataset
from core.dbadmin.actions import run_datasets


@pytest.mark.asyncio
@pytest.mark.parametrize("delete_missing", [False, True])
async def test_empty_dataset_preserves_removal_policy_and_runs_callback(db, delete_missing):
    await db.execute(text("CREATE TEMP TABLE empty_dataset_test (id integer PRIMARY KEY) ON COMMIT DROP"))
    table = Table("empty_dataset_test", MetaData(), Column("id", Integer, primary_key=True))
    await db.execute(table.insert().values(id=1))
    after = AsyncMock()
    dataset = DbAdminDataset("empty", table, ("id",), (), delete_missing=delete_missing, after_merge=after)
    result = await reconcile_dataset(db, dataset)
    assert result == DbAdminDatasetResult(removed=int(delete_missing))
    after.assert_awaited_once_with(db, result)
    assert (await db.scalars(select(table.c.id))).all() == ([] if delete_missing else [1])


@pytest.mark.asyncio
@pytest.mark.parametrize("fault", ["empty_key", "unknown_key", "unknown_update", "unknown_merger", "unknown_column",
    "audit_column", "missing_key", "unhashable_key", "duplicate_key"])
async def test_invalid_dataset_is_rejected_before_any_sql_or_side_effect(db, fault):
    table = Table("dataset_validation_only", MetaData(), Column("id", Integer), Column("label", String), Column("created_at", DateTime))
    after = AsyncMock()
    definition = DbAdminDataset(key="invalid", table=table, natural_key=("id",), rows=({"id": 1, "label": "keep"},), after_merge=after)
    changes = {
        "empty_key": {"natural_key": ()}, "unknown_key": {"natural_key": ("missing",)},
        "unknown_update": {"update_columns": ("missing",)}, "unknown_merger": {"column_mergers": {"missing": lambda a, b: b}},
        "unknown_column": {"rows": ({"id": 1, "missing": "bad"},)},
        "audit_column": {"rows": ({"id": 1, "created_at": datetime.now(timezone.utc)},)},
        "missing_key": {"rows": ({"label": "no identity"},)}, "unhashable_key": {"rows": ({"id": []},)},
        "duplicate_key": {"rows": ({"id": 1}, {"id": 1})},
    }[fault]
    # The table deliberately does not exist: SQL access would fail instead of validation.
    with pytest.raises(ValueError):
        await reconcile_dataset(db, replace(definition, **changes))
    after.assert_not_awaited()
    assert db.is_active


@pytest.mark.parametrize("kind", ["source", "action", "reconciler", "enum"])
def test_duplicate_contributions_cannot_replace_existing_ownership(kind):
    registry = DbAdminRegistry()
    if kind == "source":
        register, first, other = registry.register_data_source, DbAdminDataSource("owner", lambda: ()), DbAdminDataSource("owner", lambda: ())
    elif kind == "action":
        first = DbAdminAction("owner", DbAdminPhase.AFTER_EXPAND, "v1", lambda _: True, AsyncMock(), AsyncMock())
        register, other = registry.register_action, replace(first, checksum="v2")
    elif kind == "reconciler":
        first = DbAdminReconciler("owner", AsyncMock())
        register, other = registry.register_reconciler, replace(first, handler=AsyncMock())
    else:
        first = DbAdminEnumMapping("owner", {"old": "new"})
        register, other = registry.register_enum_mapping, DbAdminEnumMapping("owner", {"old": "lost"})
    register(first)
    with pytest.raises(ValueError, match="Duplicate"):
        register(other)
    if kind == "enum":
        assert registry.enum_mapping("owner").values == {"old": "new"}


@pytest.mark.parametrize("fault", ["missing", "cycle"])
def test_unresolvable_reconciler_dependencies_stop_before_execution(fault):
    registry = DbAdminRegistry()
    first, second = AsyncMock(), AsyncMock()
    registry.register_reconciler(DbAdminReconciler("first", first, depends_on=("second",)))
    if fault == "cycle":
        registry.register_reconciler(DbAdminReconciler("second", second, depends_on=("first",)))
    with pytest.raises(ValueError, match="unknown" if fault == "missing" else "cycle"):
        _ = registry.reconcilers
    first.assert_not_called()
    second.assert_not_called()


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["dataset", "reconciler"])
@pytest.mark.parametrize("required", [False, True])
async def test_failed_contribution_is_reported_and_independent_contribution_still_runs(db, kind, required):
    from core.dbadmin.actions import run_datasets, run_reconcilers
    from core import settings
    completed = []
    async def fail(session):
        raise ValueError("bad configuration " + settings.POSTGRES_PASSWORD + "\x00")
    async def succeed(session):
        completed.append(True)
        return ()
    registry = DbAdminRegistry()
    if kind == "dataset":
        table = Table("users", MetaData(), Column("id", Integer))
        registry.register_data_source(DbAdminDataSource("source", lambda: (
            DbAdminDataset("first", table, ("id",), fail, required=required),
            DbAdminDataset("second", table, ("id",), succeed),
        )))
        issues = await run_datasets(registry)
    else:
        registry.register_reconciler(DbAdminReconciler("first", fail, required=required))
        registry.register_reconciler(DbAdminReconciler("second", succeed))
        issues = await run_reconcilers(registry)
    assert completed == [True]
    assert len(issues) == 1 and issues[0].fatal == required
    assert issues[0].object_name == "first"
    assert settings.POSTGRES_PASSWORD not in issues[0].message and "\x00" not in issues[0].message


@pytest.mark.asyncio
async def test_real_coordinator_owns_data_and_keeps_mixed_dependency_order(committed_database, monkeypatch, tmp_path):
    from core.dbadmin import actions
    from core.params import Params
    from core.params.dbadmin import register_dbadmin as register_params
    from core.storage.dbadmin import register_dbadmin as register_storage

    registry = DbAdminRegistry()
    observed = []
    root = tmp_path / "synthetic-store"
    root.mkdir()
    monkeypatch.setattr(type(settings), "GALARIS_FILE_ROOT", str(root))
    monkeypatch.setenv(Params.BROWSER_SESSION_TTL_SECONDS, "91")
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)

    async def delegated(*_args):
        pytest.fail("The coordinator must not delegate a compiled effect or an entire data phase")

    monkeypatch.setattr(orchestrator, "run_datasets", delegated)
    monkeypatch.setattr(orchestrator, "run_reconcilers", delegated)
    monkeypatch.setattr(actions, "merge_native_dataset", delegated)
    monkeypatch.setattr(actions, "run_native_reconciler", delegated)

    async def after_privileges(session, counts):
        assert await session.scalar(text("SELECT count(*) FROM privileges")) > 0
        observed.append(("committed", counts.inserted + counts.updated))

    registry.register_native_datasets(
        "core.authorize",
        after_commit=lambda key: after_privileges if key == "core.authorize.privileges" else None,
    )
    register_params(registry)
    register_storage(registry)
    async with committed_database.begin() as session:
        await session.execute(text("DELETE FROM file_stores WHERE code = 'disk'"))
        await session.execute(text("DELETE FROM params WHERE name = :name"), {"name": Params.BROWSER_SESSION_TTL_SECONDS})

    async def legacy_rows(session):
        setting = await session.scalar(text("SELECT value FROM params WHERE name = :name"),
                                       {"name": Params.BROWSER_SESSION_TTL_SECONDS})
        observed.append(("legacy dataset", setting))
        return ()

    async def legacy_reconciler(session):
        disk = await session.scalar(text("SELECT id FROM file_stores WHERE code = 'disk'"))
        assert str(disk) == (root / ".store-uuid").read_text().strip()
        observed.append(("legacy reconciler", disk))

    params_table = Table("params", MetaData(), Column("name", String, primary_key=True))
    registry.register_data_source(DbAdminDataSource("synthetic.source", lambda: (
        DbAdminDataset("synthetic.dataset", params_table, ("name",), legacy_rows,
                       depends_on=("core.params.declarations",)),
    )))
    registry.register_reconciler(DbAdminReconciler(
        "synthetic.reconciler", legacy_reconciler,
        depends_on=("synthetic.dataset", "core.storage.pending_purges"),
    ))

    for _ in range(2):
        result = await orchestrator.synchronize_database(target_registry=registry)
        assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
    first, replay = observed[:3], observed[3:]
    assert first == replay
    assert first[:2] == [("committed", 0), ("legacy dataset", "91")]


@pytest.mark.asyncio
@pytest.mark.parametrize("only_null", [False, True])
async def test_native_dataset_uses_typed_keys_and_preserves_owned_columns(committed_database, only_null):
    async with committed_database.begin() as session:
        await session.execute(text("""
            CREATE TABLE public.dataset_probe (
                scope integer, code text, label text DEFAULT 'server label',
                note text DEFAULT 'server note', updated_at timestamptz,
                deleted_at timestamptz, deleted_by integer
            )
        """))
        await session.execute(text("""
            INSERT INTO public.dataset_probe (scope, code, label, note, deleted_at, deleted_by) VALUES
                (NULL, 'restore', 'Administrator label', NULL, now(), 12),
                (1, 'leave', 'Administrator label', 'Administrator note', NULL, NULL),
                (NULL, 'remove', 'Outdated label', NULL, NULL, NULL)
        """))
    # The descriptor supplies identity only. Column types and history fields
    # come from PostgreSQL, including a NULL component of the natural key.
    table = Table("dataset_probe", MetaData())
    dataset = DbAdminDataset(
        "test.native", table, ("scope", "code"), (
            {"scope": None, "code": "restore", "label": "Software label", "note": "Deferred default"},
            {"scope": "01", "code": "leave"},
            {"scope": 2, "code": "create", "note": "New note"},
        ),
        update_columns=("label", "note"), update_only_null=only_null, delete_missing=True,
    )
    assert await merge_plain_dataset(dataset) == DbAdminDatasetResult(inserted=1, updated=1, restored=1, removed=1)
    async def evidence():
        async with committed_database() as session:
            return {row.code: row for row in await session.execute(text("""
                SELECT code, label, note, updated_at, deleted_at, deleted_by, xmin::text AS receipt
                FROM public.dataset_probe
            """))}
    first = await evidence()
    assert await merge_plain_dataset(dataset) == DbAdminDatasetResult()
    assert await evidence() == first
    assert first["create"].label == "server label"
    assert first["leave"].note == "Administrator note" and first["leave"].updated_at is None
    assert first["restore"].label == ("Administrator label" if only_null else "Software label")
    assert first["restore"].note == "Deferred default"
    assert first["restore"].deleted_at is None and first["restore"].deleted_by is None
    assert first["restore"].updated_at is not None
    assert first["remove"].deleted_at is not None and first["remove"].updated_at is not None


@pytest.mark.asyncio
@pytest.mark.parametrize("fault", ["later_constraint", "duplicate_normalized_key"])
async def test_native_dataset_rolls_back_without_blocking_an_independent_dataset(committed_database, fault):
    async with committed_database.begin() as session:
        await session.execute(text("""
            CREATE TABLE public.dataset_probe (
                code integer PRIMARY KEY, label text CHECK (label <> 'forbidden'), other text)
        """))
        await session.execute(text("INSERT INTO public.dataset_probe(code, label) VALUES (1, 'original')"))
    table = Table("dataset_probe", MetaData())
    second_row = (
        {"code": 2, "label": "forbidden", "other": "second field set"}
        if fault == "later_constraint" else {"code": "01", "label": "duplicate"}
    )
    registry = DbAdminRegistry()
    registry.register_data_source(DbAdminDataSource("test.native", lambda: (
        DbAdminDataset("test.failure", table, ("code",), ({"code": 1, "label": "rewrite"}, second_row)),
        DbAdminDataset("test.success", table, ("code",), ({"code": 3, "label": "independent"},)),
    )))
    issues = await run_datasets(registry)
    assert len(issues) == 1 and issues[0].object_name == "test.failure" and issues[0].fatal
    assert ("insert DbAdmin dataset rows" if fault == "later_constraint" else "duplicate dataset natural key") in issues[0].message
    async with committed_database() as session:
        assert (await session.execute(text(
            "SELECT code, label FROM public.dataset_probe ORDER BY code"
        ))).all() == [(1, "original"), (3, "independent")]
