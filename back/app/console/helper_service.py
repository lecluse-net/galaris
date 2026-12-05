"""Install the versioned enhanced-console helper on an SSH connection."""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Mapping
from functools import lru_cache
from io import BytesIO
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile, ZipInfo

from loguru import logger

from .connection_service import resolve_connection
from .schemas import ConsoleHelperInstallResult
from .ssh_client import SshExecutionTransport


HELPER_VERSION = "2"
_HELPER_ASSET = Path(__file__).with_name("assets") / "galaris-exec"
_editor_assets: Callable[[str | None], Mapping[str, bytes]] | None = None
_editor_setup: Callable[[int, str], Awaitable[None]] | None = None


def register_helper_editor(assets: Callable[[str | None], Mapping[str, bytes]],
                           setup: Callable[[int, str], Awaitable[None]]) -> None:
    global _editor_assets, _editor_setup
    _editor_assets = assets
    _editor_setup = setup
    helper_payload.cache_clear()


@lru_cache(maxsize=3)
def helper_payload(architecture: str | None = None) -> bytes:
    payload = _HELPER_ASSET.read_bytes()
    if not payload.startswith(b"#!/usr/bin/env python3\n"):
        raise RuntimeError("The packaged galaris-exec helper is invalid")
    if _editor_assets is None:
        return payload
    executable = BytesIO()
    executable.write(payload.splitlines(keepends=True)[0])
    with ZipFile(executable, "w") as archive:
        for name, content in sorted({"__main__.py": payload, **_editor_assets(architecture)}.items()):
            archive.writestr(ZipInfo(name), content, compress_type=ZIP_STORED if name.endswith(".tar.gz") else ZIP_DEFLATED)
    return executable.getvalue()


async def install_connection_helper(
    connection_id: int,
) -> ConsoleHelperInstallResult:
    transport = SshExecutionTransport(await resolve_connection(connection_id))
    try:
        initial = await transport.status()
        if not (
            initial.reachable
            and initial.authenticated
            and initial.host_key_verified
            and initial.home_writable
            and initial.sftp_available
        ):
            raise RuntimeError(
                initial.error
                or "The standard SSH connection must pass its test before installation"
            )
        path = await transport.install_helper(
            helper_payload(await transport.editor_architecture() if _editor_assets else None),
            expected_version=HELPER_VERSION,
        )
        result = await transport.status()
        if (
            not result.galaris_exec_available
            or result.mode != "enhanced"
            or not result.operation_recovery_available
        ):
            raise RuntimeError("galaris-exec was installed but its verification failed")
        if _editor_setup is not None and transport.config.host != "ssh-executor":
            await _editor_setup(connection_id, path)
    finally:
        await transport.close()

    logger.info(
        "galaris-exec installed: connection={} host={} path={} version={}",
        connection_id,
        transport.config.host,
        path,
        HELPER_VERSION,
    )
    return ConsoleHelperInstallResult(
        connection_id=connection_id,
        path=path,
        version=HELPER_VERSION,
        status=result,
    )
