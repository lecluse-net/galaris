"""Publish the Python execution host's installed versions for signed plugin previews."""

import fcntl
import json
import os
import re
from importlib.metadata import distributions
from pathlib import Path
from tempfile import mkstemp
from typing import IO

from loguru import logger

from core import settings

_host: IO[bytes] | None = None


def publish_locked(name: str, data: bytes) -> IO[bytes]:
    """The Rust reader accepts the inode only while this process holds its lock."""
    directory = settings.PLUGIN_CATALOG_DIRECTORY
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    if directory.is_symlink() or Path(name).name != name or len(data) > 1024 * 1024:
        raise ValueError("Invalid plugin runtime snapshot")
    descriptor, temporary = mkstemp(dir=directory, prefix=".plugin-")
    stream = os.fdopen(descriptor, "wb")
    try:
        fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
        stream.write(data)
        stream.flush()
        os.replace(temporary, directory / name)
        return stream
    except BaseException:
        stream.close()
        Path(temporary).unlink(missing_ok=True)
        raise


def publish_python_host() -> None:
    from .runtime import publish_active_snapshot
    from .service import host_identity

    global _host
    previous, _host = _host, None
    try:
        packages: dict[str, str] = {}
        for distribution in distributions():
            name, version = distribution.name, distribution.version
            if name and version:
                packages.setdefault(re.sub(r"[-_.]+", "-", name).lower(), version)
        data = json.dumps({
            "environment": settings.APP_ENV,
            "version": settings.APP_VERSION,
            "revision": settings.APP_BUILD_REVISION,
            "host_identity": host_identity(),
            "packages": packages,
        }, separators=(",", ":")).encode()
        _host = publish_locked(".python-host.json", data)
    except (OSError, ValueError) as exc:
        logger.warning("Plugin host metadata unavailable ({})", type(exc).__name__)
    finally:
        if previous is not None:
            previous.close()
    publish_active_snapshot()
