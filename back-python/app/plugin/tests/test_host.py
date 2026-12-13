"""The Rust preview must see only the packages of the current Python API."""

import fcntl
import json
from types import SimpleNamespace

import pytest

from app.plugin import host, runtime, service
from core import settings


def test_running_api_publishes_exact_distribution_versions_and_releases_old_snapshot(monkeypatch, tmp_path):
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_DIRECTORY", tmp_path)
    monkeypatch.setattr(host, "_host", None)
    monkeypatch.setattr(runtime, "_snapshot", None)
    monkeypatch.setattr(runtime, "_publish_to_rust", False)
    monkeypatch.setattr(runtime, "_active", {})
    packages = [SimpleNamespace(name="Test.__Package", version="2.1+local")]
    monkeypatch.setattr(host, "distributions", lambda: packages)
    path = tmp_path / ".python-host.json"
    try:
        host.publish_python_host()
        assert path.stat().st_mode & 0o077 == 0
        with path.open("rb") as first:
            metadata = json.load(first)
            assert metadata["packages"] == {"test-package": "2.1+local"}
            assert metadata["host_identity"] == service.host_identity()
            with pytest.raises(BlockingIOError):
                fcntl.flock(first, fcntl.LOCK_SH | fcntl.LOCK_NB)
            packages.clear()
            host.publish_python_host()
            fcntl.flock(first, fcntl.LOCK_SH | fcntl.LOCK_NB)
            assert json.loads(path.read_bytes())["packages"] == {}
            assert json.loads((tmp_path / ".python-active.json").read_bytes()) == []
    finally:
        for stream in (host._host, runtime._snapshot):
            if stream is not None:
                stream.close()
