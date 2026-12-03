"""Exercise the compiled preview recovery action on isolated release mounts and PostgreSQL."""

import shutil
from pathlib import Path
from uuid import uuid4

import pytest
from sqlalchemy import text

from app.document.dbadmin import register_thumbnail_migration
from core.dbadmin import DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.actions import run_actions
from core.settings import settings


@pytest.mark.asyncio
async def test_thumbnail_receipt_refuses_an_escaped_cache_and_resumes_without_touching_other_previews(dbadmin_db, tmp_path):
    db = dbadmin_db
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB.startswith("test_concurrency_")
    root = Path(settings.GALARIS_THUMBNAIL_ROOT)
    root.mkdir(parents=True, exist_ok=True)
    documents = root / "documents"
    shared = root / f"synthetic-shared-{uuid4()}"
    assert not documents.exists() and not documents.is_symlink()
    outside = tmp_path / "outside"
    outside.mkdir()
    original = outside / "synthetic-original.png"
    original.write_bytes(b"not a cache file")
    documents.symlink_to(outside, target_is_directory=True)

    registry = DbAdminRegistry()
    register_thumbnail_migration(registry)
    key = "app.memory.document_thumbnail_pointer"
    assert registry.native_action_keys("app.document.thumbnails") == {key}
    receipt = text("SELECT status, checksum FROM dbadmin_actions WHERE key = :key")
    checksum = "single-document-thumbnail-without-revision-sidecars-v1"

    async def phase(delta, status):
        results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, delta)
        assert [(result.key, result.status) for result in results] == [(key, status)], (results, issues)
        persisted = (await db.execute(receipt, {"key": key})).one()
        await db.commit()
        assert (persisted.status, persisted.checksum) == (status.value, checksum)
        return results[0].message

    try:
        unrelated = SchemaTransitionSet(added_columns=frozenset({"documents.filename"}))
        assert await run_actions(registry, DbAdminPhase.AFTER_EXPAND, unrelated) == ((), ())
        # A previous Python binary already staged the obligation. No column
        # delta is required to resume it in the compiled catalogue.
        await db.execute(text("""INSERT INTO dbadmin_actions (key, phase, checksum, status)
            VALUES (:key, 'after_expand', :checksum, 'deferred')
            ON CONFLICT (key) DO UPDATE SET status='deferred', finished_at=NULL"""), {"key": key, "checksum": checksum})
        await db.commit()
        assert "legacy Document previews" in await phase(SchemaTransitionSet(), DbAdminActionStatus.FAILED)
        assert original.read_bytes() == b"not a cache file"

        documents.unlink()
        document, thumbnail = uuid4(), uuid4()
        old = documents / str(document)
        current = documents / document.hex[:2] / document.hex[2:4] / str(document)
        old.mkdir(parents=True)
        current.mkdir(parents=True)
        shared.mkdir()
        preserved = {
            current / f"{thumbnail}.webp": b"current WebP",
            old / f"{uuid4().hex.upper()}.webp": b"legacy UUID WebP",
            old / "ordinary-preview.json": b"ordinary metadata in documents",
            shared / "other-preview.png": b"shared source preview outside documents",
            original: b"not a cache file",
        }
        for path, data in preserved.items():
            path.write_bytes(data)
        obsolete = [old / "old.png", old / "old.revision.json", current / f"{'a' * 64}.webp"]
        for path in obsolete:
            path.write_bytes(b"obsolete capture")
        obsolete[0].unlink()  # prior attempt already removed one obsolete file
        nested_link = current / "escaped-directory"
        nested_link.symlink_to(outside, target_is_directory=True)
        capture_link = old / "escaped-preview.png"
        capture_link.symlink_to(original)

        await phase(SchemaTransitionSet(), DbAdminActionStatus.APPLIED)
        assert all(not path.exists() for path in obsolete)
        assert nested_link.is_symlink() and capture_link.is_symlink()
        assert {path: path.read_bytes() for path in preserved} == preserved
        assert await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet()) == ((), ())
        await phase(SchemaTransitionSet(added_tables=frozenset({"documents"})), DbAdminActionStatus.ALREADY_SATISFIED)
        await phase(SchemaTransitionSet(added_columns=frozenset({"documents.thumbnail_id"})), DbAdminActionStatus.ALREADY_SATISFIED)
        assert {path: path.read_bytes() for path in preserved} == preserved
    finally:
        if documents.is_symlink():
            documents.unlink()
        elif documents.exists():
            shutil.rmtree(documents)
        if shared.exists():
            shutil.rmtree(shared)
