from __future__ import annotations

import ast
import asyncio
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock
from uuid import uuid4

import asyncssh
import pytest
from pydantic import SecretStr
from sqlalchemy import text

from app.console import router as console_router
from app.console import connection_service as ssh_connection_service
from app.console.contracts import ConsoleResult, ConsoleStatus, SshConnectionConfig
from app.console.exec_credentials import active_exec_authorization
from app.console.helper_service import HELPER_VERSION, helper_payload
from app.console.keys import generate_ed25519_keypair
from app.console.schemas import ConsoleHelperInstallResult
from app.console.ssh_client import SshExecutionTransport
from core.settings import settings


@pytest.mark.asyncio
@pytest.mark.parametrize(("native", "installed", "expected"), [
    (True, False, "missing"),
    (True, True, "current"),
    (False, True, "outdated"),
])
async def test_external_console_reports_the_managed_helper_version(monkeypatch, native, installed, expected):
    config = _config("synthetic-key").model_copy(update={
        "exec_installation": uuid4() if native else None,
        "exec_signing_key": SecretStr("synthetic-signing-key") if native else None,
    })
    transport = SshExecutionTransport(config)
    monkeypatch.setattr(transport, "home", AsyncMock(return_value="/home/synthetic"))
    monkeypatch.setattr(transport, "resolve_path", AsyncMock(return_value=("/home/synthetic", ".")))
    async def remote(command):
        if command.startswith("test -x "):
            return SimpleNamespace(exit_status=0 if installed else 1, stdout="")
        if command.endswith(" --version"):
            return SimpleNamespace(exit_status=0, stdout="galaris-exec 2\n")
        return SimpleNamespace(exit_status=1, stdout="")

    async def signed_status(authorization, arguments, *, timeout_s):
        assert arguments == ["status"] and timeout_s == config.connect_timeout_s
        if not installed:
            raise RuntimeError("The Console helper did not issue a valid authorization challenge")
        return ConsoleResult(status="completed", exit_code=0,
                             stdout=f'{{"installation":"{authorization.installation}","console":"ready"}}')

    monkeypatch.setattr(transport, "_simple", remote)
    monkeypatch.setattr(transport, "native_command", signed_status)
    monkeypatch.setattr(ssh_connection_service, "_console_params", AsyncMock(return_value={"host": config.host}))
    monkeypatch.setattr(ssh_connection_service, "_config_from_params", AsyncMock(return_value=config))
    monkeypatch.setattr(ssh_connection_service, "release_db_transaction", AsyncMock())
    monkeypatch.setattr(ssh_connection_service, "SshExecutionTransport", lambda _config: transport)
    state = await ssh_connection_service.read_console_software(SimpleNamespace(id=config.connection_id))
    assert state.helper == expected
    assert state.editor_configured is native


@pytest.mark.asyncio
@pytest.mark.parametrize("finish", ["complete", "cancel"])
async def test_idle_connection_cleanup_waits_for_every_active_command(monkeypatch, finish):
    from app.console import ssh_client

    monkeypatch.setattr(ssh_client, "_IDLE_CLOSE_SECONDS", 0.02)
    closed = asyncio.Event()
    started = asyncio.Event()
    releases = [asyncio.Event(), asyncio.Event()]
    processes = []

    class Process:
        def __init__(self, release):
            self.release = release
            self.stdin = SimpleNamespace(write_eof=lambda: None)
            self.stdout = SimpleNamespace(read=AsyncMock(return_value=b""))
            self.stderr = SimpleNamespace(read=AsyncMock(return_value=b""))
            self.exit_status = None

        async def wait_closed(self):
            await self.release.wait()
            self.exit_status = -1 if closed.is_set() else 0

        def close(self):
            self.release.set()

    class Connection:
        def is_closed(self):
            return closed.is_set()

        async def create_process(self, *_args, **_kwargs):
            process = Process(releases[len(processes)])
            processes.append(process)
            if len(processes) == 2:
                started.set()
            return process

        def close(self):
            closed.set()
            for release in releases:
                release.set()

        async def wait_closed(self):
            await closed.wait()

    private_key, _ = generate_ed25519_keypair()
    transport = SshExecutionTransport(_config(private_key))
    monkeypatch.setattr(transport, "_new_connection", AsyncMock(return_value=Connection()))
    monkeypatch.setattr(transport, "resolve_path", AsyncMock(return_value=("/home/synthetic", ".")))
    first = asyncio.create_task(transport.exec("first synthetic command"))
    second = asyncio.create_task(transport.exec("second synthetic command"))
    try:
        await asyncio.wait_for(started.wait(), 1)
        releases[0].set()
        assert (await first).status == "completed"
        # Another connection user must not rearm idle cleanup during the long command.
        await transport.connection()
        await asyncio.sleep(0.06)
        assert not closed.is_set() and not second.done()
        if finish == "cancel":
            second.cancel()
            with pytest.raises(asyncio.CancelledError):
                await second
        else:
            releases[1].set()
            assert (await second).status == "completed"
        await asyncio.wait_for(closed.wait(), 1)
    finally:
        for work in (first, second):
            work.cancel()
        await asyncio.gather(first, second, return_exceptions=True)
        await transport.close()


