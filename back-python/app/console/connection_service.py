"""Resolve immutable SSH console configuration from agent connections."""

from __future__ import annotations

import asyncio
from typing import Any

import asyncssh
from pydantic import SecretStr, ValidationError
from sqlalchemy import select

from app.agent import Agent, list_driver_specs
from app.connection import Connection
from app.connection import connection_service
from app.services import service
from core.database import get_db, release_db_transaction
from core.i18n import render_prompt, tr

from .contracts import SshConnectionConfig
from .schemas import ConsoleSoftwareStatus
from .exec_credentials import active_exec_authorization
from .ssh_client import NATIVE_HELPER_VERSION, SshExecutionTransport


_software_probes = asyncio.Semaphore(4)


async def _message(key: str, **values: Any) -> str:
    return render_prompt(await tr(f"console.errors.{key}"), **values)


def _required(params: dict[str, Any], name: str) -> str:
    value = str(params.get(name) or "").strip()
    if not value:
        raise KeyError(name)
    return value


def _bounded_number(
    params: dict[str, Any],
    name: str,
    default: float,
    minimum: float,
    maximum: float,
) -> float:
    raw = params.get(name)
    if raw in (None, ""):
        return default
    value = float(str(raw))
    if value < minimum or value > maximum:
        raise ValueError(f"{value:g}")
    return value


async def _console_params(connection: Connection) -> dict[str, Any]:
    tool = await service.get_service_by_id(connection.service_id)
    if tool is None or tool.code != "console":
        raise ValueError("Connection is not an SSH console connection")
    _, params = await connection_service.get_params_as_dict(
        connection,
        decrypt_passwords=True,
    )
    return params


async def _config_from_connection(connection: Connection) -> SshConnectionConfig:
    return await _config_from_params(connection.id, await _console_params(connection))


async def _config_from_params(connection_id: int, params: dict[str, Any]) -> SshConnectionConfig:
    try:
        config = SshConnectionConfig(
            connection_id=connection_id,
            host=_required(params, "host"),
            port=int(_bounded_number(params, "port", 22, 1, 65535)),
            username=_required(params, "username"),
            private_key=SecretStr(_required(params, "private_key")),
            private_key_passphrase=(
                SecretStr(str(params["private_key_passphrase"]))
                if params.get("private_key_passphrase")
                else None
            ),
            known_host_key=_required(params, "known_host_key"),
            code_runtime_port=(int(str(params["code_runtime_port"])) if params.get("code_runtime_port") else None),
            code_runtime_token=(SecretStr(str(params["code_runtime_token"])) if params.get("code_runtime_token") else None),
            connect_timeout_s=_bounded_number(
                params, "connect_timeout_s", 10, 1, 120
            ),
            command_timeout_s=_bounded_number(
                params, "command_timeout_s", 300, 1, 86400
            ),
        )
    except KeyError as exc:
        raise ValueError(
            await _message("required_parameter", parameter=exc.args[0])
        ) from exc
    except (TypeError, ValueError, ValidationError) as exc:
        raise ValueError(
            await _message("invalid_parameter", parameter="configuration", value=exc)
        ) from exc
    if config.host != "ssh-executor" and (authorization := await active_exec_authorization(config)) is not None:
        return config.model_copy(update={
            "exec_installation": authorization.installation,
            "exec_signing_key": authorization.encrypted_signing_key,
        })
    return config


async def read_console_software(connection: Connection) -> ConsoleSoftwareStatus:
    """Read effective editor configuration and probe the SSH helper without writing remotely."""
    params = await _console_params(connection)
    host = str(params.get("host") or "").strip()
    result = ConsoleSoftwareStatus()
    if host:
        result.editor_configured = host == "ssh-executor" or bool(
            params.get("code_runtime_port") and params.get("code_runtime_token")
        )
    try:
        config = await _config_from_params(connection.id, params)
        if config.exec_installation is not None:
            result.editor_configured = True
        await release_db_transaction()
        async with asyncio.timeout(12), _software_probes:
            transport = SshExecutionTransport(config)
            try:
                version = await transport.helper_version()
                if version == NATIVE_HELPER_VERSION or (host == "ssh-executor" and version == "2"):
                    result.helper = "current"
                elif version:
                    result.helper = "outdated"
                else:
                    result.helper = "missing"
            finally:
                await transport.close()
    except (ValueError, OSError, asyncssh.Error, RuntimeError):
        pass
    return result


async def resolve_connection(connection_id: int) -> SshConnectionConfig:
    connection = await connection_service.get_connection(connection_id)
    if connection is None:
        raise ValueError(f"Connection {connection_id} not found")
    return await _config_from_connection(connection)


async def resolve_active_connection(connection_id: int) -> SshConnectionConfig:
    """IDE access requires an active target; provisioning may resolve inactive ones."""
    connection = await connection_service.get_connection(connection_id)
    if connection is None or not connection.active:
        raise ValueError("Console unavailable")
    return await _config_from_connection(connection)


async def resolve_ssh_connection(agent_id: int) -> SshConnectionConfig | None:
    """Return the active console connection, decrypted once for the current run."""
    tool = await service.get_service_record("console")
    if tool is None:
        return None
    connection = await get_db().scalar(
        select(Connection).where(
            Connection.agent_id == agent_id,
            Connection.service_id == tool.id,
            Connection.active.is_(True),
        ).execution_options(populate_existing=True)
    )
    return await _config_from_connection(connection) if connection is not None else None


async def require_ssh_connection(agent_id: int) -> SshConnectionConfig:
    config = await resolve_ssh_connection(agent_id)
    if config is None:
        raise ValueError(await _message("connection_missing"))
    return config


async def is_embedded_executor_in_use() -> bool:
    """Return whether a compatible agent uses the embedded SSH executor."""
    tool = await service.get_service_record("console")
    if tool is None:
        return False

    connections = await connection_service.get_connections_by_param(
        service_id=tool.id,
        param_name="host",
        param_value="ssh-executor",
    )
    agent_ids = [connection.agent_id for connection in connections if connection.active]
    drivers = [spec.code for spec in list_driver_specs() if spec.tool_profile.console_execution]
    for offset in range(0, len(agent_ids), 500):
        if await get_db().scalar(
            select(Agent.id).where(
                Agent.id.in_(agent_ids[offset:offset + 500]),
                Agent.agent_driver.in_(drivers),
            ).limit(1)
        ) is not None:
            return True
    return False
