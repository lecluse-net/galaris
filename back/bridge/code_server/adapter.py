"""Private broker transport for embedded and explicitly prepared external Consoles."""

from collections.abc import AsyncGenerator, Awaitable, Callable
from contextlib import asynccontextmanager
from pathlib import Path
from uuid import UUID

import httpx
from asyncssh import Error as SshError
from core.database import get_db, release_db_transaction
from app.agent import Agent

from app.code import CodeConnection, CodeEditorError, CodeEditorFailure, CodeRuntimeNotConfiguredError, WorkspaceTarget, Mode, RuntimeEndpoint
from app.code.contracts import CodeSessionUnavailableError, RepositoryCandidates
from app.console import SshConnectionConfig, code_runtime_tunnel, connection_generation, discover_repository, list_repositories, resolve_active_connection, resolve_ssh_connection
from . import native


# Recognize the fixed responses of supported brokers, including already deployed versions.
_BROKER_FAILURES: dict[tuple[int, str], CodeEditorFailure] = {
    (403, "Runtime authentication required"): "code_editor_credentials_rejected",
    (409, "Session target cannot change"): "code_editor_profile_conflict",
    (409, "Retained session target cannot change"): "code_editor_profile_conflict",
    (429, "Editor session quota reached"): "code_editor_busy",
    (429, "Retained profile quota reached; administrator cleanup is required"): "code_editor_profile_limit",
    (502, "Editor runtime could not start"): "code_editor_start_failed",
    (503, "Editor update in progress"): "code_editor_updating",
}


class CodeServerRuntime:
    def __init__(self, connection_resolver: Callable[[int], Awaitable[SshConnectionConfig]] = resolve_active_connection) -> None:
        self.connection_resolver = connection_resolver

    async def connection(self, connection_id: int) -> CodeConnection:
        config = await self.connection_resolver(connection_id)
        return CodeConnection(connection_id=config.connection_id, fingerprint=connection_generation(config))

    async def connection_for_agent(self, agent_id: int) -> CodeConnection:
        config = await resolve_ssh_connection(agent_id)
        agent = await get_db().get(Agent, agent_id)
        if config is None or agent is None:
            raise PermissionError("An owned active Console is required")
        return CodeConnection(connection_id=config.connection_id, fingerprint=connection_generation(config), owner_user_id=agent.user_id)

    async def _config(self, reference: CodeConnection) -> SshConnectionConfig:
        config = await self.connection_resolver(reference.connection_id)
        if connection_generation(config) != reference.fingerprint:
            raise PermissionError("Console target changed")
        return config

    async def discover(self, connection: CodeConnection, path: str) -> WorkspaceTarget:
        try:
            target = await discover_repository(await self._config(connection), path)
        except (SshError, OSError, TimeoutError):
            raise CodeEditorError("code_console_unreachable") from None
        return WorkspaceTarget.model_validate(target.model_dump())

    async def repositories(self, connection: CodeConnection) -> RepositoryCandidates:
        try:
            listing = await list_repositories(await self._config(connection))
        except (SshError, OSError, TimeoutError):
            raise CodeEditorError("code_console_unreachable") from None
        return RepositoryCandidates.model_validate(listing.model_dump())

    @asynccontextmanager
    async def endpoint(self, reference: CodeConnection, session: UUID | None = None) -> AsyncGenerator[RuntimeEndpoint]:
        config = await self._config(reference)
        embedded = config.host == "ssh-executor"
        try:
            if embedded:
                credential = Path("/run/galaris-code/token").read_text().strip()
                if len(credential) < 32:
                    raise CodeEditorError("code_editor_credentials_rejected", "Missing code runtime credential")
                yield RuntimeEndpoint(url="http://code-executor:8766", credential=credential)
            elif config.exec_installation is not None and session is not None:
                await release_db_transaction()
                async with native.editor_endpoint(config, session) as editor:
                    yield editor
            else:
                if config.code_runtime_port is None or config.code_runtime_token is None:
                    raise CodeRuntimeNotConfiguredError()
                async with code_runtime_tunnel(config) as url:
                    yield RuntimeEndpoint(url=url, credential=config.code_runtime_token.get_secret_value())
        except (SshError, OSError, httpx.HTTPError):
            raise CodeEditorError("code_editor_embedded_unreachable" if embedded else "code_editor_external_unreachable") from None

    async def _request(self, config: CodeConnection, method: str, path: str, data: dict[str, object] | None = None) -> None:
        async with self.endpoint(config) as endpoint:
            async with httpx.AsyncClient(timeout=60, trust_env=False) as client:
                response = await client.request(method, endpoint.url + path,
                    headers={"Authorization": f"Bearer {endpoint.credential}"}, json=data)
                if response.status_code == 410:
                    raise CodeSessionUnavailableError("The editor session has stopped")
                if not response.is_success:
                    reason = _BROKER_FAILURES.get((response.status_code, response.text), "code_editor_unavailable")
                    raise CodeEditorError(reason)

    async def open(self, config: CodeConnection, target: WorkspaceTarget, session: UUID, mode: Mode) -> None:
        target_config = await self._config(config)
        if target_config.exec_installation is not None:
            await native.open_editor(target_config, target, session, mode)
            return
        await self._request(config, "POST", "/sessions", {
            "session": str(session), "home": target.home, "root": target.root,
            "git_paths": list(target.git_paths), "mode": mode,
            "root_identity": target.root_identity, "git_identities": list(target.git_identities),
        })

    async def close(self, config: CodeConnection, session: UUID, *, discard: bool = False) -> None:
        target = await self._config(config)
        if target.exec_installation is not None:
            await native.request(target, session, "stop", discard)
            return
        await self._request(config, "DELETE", f"/sessions/{session}" + ("?discard=true" if discard else ""))

    async def touch(self, config: CodeConnection, session: UUID) -> None:
        target = await self._config(config)
        if target.exec_installation is not None:
            await native.request(target, session, "touch")
            return
        await self._request(config, "POST", f"/sessions/{session}/touch")

    async def navigate(self, config: CodeConnection, session: UUID, file: str | None, view: str) -> None:
        target = await self._config(config)
        if target.exec_installation is not None:
            await native.request(target, session, "navigate", {"file": file, "view": view})
            return
        await self._request(config, "POST", f"/sessions/{session}/navigate", {"file": file, "view": view})
