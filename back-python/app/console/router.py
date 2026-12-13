"""Administration routes for SSH console connections and the embedded executor."""

from __future__ import annotations

import asyncssh
from fastapi import APIRouter, HTTPException, status
from loguru import logger
from sqlalchemy.exc import SQLAlchemyError

from app.agent import AgentOwnerAssertion, agent_service, current_management_scope, resolve_tool_profile
from app.connection import connection_service
from app.services import service
from core.authorize import Privileges, authorize
from core.database import get_db
from core.i18n import render_prompt, tr
from core.settings import settings

from .connection_service import is_embedded_executor_in_use, read_console_software, resolve_connection
from .helper_service import install_connection_helper, uninstall_connection_helper
from .editor_service import install_connection_editor
from .exec_credentials import ExecCredentialSchemaUnavailable
from .keys import generate_ed25519_keypair
from .manager import embedded_executor_manager
from .provisioning import provision_embedded_console
from .schemas import (
    ConsoleConnectionTest,
    ConsoleSoftwareStatus,
    ConsoleHelperInstallResult,
    ConsoleEditorInstallResult,
    EmbeddedProvisionRequest,
    EmbeddedProvisionResult,
    ExecutorActionRequest,
    ExecutorAvailability,
    ExecutorResponse,
    GeneratedConsoleKey,
    HostKeyScanRequest,
    HostKeyScanResult,
)
from .ssh_client import SshExecutionTransport


router = APIRouter(prefix="/console", tags=["console"])


async def _managed_connection(connection_id: int):
    connection = await connection_service.get_connection(connection_id)
    scope = await current_management_scope()
    if connection is None or not scope.allows(connection.agent_id):
        raise HTTPException(status_code=404, detail="Connection not found")
    return connection


async def _require_global_scope() -> None:
    if not (await current_management_scope()).is_global:
        raise HTTPException(
            status_code=status.HTTP_403_FORBIDDEN,
            detail="Global Agent management is required",
        )


async def _console_service_id() -> int:
    record = await service.get_service_record("console")
    if record is None:
        raise HTTPException(
            status_code=status.HTTP_503_SERVICE_UNAVAILABLE,
            detail="The built-in console tool has not been synchronized yet",
        )
    return record.id


async def _credential_schema_unavailable() -> HTTPException:
    await get_db().rollback()
    command = "make sync-db" if settings.is_dev else "make update"
    detail = render_prompt(await tr("console.errors.credential_schema_unavailable"), command=command)
    return HTTPException(status_code=status.HTTP_503_SERVICE_UNAVAILABLE, detail=detail)


@router.post("/host-key/scan", response_model=HostKeyScanResult)
@authorize(privileges=Privileges.CONNECTION_EDIT)
async def scan_host_key(data: HostKeyScanRequest) -> HostKeyScanResult:
    """Fetch an untrusted host key for explicit administrator confirmation."""
    try:
        key = await asyncssh.get_server_host_key(data.host, data.port)
    except (OSError, asyncssh.Error) as exc:
        raise HTTPException(status_code=502, detail=f"SSH host-key scan failed: {exc}") from exc
    if key is None:
        raise HTTPException(status_code=502, detail="The SSH server returned no host key")
    exported = key.export_public_key().decode("ascii").strip()
    return HostKeyScanResult(
        host=data.host,
        port=data.port,
        key=exported,
        fingerprint=key.get_fingerprint(),
    )


@router.post("/connections/{connection_id}/generate-key", response_model=GeneratedConsoleKey)
@authorize(privileges=Privileges.CONNECTION_EDIT)
async def generate_connection_key(connection_id: int) -> GeneratedConsoleKey:
    config_connection = await _managed_connection(connection_id)
    if config_connection.service_id != await _console_service_id():
        raise HTTPException(status_code=400, detail="Connection is not an SSH console")
    private_key, public_key = generate_ed25519_keypair()
    await connection_service.set_param(connection_id, "private_key", private_key)
    return GeneratedConsoleKey(connection_id=connection_id, public_key=public_key)


@router.post("/connections/{connection_id}/test", response_model=ConsoleConnectionTest)
@authorize(privileges=[Privileges.CONNECTION_ACCESS, Privileges.CONNECTION_EDIT])
async def test_connection(connection_id: int) -> ConsoleConnectionTest:
    try:
        await _managed_connection(connection_id)
        transport = SshExecutionTransport(await resolve_connection(connection_id))
        try:
            result = await transport.status()
        finally:
            await transport.close()
    except ValueError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    return ConsoleConnectionTest(connection_id=connection_id, status=result)


@router.get("/connections/{connection_id}/software", response_model=ConsoleSoftwareStatus)
@authorize(privileges=[Privileges.CONNECTION_ACCESS, Privileges.CONNECTION_EDIT])
async def connection_software(connection_id: int) -> ConsoleSoftwareStatus:
    connection = await _managed_connection(connection_id)
    try:
        return await read_console_software(connection)
    except ValueError as exc:
        raise HTTPException(status_code=400, detail="Connection is not an SSH console") from exc


