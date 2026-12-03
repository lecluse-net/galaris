"""Reconcile synthetic managed volumes through DbAdmin's real native command."""

from io import StringIO
from pathlib import Path
from uuid import UUID, uuid4

import pytest
from loguru import logger
from sqlalchemy import select, text

from core import settings
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_reconcilers
from core.storage import FileAlias, StoredFile, file_path, register_file, retire_file_reference
from core.storage import dbadmin
from core.storage.models import FileStore, StoredFileDerivative


@pytest.fixture
def registry():
    registry = DbAdminRegistry()
    dbadmin.register_dbadmin(registry)
    return registry


@pytest.mark.asyncio
@pytest.mark.parametrize("existing_marker", [False, True])
async def test_dbadmin_binds_disk_once_and_refuses_a_mismatched_mount(
    committed_database, registry, existing_marker,
):
    marker = Path(settings.GALARIS_FILE_ROOT) / ".store-uuid"
    marker.unlink(missing_ok=True)
    orphan = uuid4()
    if existing_marker:
        marker.write_text(str(orphan))
    async with committed_database() as session:
        await session.execute(text("DELETE FROM file_stores WHERE code='disk'"))
        await session.commit()

    observed: UUID | None = orphan if existing_marker else None
    for _ in range(2):
        assert await run_reconcilers(registry) == ()
        bound = UUID(marker.read_text())
        async with committed_database() as session:
            assert await session.scalar(select(FileStore.id).where(FileStore.code == "disk")) == bound
        if observed is not None:
            assert bound == observed
        observed = bound

    marker.unlink()
    issues = await run_reconcilers(registry)
    assert any(issue.object_name == "core.storage.disk_identity" and issue.fatal
               and "missing or replaced" in issue.message for issue in issues)
    assert not marker.exists()
    marker.write_text(str(uuid4()))
    assert any(issue.object_name == "core.storage.disk_identity" and issue.fatal
               for issue in await run_reconcilers(registry))
    async with committed_database() as session:
        assert await session.scalar(select(FileStore.id).where(FileStore.code == "disk")) == observed


@pytest.mark.asyncio
async def test_dbadmin_completes_interrupted_unlink_without_touching_live_or_unverified_bytes(
    committed_database, registry, tmp_path,
):
    kinds = ("unlinked", "valid", "corrupt", "referenced", "escaped", "live")
    identifiers = {kind: uuid4() for kind in kinds}
    paths = {kind: file_path(identifier) for kind, identifier in identifiers.items()}
    async with committed_database() as session:
        for kind, identifier in identifiers.items():
            path = paths[kind]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(kind.encode())
            uri = f"document://synthetic/{identifier}"
            await register_file(identifier, name=f"{kind}.txt", media_type="text/plain", alias=uri, session=session)
            if kind != "live":
                assert await retire_file_reference(uri, session=session) == [identifier]
        # A stale or inconsistent alias must still forbid unlinking.
        session.add(FileAlias(uri="archive://synthetic/protected", file_id=identifiers["referenced"]))
        tracked = {"valid", "corrupt", "referenced", "escaped"}
        session.add_all([
            StoredFileDerivative(file_id=identifiers[kind], namespace="synthetic",
                                 fingerprint="0" * 64, payload={"text": "synthetic"})
            for kind in tracked
        ])
        await session.commit()

    paths["unlinked"].unlink()  # crash after unlink, before writing the purge receipt
    paths["corrupt"].write_bytes(b"synthetic mismatched bytes")
    outside = tmp_path / "outside.txt"
    outside.write_bytes(b"escaped")
    paths["escaped"].unlink()
    paths["escaped"].symlink_to(outside)

    notices = StringIO()
    sink = logger.add(notices, level="ERROR", format="{message}")
    try:
        for _ in range(2):
            assert await run_reconcilers(registry) == ()
    finally:
        logger.remove(sink)
    for reason in (
        "failed integrity verification", "A referenced managed file cannot be purged",
        "A managed file must be a regular file",
    ):
        assert notices.getvalue().count(reason) == 2
    async with committed_database() as session:
        rows = (await session.scalars(select(StoredFile).where(StoredFile.id.in_(identifiers.values()))
                                     .execution_options(include_historized=True))).all()
        assert {file.id for file in rows if file.purged_at is not None} == {
            identifiers["unlinked"], identifiers["valid"],
        }
        assert set(await session.scalars(select(StoredFileDerivative.file_id).where(
            StoredFileDerivative.file_id.in_([identifiers[kind] for kind in tracked]),
        ))) == {identifiers[kind] for kind in tracked - {"valid"}}
    assert not paths["valid"].exists() and not paths["unlinked"].exists()
    assert paths["corrupt"].read_bytes() == b"synthetic mismatched bytes"
    assert paths["referenced"].read_bytes() == b"referenced"
    assert paths["escaped"].is_symlink() and outside.read_bytes() == b"escaped"
    assert paths["live"].read_bytes() == b"live"