@pytest.mark.asyncio
async def test_persistent_connection_survives_later_borrowers(monkeypatch):
    from app.console import ssh_client

    monkeypatch.setattr(ssh_client, "_IDLE_CLOSE_SECONDS", 0.01)
    connection = SimpleNamespace(is_closed=lambda: False, close=lambda: closed.set(),
        wait_closed=AsyncMock())
    closed = asyncio.Event()
    private_key, _ = generate_ed25519_keypair()
    transport = SshExecutionTransport(_config(private_key))
    monkeypatch.setattr(transport, "_new_connection", AsyncMock(return_value=connection))
    try:
        await transport.persistent_connection()
        async with transport.active_connection():
            await transport.connection()
        await asyncio.sleep(0.04)
        assert not closed.is_set()
    finally:
        await transport.close()
    assert closed.is_set()


@pytest.mark.asyncio
@pytest.mark.parametrize("finish", ["complete", "cancel"])
async def test_sftp_upload_retains_connection_until_publication_or_cleanup(monkeypatch, finish):
    from app.console import ssh_client
    from app.console.file_transport import SshAgentFileTransport

    monkeypatch.setattr(ssh_client, "_IDLE_CLOSE_SECONDS", 0.02)
    private_key, _ = generate_ed25519_keypair()
    transport = SshExecutionTransport(_config(private_key))
    closed = asyncio.Event()
    started = asyncio.Event()
    release = asyncio.Event()
    sftp = SimpleNamespace(posix_rename=AsyncMock(), remove=AsyncMock(), exit=lambda: None)

    class Output:
        async def __aenter__(self):
            return self

        async def __aexit__(self, *_args):
            pass

        async def write(self, _chunk):
            started.set()
            await release.wait()

    sftp.open = lambda *_args, **_kwargs: Output()
    connection = SimpleNamespace(is_closed=closed.is_set, close=closed.set,
        wait_closed=AsyncMock(), start_sftp_client=AsyncMock(return_value=sftp))
    monkeypatch.setattr(transport, "_new_connection", AsyncMock(return_value=connection))
    files = SshAgentFileTransport(transport)
    monkeypatch.setattr(files, "_resolve_destination", AsyncMock(return_value=("/home/synthetic/file", "file")))

    async def chunks():
        yield b"synthetic file bytes"

    upload = asyncio.create_task(files.upload_stream(chunks(), "file"))
    try:
        await asyncio.wait_for(started.wait(), 1)
        await asyncio.sleep(0.06)
        assert not closed.is_set()
        if finish == "cancel":
            upload.cancel()
            with pytest.raises(asyncio.CancelledError):
                await upload
            sftp.posix_rename.assert_not_awaited()
            sftp.remove.assert_awaited_once()
        else:
            release.set()
            assert await upload == ("file", len(b"synthetic file bytes"))
            sftp.posix_rename.assert_awaited_once()
        await asyncio.wait_for(closed.wait(), 1)
    finally:
        upload.cancel()
        await asyncio.gather(upload, return_exceptions=True)
        await transport.close()


