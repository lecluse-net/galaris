"""Disposable release mounts for tests of the compiled storage actions."""

import fcntl
from collections.abc import Iterator
from pathlib import Path
from typing import NamedTuple

import pytest

from core.settings import settings


class StorageMounts(NamedTuple):
    managed: Path
    memory: Path
    chat: Path


@pytest.fixture
def native_storage_mounts(monkeypatch: pytest.MonkeyPatch, committed_database) -> Iterator[StorageMounts]:
    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    mounts = StorageMounts(Path("/data/files"), Path("/data/memory"), Path("/data/chat"))
    assert (mounts.managed / ".store-uuid").is_file()
    with (mounts.managed / ".test-native-migration.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)

        def paths() -> set[Path]:
            return {path for mount in mounts for path in mount.rglob("*") if path.is_file()}

        before = paths()
        assert mounts.managed / ".migration/internal-files.json" not in before
        monkeypatch.setattr(type(settings), "GALARIS_FILE_ROOT", str(mounts.managed))
        monkeypatch.setattr(type(settings), "GALARIS_INTERNAL_MESSENGER_ROOT", str(mounts.chat))
        try:
            yield mounts
        finally:
            for path in paths() - before:
                path.unlink()
