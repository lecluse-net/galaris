"""Install the versioned enhanced-console helper on an SSH connection."""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Mapping
from functools import lru_cache
from io import BytesIO
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile, ZipInfo

from loguru import logger
from sqlalchemy import select

from app.connection import Connection
from app.connection.facade import delete_param, get_connection, get_params_as_dict, validate_params
from core.database import get_db

from .connection_service import resolve_connection
from .contracts import SshConnectionConfig
from .exec_credentials import forget_removed_exec_authorizations, lock_exec_authorizations_for_removal
from .schemas import ConsoleHelperInstallResult
from .ssh_client import SshExecutionTransport


HELPER_VERSION = "2"
_HELPER_ASSET = Path(__file__).with_name("assets") / "galaris-exec"
_editor_assets: Callable[[str | None], Mapping[str, bytes]] | None = None
_editor_setup: Callable[[int, str], Awaitable[None]] | None = None
_native_installer: Callable[[int], Awaitable[ConsoleHelperInstallResult]] | None = None


def register_helper_editor(assets: Callable[[str | None], Mapping[str, bytes]],
                           setup: Callable[[int, str], Awaitable[None]],
                           native_installer: Callable[[int], Awaitable[ConsoleHelperInstallResult]] | None = None) -> None:
    global _editor_assets, _editor_setup, _native_installer
    _editor_assets = assets
    _editor_setup = setup
    _native_installer = native_installer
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
    config = await resolve_connection(connection_id)
    if _native_installer is not None and config.host != "ssh-executor":
        return await _native_installer(connection_id)
    transport = SshExecutionTransport(config)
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


async def uninstall_connection_helper(connection_id: int) -> None:
    config = await resolve_connection(connection_id)
    if config.host == "ssh-executor":
        raise ValueError("The embedded galaris-exec is managed by Galaris")
    authorizations = await lock_exec_authorizations_for_removal(config)
    transport = SshExecutionTransport(config)
    try:
        if authorizations:
            for authorization in authorizations:
                await transport.uninstall_native_exec(authorization)
            await forget_removed_exec_authorizations(config)
            await get_db().commit()
            return

        connection = await get_connection(connection_id)
        if connection is None or await resolve_connection(connection_id) != config:
            raise ValueError("The Console configuration changed before uninstallation")
        if await shared_legacy_helper(config):
            raise ValueError("Another Console connection shares this legacy installation and its SSH account")
        if config.code_runtime_token is not None:
            await validate_params(connection.service_id, {
                "code_runtime_port": str(config.code_runtime_port or 8766),
                "code_runtime_token": "uninstall-preflight",
            })
        _, removed_editor = await transport.uninstall_legacy_exec(helper_payload())
        if removed_editor:
            await delete_param(connection_id, "code_runtime_port", commit=False)
            await delete_param(connection_id, "code_runtime_token", commit=False)
        await get_db().commit()
    finally:
        await transport.close()


async def shared_legacy_helper(config: SshConnectionConfig) -> bool:
    """Keep a per-account legacy helper while another Console still uses it."""
    connection = await get_connection(config.connection_id)
    if connection is None:
        raise ValueError("Console unavailable")
    peers = await get_db().scalars(select(Connection).where(
        Connection.service_id == connection.service_id, Connection.id != connection.id,
    ))
    for peer in peers:
        _, params = await get_params_as_dict(peer, decrypt_passwords=False)
        if (
            str(params.get("host") or "").casefold() == config.host.casefold()
            and str(params.get("port") or 22) == str(config.port)
            and params.get("username") == config.username
        ):
            try:
                configured_peer = await resolve_connection(peer.id)
            except ValueError:
                return True
            if configured_peer.exec_installation is None:
                return True
    return False