def _config(private_key: str) -> SshConnectionConfig:
    return SshConnectionConfig(
        connection_id=1,
        host="executor.example.test",
        username="agent_code",
        private_key=SecretStr(private_key),
        known_host_key="ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestOnly",
    )


def test_unknown_console_outcome_remains_an_error_with_actionable_recovery():
    from app.console.mcp import _result
    from app.services.tool_errors import classify_tool_failure

    with pytest.raises(RuntimeError) as caught:
        _result(ConsoleResult(status="outcome_unknown", duration_ms=300000))
    failure = classify_tool_failure(caught.value)
    assert failure.kind == "actionable"
    assert "do not replay" in failure.detail.lower()
    assert "300000" in failure.detail


@pytest.mark.asyncio
async def test_missing_console_helper_is_rejected_with_its_actionable_precondition(monkeypatch):
    from app.services.contracts import ToolCallRejectedError
    from app.services.tool_errors import classify_tool_failure

    private_key, _ = generate_ed25519_keypair()
    transport = SshExecutionTransport(_config(private_key))
    monkeypatch.setattr(transport, "_working_helper", AsyncMock(return_value=None))
    command = AsyncMock(side_effect=AssertionError("No command may start without the helper"))
    monkeypatch.setattr(transport, "exec", command)
    with pytest.raises(ToolCallRejectedError) as caught:
        await transport.start("synthetic long command")
    failure = classify_tool_failure(caught.value)
    assert failure.kind == "invalid_arguments" and "galaris-exec" in failure.detail
    command.assert_not_awaited()


def test_generated_keypair_is_accepted_by_asyncssh() -> None:
    private_key, public_key = generate_ed25519_keypair()

    parsed = asyncssh.import_private_key(private_key)

    assert private_key.startswith("-----BEGIN OPENSSH PRIVATE KEY-----")
    assert parsed.export_public_key().decode("ascii").strip() == public_key


def test_packaged_helper_exposes_the_expected_version() -> None:
    asset = Path(__file__).parents[1] / "assets" / "galaris-exec"
    # External SSH targets and the Debian executor do not use the backend's Python 3.14.
    ast.parse(asset.read_text(), filename=str(asset), feature_version=(3, 11))

    result = subprocess.run(
        [sys.executable, str(asset), "--version"],
        check=True,
        capture_output=True,
        text=True,
    )

    from io import BytesIO
    from zipfile import ZipFile
    with ZipFile(BytesIO(helper_payload())) as archive:
        assert archive.read("__main__.py") == asset.read_bytes()
        assert "editor_native.py" in archive.namelist()
    assert result.stdout.strip() == f"galaris-exec {HELPER_VERSION}"


