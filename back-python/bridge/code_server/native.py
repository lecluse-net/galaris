"""Use the SSH helper's signed editor control and private byte stream."""

import asyncio
from collections.abc import AsyncGenerator
from contextlib import asynccontextmanager
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Protocol
from uuid import UUID

import asyncssh
import httpx

from app.code import CodeEditorError, Mode, RuntimeEndpoint, WorkspaceTarget
from app.code.contracts import CodeSessionUnavailableError
from app.console import NativeEditorChannelError, SshConnectionConfig, SshExecutionTransport
from core.update_diagnostics import record_update_failure


class Reader(Protocol):
    async def read(self, n: int) -> bytes: ...


class Writer(Protocol):
    def write(self, data: bytes) -> None: ...
    async def drain(self) -> None: ...
    def write_eof(self) -> None: ...


async def _pump(source: Reader, destination: Writer) -> None:
    while chunk := await source.read(65536):
        destination.write(chunk)
        await destination.drain()
    destination.write_eof()


@asynccontextmanager
async def editor_endpoint(config: SshConnectionConfig, session: UUID) -> AsyncGenerator[RuntimeEndpoint]:
    transport = SshExecutionTransport(config)
    authorization = transport.native_authorization
    if authorization is None:
        raise CodeEditorError("code_runtime_not_configured")
    try:
        async with transport.open_authenticated_editor(authorization, session=session) as (source, target):
            with TemporaryDirectory(prefix="galaris-ide-", dir="/dev/shm") as directory:
                path = str(Path(directory) / "proxy.sock")
                relay: asyncio.Task[None] | None = None

                async def bridge(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
                    try:
                        async with asyncio.TaskGroup() as streams:
                            streams.create_task(_pump(reader, target))
                            streams.create_task(_pump(source, writer))
                    except* (OSError, asyncssh.Error):
                        pass
                    finally:
                        writer.close()

                def accept(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
                    nonlocal relay
                    if relay is not None:
                        writer.close()
                        return
                    server.close()
                    relay = asyncio.create_task(bridge(reader, writer))

                async with await asyncio.start_unix_server(accept, path=path) as server:
                    try:
                        yield RuntimeEndpoint(url="http://localhost", credential="", unix_socket=path)
                    finally:
                        if relay is not None:
                            relay.cancel()
                            await asyncio.gather(relay, return_exceptions=True)
    finally:
        await transport.close()


async def request(config: SshConnectionConfig, session: UUID, action: str, data: object | None = None) -> None:
    transport = SshExecutionTransport(config)
    authorization = transport.native_authorization
    if authorization is None:
        raise CodeEditorError("code_runtime_not_configured")
    try:
        result = await transport.native_command(
            authorization, ["editor", action, str(session)],
            json.dumps(data).encode() if data is not None else b"", timeout_s=45 if action == "start" else 15,
        )
    except (RuntimeError, OSError, asyncssh.Error):
        raise CodeEditorError("code_editor_external_unreachable") from None
    finally:
        await transport.close()
    if result.exit_code != 0 or result.stdout_truncated:
        detail = result.stderr.strip()
        if action == "stop" and result.exit_code == 1 and not result.stderr_truncated and detail == "The galaris-exec installation is not active":
            # Activation takes the exclusive installation lock. A retired release
            # cannot still be running an editor under that lock.
            return
        if detail == "Retained session target cannot change":
            raise CodeEditorError("code_editor_profile_conflict")
        if detail == "Retained profile quota reached; administrator cleanup is required":
            raise CodeEditorError("code_editor_profile_limit")
        if detail == "Editor session quota reached":
            raise CodeEditorError("code_editor_busy")
        raise CodeEditorError("code_editor_start_failed" if action == "start" else "code_editor_unavailable")
    try:
        receipt: object = json.loads(result.stdout)
    except ValueError:
        raise CodeEditorError("code_editor_unavailable") from None
    if action == "start" and receipt == {"state": "starting"} or receipt == {"available": True}:
        return
    if receipt == {"available": False}:
        if action == "stop":
            return
        raise CodeSessionUnavailableError("The editor session has stopped")
    raise CodeEditorError("code_editor_unavailable")


async def open_editor(config: SshConnectionConfig, target: WorkspaceTarget, session: UUID, mode: Mode) -> None:
    await request(config, session, "start", {
        "root": target.root, "root_identity": target.root_identity, "git_paths": target.git_paths,
        "git_identities": target.git_identities, "mode": mode,
    })
    detail: dict[str, object] = {}
    try:
        async with asyncio.timeout(45):
            while True:
                try:
                    async with editor_endpoint(config, session) as endpoint:
                        client_transport = httpx.AsyncHTTPTransport(uds=endpoint.unix_socket)
                        async with httpx.AsyncClient(transport=client_transport, timeout=5, trust_env=False) as client:
                            response = await client.get(endpoint.url + "/healthz")
                            if response.status_code == 200:
                                return
                            detail = {"http_status": response.status_code}
                except (RuntimeError, OSError, asyncssh.Error, httpx.HTTPError) as error:
                    detail = {"type": type(error).__name__, "message": str(error)}
                    if isinstance(error, NativeEditorChannelError):
                        detail["stderr"] = error.stderr
                await asyncio.sleep(0.25)
    except TimeoutError as error:
        record_update_failure(error, connection_id=config.connection_id, details={
            "command": ["editor", "proxy"], "session": str(session), "http_path": "/healthz", **detail,
        })
        try:
            await request(config, session, "stop", False)
        except CodeEditorError:
            pass
        raise CodeEditorError("code_editor_start_failed") from None