@pytest.mark.asyncio
async def test_dbadmin_purge_advances_past_a_deferred_tombstone_and_replays(committed_database, registry):
    protected = UUID("5dbad111-0000-4000-8000-000000000001")
    async with committed_database.begin() as session:
        await session.execute(text("""
            WITH synthetic AS (
                SELECT '5dbad111-0000-4000-8000-' || lpad(number::text, 12, '0') AS value
                FROM generate_series(1, 501) AS number
            )
            INSERT INTO public.files (id, name, media_type, size_bytes, sha256, backend, storage_key, deleted_at)
            SELECT value::uuid, 'Synthetic tombstone', 'text/plain', 0,
                   repeat('0', 64), 'disk', '5d/ba/' || value, now()
            FROM synthetic
        """))
        session.add(FileAlias(uri="archive://synthetic/oldest-protected", file_id=protected))
    assert await run_reconcilers(registry) == ()

    async def evidence():
        async with committed_database() as session:
            return (await session.execute(text("""
                SELECT id, purged_at, xmin::text FROM public.files
                WHERE name = 'Synthetic tombstone' ORDER BY id
            """))).all()

    first = await evidence()
    assert len(first) == 501 and [row.id for row in first if row.purged_at is None] == [protected]
    assert await run_reconcilers(registry) == ()
    assert await evidence() == first


@pytest.mark.asyncio
async def test_dbadmin_retries_unlink_after_postgres_rejected_its_receipt(committed_database, registry):
    identifier = uuid4()
    path = file_path(identifier)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"Synthetic committed tombstone")
    uri = f"document://synthetic/{identifier}"
    async with committed_database() as session:
        await register_file(identifier, name="Synthetic.txt", media_type="text/plain", alias=uri, session=session)
        assert await retire_file_reference(uri, session=session) == [identifier]
        await session.execute(text("""
            CREATE FUNCTION public.reject_synthetic_purge() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN RAISE EXCEPTION 'synthetic rejected purge receipt'; END; $$
        """))
        await session.execute(text("""
            CREATE TRIGGER reject_synthetic_purge BEFORE UPDATE OF purged_at ON public.files
            FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_purge()
        """))
        await session.commit()

    receipt = select(StoredFile.purged_at).where(StoredFile.id == identifier).execution_options(include_historized=True)
    issues = await run_reconcilers(registry)
    assert any(issue.object_name == "core.storage.pending_purges" and not issue.fatal
               and "synthetic rejected purge receipt" in issue.message for issue in issues)
    assert not path.exists()
    async with committed_database() as session:
        assert await session.scalar(receipt) is None
        await session.execute(text("DROP TRIGGER reject_synthetic_purge ON public.files"))
        await session.execute(text("DROP FUNCTION public.reject_synthetic_purge()"))
        await session.commit()

    assert await run_reconcilers(registry) == ()
    async with committed_database() as session:
        assert await session.scalar(receipt) is not None