@pytest.mark.asyncio
async def test_helper_detection_prefers_the_user_scoped_working_helper(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    private_key, _public_key = generate_ed25519_keypair()
    transport = SshExecutionTransport(_config(private_key))
    deployed = "/home/agent_code/.galaris/bin/galaris-exec"

    async def home() -> str:
        return "/home/agent_code"

    async def simple(command: str, timeout_s: float = 10.0) -> SimpleNamespace:
        del timeout_s
        if command == f"test -x {deployed}":
            return SimpleNamespace(exit_status=0, stdout="", stderr="")
        if command == "command -v galaris-exec 2>/dev/null":
            return SimpleNamespace(exit_status=1, stdout="", stderr="")
        if command == f"{deployed} --version":
            return SimpleNamespace(
                exit_status=0,
                stdout=f"galaris-exec {HELPER_VERSION}\n",
                stderr="",
            )
        raise AssertionError(command)

    monkeypatch.setattr(transport, "home", home)
    monkeypatch.setattr(transport, "_simple", simple)

    assert await transport._working_helper() == deployed  # pyright: ignore[reportPrivateUsage]


@pytest.mark.asyncio
@pytest.mark.parametrize("deployed_version,path_version,expected", [("1", "2", "system"), ("2", "1", "user"), ("1", "1", "user")])
async def test_recovery_capable_helper_is_not_shadowed_by_legacy_installation(
    monkeypatch: pytest.MonkeyPatch, deployed_version: str, path_version: str, expected: str,
) -> None:
    private_key, _ = generate_ed25519_keypair()
    transport = SshExecutionTransport(_config(private_key))
    deployed = "/home/agent_code/.galaris/bin/galaris-exec"
    system = "/usr/local/bin/galaris-exec"
    monkeypatch.setattr(transport, "home", AsyncMock(return_value="/home/agent_code"))

    async def simple(command: str, timeout_s: float = 10.0) -> SimpleNamespace:
        if command == f"test -x {deployed}":
            return SimpleNamespace(exit_status=0, stdout="")
        if command == "command -v galaris-exec 2>/dev/null":
            return SimpleNamespace(exit_status=0, stdout=system)
        version = deployed_version if command == f"{deployed} --version" else path_version
        return SimpleNamespace(exit_status=0, stdout=f"galaris-exec {version}\n")

    monkeypatch.setattr(transport, "_simple", simple)
    assert await transport.supports_recovery() is ("2" in {deployed_version, path_version})
    assert await transport._working_helper() == (system if expected == "system" else deployed)


@pytest.mark.asyncio
async def test_helper_install_is_atomic_and_user_scoped(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    private_key, _public_key = generate_ed25519_keypair()
    transport = SshExecutionTransport(_config(private_key))
    home_path = "/home/agent_code"
    install_path = f"{home_path}/.galaris/bin/galaris-exec"

    class Writer:
        def __init__(self, files: dict[str, bytes], path: str) -> None:
            self.files = files
            self.path = path

        async def __aenter__(self) -> Writer:
            return self

        async def __aexit__(self, *_args: object) -> None:
            return None

        async def write(self, payload: bytes) -> None:
            self.files[self.path] = payload

    class Sftp:
        def __init__(self) -> None:
            self.files: dict[str, bytes] = {}
            self.directories = {home_path}
            self.permissions: dict[str, int] = {}
            self.exited = False

        async def realpath(self, path: str) -> str:
            # OpenSSH can normalize a missing path without reporting that it
            # does not exist, which is why install_helper probes with lstat.
            return path

        async def lstat(self, path: str) -> SimpleNamespace:
            if path not in self.directories:
                raise asyncssh.SFTPNoSuchFile("No such file")
            return SimpleNamespace()

        async def mkdir(self, path: str) -> None:
            self.directories.add(path)

        async def chmod(self, path: str, mode: int) -> None:
            self.permissions[path] = mode

        def open(self, path: str, _mode: str, *, encoding: object) -> Writer:
            assert encoding is None
            return Writer(self.files, path)

        async def posix_rename(self, source: str, destination: str) -> None:
            self.files[destination] = self.files.pop(source)
            self.permissions[destination] = self.permissions.pop(source)

        async def remove(self, path: str) -> None:
            self.files.pop(path, None)

        def exit(self) -> None:
            self.exited = True

    sftp = Sftp()

    class Connection:
        async def start_sftp_client(self) -> Sftp:
            return sftp

    async def home() -> str:
        return home_path

    async def connection() -> Connection:
        return Connection()

    async def simple(command: str, timeout_s: float = 10.0) -> SimpleNamespace:
        del timeout_s
        if command.startswith("test -x "):
            path = command.removeprefix("test -x ")
            return SimpleNamespace(
                exit_status=0 if path in sftp.files else 1,
                stdout="",
                stderr="",
            )
        if command == "command -v galaris-exec 2>/dev/null":
            return SimpleNamespace(exit_status=1, stdout="", stderr="")
        if command.endswith(" --version"):
            return SimpleNamespace(
                exit_status=0,
                stdout=f"galaris-exec {HELPER_VERSION}\n",
                stderr="",
            )
        raise AssertionError(command)

    monkeypatch.setattr(transport, "home", home)
    monkeypatch.setattr(transport, "connection", connection)
    monkeypatch.setattr(transport, "_simple", simple)
    payload = helper_payload()

    installed = await transport.install_helper(
        payload,
        expected_version=HELPER_VERSION,
    )

    assert installed == install_path
    assert sftp.files == {install_path: payload}
    assert sftp.permissions[install_path] == 0o700
    assert sftp.permissions[f"{home_path}/.galaris"] == 0o700
    assert sftp.permissions[f"{home_path}/.galaris/bin"] == 0o700
    assert sftp.exited is True


@pytest.mark.asyncio
@pytest.mark.parametrize("recovery_available", [False, True])
async def test_installation_requires_verified_operation_recovery(
    monkeypatch: pytest.MonkeyPatch, recovery_available: bool,
) -> None:
    from app.console import helper_service

    transport = SimpleNamespace(
        config=SimpleNamespace(host="console.example.test"),
        editor_architecture=AsyncMock(return_value="amd64"),
        status=AsyncMock(return_value=ConsoleStatus(
            reachable=True, authenticated=True, host_key_verified=True,
            home_writable=True, sftp_available=True, galaris_exec_available=True,
            operation_recovery_available=recovery_available, mode="enhanced",
        )),
        install_helper=AsyncMock(return_value="/home/agent/.galaris/bin/galaris-exec"),
        close=AsyncMock(),
    )
    setup_editor = AsyncMock()
    monkeypatch.setattr(helper_service, "_editor_setup", setup_editor)
    monkeypatch.setattr(helper_service, "helper_payload", lambda _arch: b"synthetic helper")
    monkeypatch.setattr(helper_service, "_native_installer", None)
    monkeypatch.setattr(helper_service, "resolve_connection", AsyncMock(return_value=object()))
    monkeypatch.setattr(helper_service, "SshExecutionTransport", lambda config: transport)
    if recovery_available:
        result = await helper_service.install_connection_helper(42)
        setup_editor.assert_awaited_once_with(42, "/home/agent/.galaris/bin/galaris-exec")
        assert result.status.operation_recovery_available
    else:
        with pytest.raises(RuntimeError, match="verification failed"):
            await helper_service.install_connection_helper(42)
        setup_editor.assert_not_awaited()
    transport.close.assert_awaited_once()


@pytest.mark.asyncio
@pytest.mark.parametrize("allow_running", [False, True])
async def test_recovery_distinguishes_launch_acknowledgement_from_completion(
    monkeypatch: pytest.MonkeyPatch, allow_running: bool,
) -> None:
    private_key, _ = generate_ed25519_keypair()
    transport = SshExecutionTransport(_config(private_key))
    operation_id = uuid4()
    monkeypatch.setattr(transport, "supports_recovery", AsyncMock(return_value=True))
    poll = AsyncMock(side_effect=[
        ConsoleResult(run_id=operation_id, status="running"),
        ConsoleResult(run_id=operation_id, status="completed", exit_code=0, stdout="receipt"),
    ])
    monkeypatch.setattr(transport, "poll", poll)
    first = await transport.recover_operation(operation_id, allow_running=allow_running)
    assert (first is not None) is allow_running
    terminal = await transport.recover_operation(operation_id, allow_running=allow_running)
    assert terminal is not None and terminal.status == "completed" and terminal.stdout == "receipt"


@pytest.mark.asyncio
async def test_install_helper_route_returns_the_verified_result(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    expected = ConsoleHelperInstallResult(
        connection_id=42,
        path="/home/agent_code/.galaris/bin/galaris-exec",
        version=HELPER_VERSION,
        status=ConsoleStatus(
            reachable=True,
            authenticated=True,
            host_key_verified=True,
            home="/home/agent_code",
            home_writable=True,
            sftp_available=True,
            galaris_exec_available=True,
            mode="enhanced",
        ),
    )
    install = AsyncMock(return_value=expected)
    monkeypatch.setattr(console_router, "install_connection_helper", install)
    managed = AsyncMock()
    monkeypatch.setattr(console_router, "_managed_connection", managed)

    result = await console_router.install_connection_galaris_exec(42)

    assert result == expected
    install.assert_awaited_once_with(42)
    managed.assert_awaited_once_with(42)


@pytest.mark.asyncio
@pytest.mark.parametrize(("environment", "command"), [("dev", "make sync-db"), ("prod", "make update")])
async def test_install_helper_explains_a_missing_credentials_table(db, monkeypatch, environment, command):
    config = _config("synthetic-key").model_copy(update={"connection_id": 42})

    async def install(connection_id):
        assert connection_id == config.connection_id
        await active_exec_authorization(config)
        pytest.fail("Expected PostgreSQL to reject the credentials query")

    monkeypatch.setattr(settings, "APP_ENV", environment)
    monkeypatch.setattr("core.i18n.i18n_service.current_language", AsyncMock(return_value="fr"))
    monkeypatch.setattr(console_router, "_managed_connection", AsyncMock())
    monkeypatch.setattr(console_router, "install_connection_helper", install)
    # Hide the relation for this transaction in the disposable test database.
    await db.execute(text("SET LOCAL search_path TO pg_catalog"))

    with pytest.raises(console_router.HTTPException) as unavailable:
        await console_router.install_connection_galaris_exec(config.connection_id)

    assert unavailable.value.status_code == 503
    assert "La table des clés d’installation de galaris-exec manque" in unavailable.value.detail
    assert command in unavailable.value.detail
    assert "console_exec_credentials" not in unavailable.value.detail
    assert "SELECT" not in unavailable.value.detail
    # The handler rolls back the aborted transaction, so the session is reusable.
    assert await active_exec_authorization(config) is None


@pytest.mark.asyncio
async def test_executor_availability_returns_usage_contract(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    availability = AsyncMock(return_value=True)
    monkeypatch.setattr(console_router, "is_embedded_executor_in_use", availability)

    result = await console_router.executor_availability()

    assert result.in_use is True
    availability.assert_awaited_once_with()


@pytest.mark.asyncio
async def test_uninstall_requires_management_of_the_console_connection(monkeypatch: pytest.MonkeyPatch) -> None:
    uninstall = AsyncMock()
    managed = AsyncMock(side_effect=console_router.HTTPException(status_code=404, detail="Connection not found"))
    monkeypatch.setattr(console_router, "_managed_connection", managed)
    monkeypatch.setattr(console_router, "uninstall_connection_helper", uninstall)

    with pytest.raises(console_router.HTTPException) as unavailable:
        await console_router.uninstall_connection_galaris_exec(42)
    assert unavailable.value.status_code == 404
    uninstall.assert_not_called()

    managed.side_effect = None
    await console_router.uninstall_connection_galaris_exec(42)
    uninstall.assert_awaited_once_with(42)


@pytest.mark.asyncio
async def test_work_cancellation_stops_tracked_enhanced_runs(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    private_key, _public_key = generate_ed25519_keypair()
    transport = SshExecutionTransport(_config(private_key))
    run_id = uuid4()

    async def require_helper() -> str:
        return "/usr/local/bin/galaris-exec"

    async def resolve_path(
        _value: str = ".",
        *,
        must_exist: bool = True,
    ) -> tuple[str, str]:
        assert must_exist is True
        return "/home/agent_code", "."

    async def execute(
        _command: str,
        _cwd: str = ".",
        _timeout_s: float | None = None,
        *,
        stdin: bytes | None = None,
    ) -> ConsoleResult:
        assert stdin is None
        return ConsoleResult(
            run_id=run_id,
            status="completed",
            exit_code=0,
            stdout='{"run_id":"%s","status":"running"}' % run_id,
        )

    stopped: list[object] = []

    async def stop(target: object) -> ConsoleResult:
        stopped.append(target)
        return ConsoleResult(run_id=run_id, status="cancelled")

    monkeypatch.setattr(transport, "_require_helper", require_helper)
    monkeypatch.setattr(transport, "resolve_path", resolve_path)
    monkeypatch.setattr(transport, "exec", execute)
    started = await transport.start("sleep 60", work_id=uuid4())
    assert started.run_id == run_id

    monkeypatch.setattr(transport, "stop", stop)
    await transport.cancel_active()

    assert stopped == [run_id]