@router.post(
    "/connections/{connection_id}/install-helper",
    response_model=ConsoleHelperInstallResult,
)
@authorize(privileges=Privileges.CONNECTION_EDIT)
async def install_connection_galaris_exec(
    connection_id: int,
) -> ConsoleHelperInstallResult:
    try:
        await _managed_connection(connection_id)
        return await install_connection_helper(connection_id)
    except ExecCredentialSchemaUnavailable:
        raise await _credential_schema_unavailable() from None
    except ValueError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    except SQLAlchemyError as exc:
        await get_db().rollback()
        logger.error("Database error installing galaris-exec for connection {}: {}", connection_id, type(exc).__name__)
        raise HTTPException(status_code=503, detail=await tr("console.errors.credential_database_error")) from None
    except Exception as exc:
        logger.exception(
            "galaris-exec installation failed for connection {}",
            connection_id,
        )
        raise HTTPException(status_code=502, detail=str(exc)) from exc


@router.delete("/connections/{connection_id}/helper", status_code=204)
@authorize(privileges=Privileges.CONNECTION_EDIT)
async def uninstall_connection_galaris_exec(connection_id: int) -> None:
    await _managed_connection(connection_id)
    try:
        await uninstall_connection_helper(connection_id)
    except ExecCredentialSchemaUnavailable:
        raise await _credential_schema_unavailable() from None
    except ValueError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from None
    except (OSError, asyncssh.Error):
        raise HTTPException(status_code=502, detail="Unable to reach the managed installation on the SSH Console") from None
    except RuntimeError as exc:
        raise HTTPException(status_code=502, detail=str(exc)) from None


@router.post("/embedded/provision", response_model=EmbeddedProvisionResult)
@authorize(privileges=Privileges.CONNECTION_EDIT, assertion=AgentOwnerAssertion)
async def provision_embedded(data: EmbeddedProvisionRequest) -> EmbeddedProvisionResult:
    agent = await agent_service.get(data.agent_id)
    if agent is None:
        raise HTTPException(status_code=404, detail="Agent not found")
    if not resolve_tool_profile(agent.agent_driver).console_execution:
        raise HTTPException(
            status_code=400,
            detail="The selected harness does not support SSH console provisioning",
        )
    try:
        return await provision_embedded_console(agent)
    except RuntimeError as exc:
        raise HTTPException(status_code=502, detail=str(exc)) from exc


@router.post("/connections/{connection_id}/install-editor", response_model=ConsoleEditorInstallResult)
@authorize(privileges=Privileges.CONNECTION_EDIT)
async def install_connection_code_editor(connection_id: int, upgrade: bool = False) -> ConsoleEditorInstallResult:
    await _managed_connection(connection_id)
    try:
        return await install_connection_editor(connection_id, upgrade)
    except ExecCredentialSchemaUnavailable:
        raise await _credential_schema_unavailable() from None
    except ValueError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from None
    except (RuntimeError, OSError, asyncssh.Error):
        # Transport exceptions can contain command output: never publish credentials.
        raise HTTPException(status_code=502, detail="Code editor setup failed; check galaris-exec and SSH forwarding on the Console target") from None


_READ_OPERATIONS = frozenset({"health", "status", "list_users", "user_usage", "list_sessions"})
_ADMIN_OPERATIONS = frozenset({
    "rotate_key",
    "enable_user",
    "disable_user",
    "stop_session",
    "cleanup_partials",
    "cleanup_caches",
    "recycle",
})


@router.get("/executor/availability", response_model=ExecutorAvailability)
@authorize(privileges=[Privileges.CONSOLE_ACCESS, Privileges.CONSOLE_ADMIN])
async def executor_availability() -> ExecutorAvailability:
    return ExecutorAvailability(in_use=await is_embedded_executor_in_use())


@router.get("/executor/status", response_model=ExecutorResponse)
@authorize(privileges=[Privileges.CONSOLE_ACCESS, Privileges.CONSOLE_ADMIN])
async def executor_status() -> ExecutorResponse:
    await _require_global_scope()
    try:
        result = await embedded_executor_manager.request("status")
        return ExecutorResponse(ok=True, result=result)
    except RuntimeError as exc:
        return ExecutorResponse(ok=False, error=str(exc))


@router.post("/executor/action", response_model=ExecutorResponse)
@authorize(privileges=Privileges.CONSOLE_ADMIN)
async def executor_action(data: ExecutorActionRequest) -> ExecutorResponse:
    await _require_global_scope()
    if data.operation not in _READ_OPERATIONS | _ADMIN_OPERATIONS:
        raise HTTPException(status_code=400, detail="Unsupported executor operation")
    try:
        result = await embedded_executor_manager.request(data.operation, **data.payload)
        return ExecutorResponse(ok=True, result=result)
    except RuntimeError as exc:
        raise HTTPException(status_code=502, detail=str(exc)) from exc
