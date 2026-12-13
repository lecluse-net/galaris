"""AsyncSSH implementation of the console execution contract."""

from __future__ import annotations

import asyncio
import json
import re
import shlex
import time
from collections.abc import AsyncGenerator, Callable, Iterator
from contextlib import asynccontextmanager
from hashlib import sha256
from hmac import compare_digest
from pathlib import Path, PurePosixPath
from typing import Any, cast
from uuid import UUID, uuid4

import asyncssh
from asyncssh.constants import FILEXFER_TYPE_DIRECTORY, FILEXFER_TYPE_REGULAR
from loguru import logger
from app.services.contracts import ToolCallRejectedError

from .contracts import ConsoleResult, ConsoleStatus, SshConnectionConfig

from .exec_credentials import ExecAuthorization

_OUTPUT_LIMIT = 512 * 1024
_MISSING_COMMAND_CWD = "The SSH working directory (cwd) does not exist. Use an existing directory on the SSH console."
_READ_CHUNK = 64 * 1024
_IDLE_CLOSE_SECONDS = 60.0
_DETECTED_COMMANDS = ("git", "python3", "bash", "rsync", "curl", "jq")
_DEPLOYED_HELPER_RELATIVE = PurePosixPath(".galaris/bin/galaris-exec")
_HELPER_VERSION_PREFIX = "galaris-exec "
_AUTHORIZATION_CHALLENGE_BYTES = 44
NATIVE_HELPER_VERSION = "3"
_BUNDLE_CHUNK = 4 * 1024 * 1024
_EDITOR_ARCHIVE_MAX_BYTES = 512 * 1024 * 1024


class NativeExecBundleMismatch(ValueError):
    """The staged release contains a different image from the one requested."""


class NativeEditorChannelError(RuntimeError):
    def __init__(self, stderr: str, *, message: str = "The Console helper rejected the editor channel") -> None:
        super().__init__(message)
        self.stderr = stderr


class NativeExecPreparationError(RuntimeError):
    def __init__(self, result: ConsoleResult) -> None:
        detail = f"exit status {result.exit_code}" if result.exit_code is not None else result.status
        super().__init__(f"The bundled VS Code could not be prepared on the SSH Console ({detail})")
        # Preserve evidence for the deployment diagnostic, which is responsible for redaction.
        self.result = result


class NativeExecActivationError(NativeExecPreparationError):
    def __init__(self, result: ConsoleResult) -> None:
        super().__init__(result)
        self.args = ("Could not activate galaris-exec. Close any running Console commands and editor sessions before retrying.",)


class LegacyExecCleanupError(RuntimeError):
    def __init__(self, reason: str, message: str, result: ConsoleResult) -> None:
        super().__init__(message)
        self.reason = reason
        self.result = result


def _known_hosts_data(config: SshConnectionConfig) -> bytes:
    value = config.known_host_key.strip()
    first = value.split(maxsplit=1)[0] if value else ""
    if first.startswith(("ssh-", "ecdsa-", "sk-", "rsa-sha2-")):
        host = config.host if config.port == 22 else f"[{config.host}]:{config.port}"
        value = f"{host} {value}"
    return (value.rstrip() + "\n").encode("utf-8")


async def _read_bounded(stream: Any, limit: int) -> tuple[bytes, bool]:
    chunks: list[bytes] = []
    stored = 0
    truncated = False
    while True:
        chunk = await stream.read(_READ_CHUNK)
        if not chunk:
            break
        raw = chunk if isinstance(chunk, bytes) else str(chunk).encode("utf-8")
        remaining = limit - stored
        if remaining > 0:
            kept = raw[:remaining]
            chunks.append(kept)
            stored += len(kept)
        if len(raw) > max(remaining, 0):
            truncated = True
    return b"".join(chunks), truncated


async def _reply_to_exec_challenge(process: Any, respond: Callable[[str], bytes]) -> None:
    try:
        challenge = cast(bytes, await process.stdout.readexactly(_AUTHORIZATION_CHALLENGE_BYTES))
        if not challenge.endswith(b"\n"):
            raise ValueError("Invalid challenge framing")
        response = respond(challenge[:-1].decode("ascii"))
    except (asyncio.IncompleteReadError, ValueError):
        raise RuntimeError("The Console helper did not issue a valid authorization challenge") from None
    process.stdin.write(response)


class SshExecutionTransport:
    """Pooled SSH connection with bounded-output command execution."""

    def __init__(self, config: SshConnectionConfig) -> None:
        self.config = config
        self._connection: Any | None = None
        self._connect_lock = asyncio.Lock()
        self._idle_handle: asyncio.TimerHandle | None = None
        self._home: str | None = None
        self._helper_checked = False
        self._helper_path: str | None = None
        self._helper_version: str | None = None
        self._active_runs: set[UUID] = set()
        self._active_operations = 0
        self._persistent = False

    async def _new_connection(self) -> Any:
        passphrase = (
            self.config.private_key_passphrase.get_secret_value()
            if self.config.private_key_passphrase is not None
            else None
        )
        key = asyncssh.import_private_key(
            self.config.private_key.get_secret_value(),
            passphrase=passphrase,
        )
        return await asyncio.wait_for(
            asyncssh.connect(
                self.config.host,
                port=self.config.port,
                username=self.config.username,
                client_keys=[key],
                known_hosts=_known_hosts_data(self.config),
                agent_path=None,
            ),
            timeout=self.config.connect_timeout_s,
        )

    def _schedule_idle_close(self) -> None:
        if self._idle_handle is not None:
            self._idle_handle.cancel()
            self._idle_handle = None
        if self._active_operations or self._persistent:
            return
        loop = asyncio.get_running_loop()

        async def close_if_idle() -> None:
            # A fired timer may already have queued its work item when another user
            # acquires the connection. Only the current idle period may close it.
            if self._idle_handle is handle and not self._active_operations and not self._persistent:
                await self.close()

        handle = loop.call_later(
            _IDLE_CLOSE_SECONDS,
            lambda: asyncio.create_task(close_if_idle()),
        )
        self._idle_handle = handle

    async def connection(self) -> Any:
        async with self._connect_lock:
            if self._connection is None or self._connection.is_closed():
                self._connection = await self._new_connection()
            self._schedule_idle_close()
            return self._connection

    async def close(self) -> None:
        if self._idle_handle is not None:
            self._idle_handle.cancel()
            self._idle_handle = None
        connection, self._connection = self._connection, None
        self._persistent = False
        if connection is not None:
            connection.close()
            await connection.wait_closed()

    async def persistent_connection(self) -> Any:
        """Retain a dedicated transport until its owner closes it explicitly."""
        self._persistent = True
        connection = await self.connection()
        if self._idle_handle is not None:
            self._idle_handle.cancel()
            self._idle_handle = None
        return connection

    @asynccontextmanager
    async def active_connection(self) -> AsyncGenerator[Any]:
        """Keep the shared connection alive until every current user releases it."""
        self._active_operations += 1
        self._schedule_idle_close()
        try:
            yield await self.connection()
        finally:
            self._active_operations -= 1
            if self._connection is not None:
                self._schedule_idle_close()

    async def _simple(self, command: str, timeout_s: float = 10.0) -> Any:
        async with self.active_connection() as connection:
            return await asyncio.wait_for(
                connection.run(command, check=False),
                timeout=timeout_s,
            )

    async def home(self) -> str:
        if self._home is None:
            result = await self._simple("printf '%s' \"$HOME\"")
            home = str(result.stdout or "").strip()
            if result.exit_status != 0 or not home.startswith("/"):
                raise RuntimeError("Unable to discover the remote Unix home")
            self._home = home.rstrip("/") or "/"
        return self._home

    async def resolve_path(self, value: str = ".", *, must_exist: bool = True) -> tuple[str, str]:
        home = await self.home()
        clean = (value or ".").strip().replace("\\", "/")
        if clean == "~":
            clean = "."
        elif clean.startswith("~/"):
            clean = clean[2:]
        candidate = PurePosixPath(clean)
        if candidate.is_absolute():
            absolute = candidate
        else:
            absolute = PurePosixPath(home) / candidate
        if ".." in absolute.parts:
            raise ValueError("Path traversal outside the SSH home is not allowed")

        connection = await self.connection()
        sftp = await connection.start_sftp_client()
        try:
            real_home = str(await sftp.realpath(home)).rstrip("/") or "/"
            if must_exist:
                real = str(await sftp.realpath(str(absolute)))
            else:
                parent = str(await sftp.realpath(str(absolute.parent)))
                real = str(PurePosixPath(parent) / absolute.name)
        finally:
            sftp.exit()
        if real != real_home and not real.startswith(real_home + "/"):
            raise ValueError("Path resolves outside the SSH home")
        relative = PurePosixPath(real).relative_to(PurePosixPath(real_home)).as_posix()
        return real, relative or "."

    async def _resolve_command_cwd(self, cwd: str) -> tuple[str, str]:
        try:
            return await self.resolve_path(cwd)
        except asyncssh.SFTPNoSuchFile as exc:
            # Only this pre-launch lookup proves that the requested command never ran.
            raise ToolCallRejectedError(_MISSING_COMMAND_CWD) from exc

    @staticmethod
    def _inside_home(home: str, path: str) -> bool:
        root = home.rstrip("/") or "/"
        return path == root or path.startswith(root + "/")

    async def _working_helper(self) -> str | None:
        if self._helper_checked:
            return self._helper_path

        if (authorization := self.native_authorization) is not None:
            path = await self.native_path(authorization)
            if (await self._simple(f"test -x {shlex.quote(path)}")).exit_status != 0:
                self._helper_checked = True
                self._helper_path = None
                self._helper_version = None
                return None
            status = await self.native_command(authorization, ["status"], timeout_s=self.config.connect_timeout_s)
            try:
                ready = json.loads(status.stdout) == {"installation": str(authorization.installation), "console": "ready"}
            except ValueError:
                ready = False
            if status.exit_code != 0 or status.stdout_truncated or not ready:
                raise RuntimeError("The installed Rust galaris-exec release is not active on the SSH Console")
            self._helper_path = path
            self._helper_version = NATIVE_HELPER_VERSION
            self._helper_checked = True
            return path
        home = await self.home()
        deployed = str(PurePosixPath(home) / _DEPLOYED_HELPER_RELATIVE)
        candidates: list[str] = []
        deployed_probe = await self._simple(
            f"test -x {shlex.quote(deployed)}",
        )
        if deployed_probe.exit_status == 0:
            candidates.append(deployed)

        discovered = await self._simple("command -v galaris-exec 2>/dev/null")
        discovered_path = str(discovered.stdout or "").strip()
        if (
            discovered.exit_status == 0
            and PurePosixPath(discovered_path).is_absolute()
            and discovered_path not in candidates
        ):
            candidates.append(discovered_path)

        self._helper_path = None
        self._helper_version = None
        for candidate in candidates:
            result = await self._simple(f"{shlex.quote(candidate)} --version")
            version = str(result.stdout or "").strip()
            if result.exit_status == 0 and version.startswith(_HELPER_VERSION_PREFIX):
                candidate_version = version.removeprefix(_HELPER_VERSION_PREFIX)
                # A legacy user installation must not mask the recoverable system helper.
                if self._helper_path is None or candidate_version == "2":
                    self._helper_path = candidate
                    self._helper_version = candidate_version
                if candidate_version == "2":
                    break
        self._helper_checked = True
        return self._helper_path

    async def _has_helper(self) -> bool:
        return await self._working_helper() is not None

    async def helper_version(self) -> str | None:
        await self._working_helper()
        return self._helper_version

    async def supports_recovery(self) -> bool:
        return await self.helper_version() in ("2", NATIVE_HELPER_VERSION)

    async def editor_architecture(self) -> str:
        result = await self._simple("uname -m")
        architecture = {"x86_64": "amd64", "aarch64": "arm64"}.get(str(result.stdout or "").strip())
        if result.exit_status != 0 or architecture is None:
            raise ValueError("The bundled VS Code runtime requires a Linux amd64 or arm64 Console")
        return architecture

    async def install_helper(self, payload: bytes, *, expected_version: str) -> str:
        """Atomically install and verify the user-scoped enhanced-console helper."""
        if not payload:
            raise ValueError("The galaris-exec payload is empty")
        home = await self.home()
        connection = await self.connection()
        sftp = await connection.start_sftp_client()
        temporary = ""
        try:
            real_home = str(await sftp.realpath(home)).rstrip("/") or "/"
            current = real_home
            for part in (".galaris", "bin"):
                candidate = str(PurePosixPath(current) / part)
                try:
                    await sftp.lstat(candidate)
                except asyncssh.SFTPNoSuchFile:
                    await sftp.mkdir(candidate)
                resolved = str(await sftp.realpath(candidate))
                if not self._inside_home(real_home, resolved):
                    raise ValueError("The galaris-exec install path leaves the SSH home")
                await sftp.chmod(resolved, 0o700)
                current = resolved

            destination = str(PurePosixPath(current) / "galaris-exec")
            temporary = str(
                PurePosixPath(current) / f".galaris-exec.part-{uuid4().hex}"
            )
            async with sftp.open(temporary, "wb", encoding=None) as output:
                await output.write(payload)
            await sftp.chmod(temporary, 0o700)

            expected_output = f"{_HELPER_VERSION_PREFIX}{expected_version}"
            staged = await self._simple(f"{shlex.quote(temporary)} --version")
            if (
                staged.exit_status != 0
                or str(staged.stdout or "").strip() != expected_output
            ):
                detail = str(staged.stderr or staged.stdout or "").strip()
                raise RuntimeError(
                    "The uploaded galaris-exec helper cannot run"
                    + (f": {detail}" if detail else "")
                )

            try:
                await sftp.posix_rename(temporary, destination)
            except asyncssh.SFTPOpUnsupported:
                try:
                    await sftp.remove(destination)
                except asyncssh.SFTPNoSuchFile:
                    pass
                await sftp.rename(temporary, destination)
            temporary = ""
        except BaseException:
            if temporary:
                try:
                    await sftp.remove(temporary)
                except (asyncssh.SFTPError, OSError):
                    pass
            raise
        finally:
            sftp.exit()

        self._helper_checked = False
        self._helper_path = None
        self._helper_version = None
        installed = await self._working_helper()
        # Detection refreshes the cache across the await; discard the earlier None narrowing.
        installed_version = cast(str | None, self._helper_version)
        if installed != destination or installed_version != expected_version:
            raise RuntimeError("The installed galaris-exec helper was not detected")
        return destination

    async def status(self) -> ConsoleStatus:
        try:
            connection = await self.connection()
            home = await self.home()
            sftp = await connection.start_sftp_client()
            test_path = str(PurePosixPath(home) / f".galaris-write-test-{uuid4().hex}")
            writable = False
            try:
                async with sftp.open(test_path, "wb") as output:
                    await output.write(b"ok")
                await sftp.remove(test_path)
                writable = True
            finally:
                sftp.exit()
            probe = " ; ".join(
                f"command -v {shlex.quote(name)} >/dev/null 2>&1 && printf '{name}\\n'"
                for name in _DETECTED_COMMANDS
            )
            commands_result = await self._simple(probe)
            detected = [
                item for item in str(commands_result.stdout or "").splitlines() if item
            ]
            enhanced = await self._has_helper()
            mode = "enhanced" if enhanced else "standard"
            return ConsoleStatus(
                reachable=True,
                authenticated=True,
                host_key_verified=True,
                home=home,
                home_writable=writable,
                sftp_available=True,
                galaris_exec_available=enhanced,
                operation_recovery_available=self._helper_version in ("2", NATIVE_HELPER_VERSION),
                mode=mode,
                detected_commands=detected,
            )
        except Exception as exc:
            logger.warning(
                "SSH console status failed for connection {}: {}",
                self.config.connection_id,
                exc,
            )
            return ConsoleStatus(
                reachable=False,
                authenticated=False,
                host_key_verified=False,
                error=f"{type(exc).__name__}: {exc}",
            )

    async def exec(
        self,
        command: str,
        cwd: str = ".",
        timeout_s: float | None = None,
        *,
        stdin: bytes | None = None,
        reject_missing_cwd: bool = False,
    ) -> ConsoleResult:
        if not command.strip():
            raise ToolCallRejectedError("Command must not be empty")
        async with self.active_connection():
            return await self._exec(command, cwd, timeout_s, stdin=stdin, reject_missing_cwd=reject_missing_cwd)

    async def _exec(
        self, command: str, cwd: str, timeout_s: float | None, *, stdin: bytes | None,
        respond_to_challenge: Callable[[str], bytes] | None = None,
        reject_missing_cwd: bool = False,
    ) -> ConsoleResult:
        resolve_cwd = self._resolve_command_cwd if reject_missing_cwd else self.resolve_path
        absolute_cwd, relative_cwd = await resolve_cwd(cwd)
        shell_command = (
            f"cd -- {shlex.quote(absolute_cwd)} && "
            f"exec /bin/bash -c {shlex.quote(command)}"
        )
        connection = await self.connection()
        started = time.perf_counter()
        process = await connection.create_process(shell_command, encoding=None)
        stderr_work = asyncio.create_task(_read_bounded(process.stderr, _OUTPUT_LIMIT))
        stdout_work: asyncio.Task[tuple[bytes, bool]] | None = None
        timed_out = False
        limit = timeout_s if timeout_s is not None else self.config.command_timeout_s
        limit = max(1.0, min(float(limit), 86400.0))
        try:
            async with asyncio.timeout(limit):
                if respond_to_challenge is not None:
                    await _reply_to_exec_challenge(process, respond_to_challenge)
                if stdin is not None:
                    process.stdin.write(stdin)
                process.stdin.write_eof()
                stdout_work = asyncio.create_task(_read_bounded(process.stdout, _OUTPUT_LIMIT))
                await process.wait_closed()
        except TimeoutError:
            timed_out = True
            process.close()
            await process.wait_closed()
        except BaseException:
            process.close()
            if stdout_work is not None:
                stdout_work.cancel()
            stderr_work.cancel()
            await asyncio.gather(
                *(work for work in (stdout_work, stderr_work) if work is not None),
                return_exceptions=True,
            )
            raise
        stdout_data, stdout_truncated = await stdout_work if stdout_work is not None else (b"", False)
        stderr_data, stderr_truncated = await stderr_work
        exit_code = process.exit_status
        status = (
            "outcome_unknown"
            if timed_out or exit_code is None or exit_code < 0
            else "completed"
            if exit_code == 0
            else "failed"
        )
        duration_ms = int((time.perf_counter() - started) * 1000)
        logger.info(
            "SSH console command: connection={} host={} duration_ms={} status={} exit_code={}",
            self.config.connection_id,
            self.config.host,
            duration_ms,
            status,
            exit_code,
        )
        return ConsoleResult(
            status=status,
            exit_code=exit_code,
            stdout=stdout_data.decode("utf-8", errors="replace"),
            stderr=stderr_data.decode("utf-8", errors="replace"),
            stdout_truncated=stdout_truncated,
            stderr_truncated=stderr_truncated,
            duration_ms=duration_ms,
            cwd=relative_cwd,
        )

    async def verify_exec_installation(self, path: str, authorization: ExecAuthorization) -> None:
        """Verify that the staged helper accepts a request signed by its own installation key."""
        if authorization.connection_scope != self.config.recovery_scope:
            raise ValueError("The galaris-exec installation key does not match the Console connection")

        def signed_reply(challenge: str) -> bytes:
            return (authorization.sign_command(challenge, ["prove"]).get_secret_value() + "\n").encode("ascii")

        async with self.active_connection():
            result = await self._exec(
                f"{shlex.quote(path)} authorize", ".", self.config.connect_timeout_s,
                stdin=None, respond_to_challenge=signed_reply,
            )
        try:
            expected = {"installation": str(authorization.installation)}
            if result.exit_code == 0 and not result.stdout_truncated and json.loads(result.stdout) == expected:
                return
        except ValueError:
            pass
        raise RuntimeError("The Console helper did not verify its installation key")

    @property
    def native_authorization(self) -> ExecAuthorization | None:
        if self.config.exec_installation is None or self.config.exec_signing_key is None:
            return None
        return ExecAuthorization(self.config.exec_installation, self.config.recovery_scope, self.config.exec_signing_key)

    async def native_path(self, authorization: ExecAuthorization) -> str:
        if authorization.connection_scope != self.config.recovery_scope:
            raise ValueError("The galaris-exec installation key does not match the Console connection")
        home, _ = await self.resolve_path(".")
        return str(PurePosixPath(home) / ".galaris" / "exec" / authorization.connection_directory
                   / "releases" / str(authorization.installation) / "galaris-exec")

    async def native_command(
        self, authorization: ExecAuthorization, arguments: list[str], data: bytes = b"", *,
        timeout_s: float | None = None,
    ) -> ConsoleResult:
        def signed_reply(challenge: str) -> bytes:
            token = authorization.sign_command(challenge, arguments, data)
            return (token.get_secret_value() + "\n").encode("ascii")

        async with self.active_connection():
            path = await self.native_path(authorization)
            return await self._exec(
                f"{shlex.quote(path)} authorize", ".", timeout_s,
                stdin=None, respond_to_challenge=signed_reply,
            )

    async def activate_native_exec(self, authorization: ExecAuthorization, *, stop_editors: bool = False) -> None:
        async with self.active_connection() as connection:
            path = PurePosixPath(await self.native_path(authorization))
            root = path.parents[2]
            marker = str(root / "pending-release")
            temporary = str(root / f".activation-{uuid4().hex}")
            sftp: asyncssh.SFTPClient = await connection.start_sftp_client()
            opened = False
            try:
                declaration = (str(authorization.installation) + "\n").encode()
                async with sftp.open(temporary, "xb", asyncssh.SFTPAttrs(permissions=0o600), encoding=None) as output:
                    opened = True
                    await output.write(declaration)
                try:
                    await sftp.posix_rename(temporary, marker)
                except asyncssh.SFTPOpUnsupported:
                    try:
                        async with sftp.open(marker, "rb", encoding=None) as incoming:
                            if await incoming.read(38) != declaration:
                                raise RuntimeError("The SSH Console has a pending activation for a different release")
                    except asyncssh.SFTPNoSuchFile:
                        await sftp.rename(temporary, marker)
                arguments = ["activate", "--stop-editors"] if stop_editors else ["activate"]
                result = await self.native_command(authorization, arguments, timeout_s=15)
                if result.exit_code == 0 and not result.stdout_truncated:
                    try:
                        if json.loads(result.stdout) == {"installation": str(authorization.installation)}:
                            return
                    except ValueError:
                        pass
                raise NativeExecActivationError(result)
            finally:
                if opened:
                    try:
                        await sftp.remove(temporary)
                    except asyncssh.SFTPNoSuchFile:
                        pass
                    except (asyncssh.Error, OSError):
                        logger.warning("Could not remove a temporary activation file for Console {}", self.config.connection_id)
                sftp.exit()

    async def stage_native_exec(
        self, binary: bytes, authorization: ExecAuthorization, *, editor_archive: Path | None = None,
    ) -> str:
        """Publish a verified candidate without replacing the active executable."""
        if not binary.startswith(b"\x7fELF") or authorization.connection_scope != self.config.recovery_scope:
            raise ValueError("The native galaris-exec candidate does not match the Console connection")
        identity = authorization.public_identity()
        archive_size = editor_archive.stat().st_size if editor_archive is not None else 0
        if editor_archive is not None and not 0 < archive_size <= _EDITOR_ARCHIVE_MAX_BYTES:
            raise ValueError("The bundled VS Code archive is empty or exceeds its size limit")
        archive_trailer = archive_size.to_bytes(8, "big") + b"GALXVS01" if editor_archive is not None else b""
        image_size = len(binary) + archive_size + len(archive_trailer) + len(identity)
        archive_hash = sha256()
        image_hash = sha256(binary)

        def editor_chunks() -> Iterator[bytes]:
            if editor_archive is not None:
                with editor_archive.open("rb") as source:
                    remaining = archive_size
                    while remaining:
                        chunk = source.read(min(remaining, _BUNDLE_CHUNK))
                        if not chunk:
                            raise ValueError("The bundled VS Code archive changed while it was being read")
                        archive_hash.update(chunk)
                        image_hash.update(chunk)
                        remaining -= len(chunk)
                        yield chunk

        def expected_image_digest() -> bytes:
            for _ in editor_chunks():
                pass
            image_hash.update(archive_trailer)
            image_hash.update(identity)
            return image_hash.digest()

        async with self.active_connection() as connection:
            sftp: asyncssh.SFTPClient = await connection.start_sftp_client(sftp_version=3)
            temporary: str | None = None
            try:
                home = str(await sftp.realpath(await self.home()))
                home_info = await sftp.stat(home)
                directory = PurePosixPath(home)
                if (
                    not directory.is_absolute() or directory == PurePosixPath("/")
                    or home_info.type != FILEXFER_TYPE_DIRECTORY or home_info.uid is None
                    or home_info.permissions is None or home_info.permissions & 0o022
                ):
                    raise ValueError("The SSH home must have a known owner and disallow writes by other accounts")
                for part in (".galaris", "exec", authorization.connection_directory, "releases", str(authorization.installation)):
                    directory /= part
                    try:
                        info = await sftp.lstat(str(directory))
                    except asyncssh.SFTPNoSuchFile:
                        try:
                            await sftp.mkdir(str(directory), asyncssh.SFTPAttrs(permissions=0o700))
                        except asyncssh.SFTPFileAlreadyExists:
                            pass
                        info = await sftp.lstat(str(directory))
                    if (
                        info.type != FILEXFER_TYPE_DIRECTORY or info.permissions is None
                        # The legacy helper may have created this ancestor with mode 0755.
                        or info.permissions & (0o022 if part == ".galaris" else 0o077)
                        or info.uid != home_info.uid
                        or str(await sftp.realpath(str(directory))) != str(directory)
                    ):
                        raise ValueError("The native galaris-exec directory must be private and belong to the SSH account")

                destination = str(directory / "galaris-exec")
                try:
                    info = await sftp.lstat(destination)
                except asyncssh.SFTPNoSuchFile:
                    pending_file = str(directory / f".galaris-exec.part-{uuid4().hex}")
                    async with sftp.open(pending_file, "xb", asyncssh.SFTPAttrs(permissions=0o600), encoding=None) as output:
                        temporary = pending_file
                        await output.write(binary)
                        for chunk in editor_chunks():
                            await output.write(chunk)
                        await output.write(archive_trailer)
                        await output.write(identity)
                    await sftp.chmod(temporary, 0o700)
                    await self.verify_exec_installation(temporary, authorization)
                    await sftp.rename(temporary, destination)
                    temporary = None
                else:
                    if (
                        info.type != FILEXFER_TYPE_REGULAR or info.permissions is None
                        or info.permissions & 0o7777 != 0o700
                        or info.uid != home_info.uid
                    ):
                        raise ValueError("The staged galaris-exec must be a private regular file")
                    if info.size != image_size:
                        raise NativeExecBundleMismatch("The staged galaris-exec does not match the selected release")
                    expected = await asyncio.to_thread(expected_image_digest)
                    actual = sha256()
                    async with sftp.open(destination, "rb", encoding=None) as source:
                        remaining = image_size
                        while remaining:
                            data = cast(bytes, await source.read(min(remaining, _BUNDLE_CHUNK)))
                            if not data:
                                raise ValueError("The staged galaris-exec could not be read completely")
                            actual.update(data)
                            remaining -= len(data)
                    if actual.digest() != expected:
                        raise NativeExecBundleMismatch("The staged galaris-exec does not match the selected release")
                    await self.verify_exec_installation(destination, authorization)
                if editor_archive is not None:
                    def signed_reply(challenge: str) -> bytes:
                        token = authorization.sign_command(challenge, ["editor", "prepare"], archive_hash.digest())
                        return (token.get_secret_value() + "\n").encode("ascii")

                    prepared = await self._exec(
                        f"{shlex.quote(destination)} authorize", ".", 960,
                        stdin=None, respond_to_challenge=signed_reply,
                    )
                    if prepared.exit_code != 0 or prepared.stdout_truncated or prepared.stdout.strip() != '{"editor":"prepared"}':
                        raise NativeExecPreparationError(prepared)
                return destination
            finally:
                if temporary is not None:
                    try:
                        await sftp.remove(temporary)
                    except (asyncssh.SFTPError, OSError):
                        logger.warning("Could not remove a staged native helper for connection {}", self.config.connection_id)
                sftp.exit()

    @asynccontextmanager
    async def open_authenticated_editor(
        self, authorization: ExecAuthorization, *, session: UUID | None = None,
    ) -> AsyncGenerator[tuple[Any, Any]]:
        """Open an authenticated byte stream to this installation's private editor socket."""
        if authorization.connection_scope != self.config.recovery_scope:
            raise ValueError("The galaris-exec installation key does not match the Console connection")

        def signed_reply(challenge: str) -> bytes:
            arguments = ["editor", "proxy"] if session is None else ["editor", "proxy", str(session)]
            return (authorization.sign_command(challenge, arguments).get_secret_value() + "\n").encode("ascii")

        async with self.active_connection() as connection:
            async with asyncio.timeout(self.config.connect_timeout_s):
                home, _ = await self.resolve_path(".")
                path = str(
                    PurePosixPath(home) / ".galaris" / "exec" / authorization.connection_directory
                    / "releases" / str(authorization.installation) / "galaris-exec"
                )
                process = await connection.create_process(f"{shlex.quote(path)} authorize", encoding=None)
            stderr = asyncio.create_task(_read_bounded(process.stderr, _OUTPUT_LIMIT))
            try:
                try:
                    async with asyncio.timeout(self.config.connect_timeout_s):
                        await _reply_to_exec_challenge(process, signed_reply)
                        if await process.stdout.readexactly(3) != b"OK\n":
                            raise RuntimeError("The Console helper rejected the editor channel")
                except (asyncio.IncompleteReadError, RuntimeError) as exc:
                    try:
                        detail, _ = await asyncio.wait_for(asyncio.shield(stderr), timeout=0.25)
                    except (TimeoutError, OSError, asyncssh.Error):
                        detail = b""
                    message = str(exc) if isinstance(exc, RuntimeError) else "The Console helper rejected the editor channel"
                    raise NativeEditorChannelError(detail.decode("utf-8", errors="replace"), message=message) from None
                yield process.stdout, process.stdin
            finally:
                process.close()
                stderr.cancel()
                await asyncio.gather(stderr, return_exceptions=True)
                await process.wait_closed()

    async def uninstall_native_exec(self, authorization: ExecAuthorization) -> bool:
        """Remove the authenticated release and earlier releases of the same connection."""
        if authorization.connection_scope != self.config.recovery_scope:
            raise ValueError("The galaris-exec installation key does not match the Console connection")

        def signed_reply(challenge: str) -> bytes:
            token = authorization.sign_command(challenge, ["uninstall"])
            return (token.get_secret_value() + "\n").encode("ascii")

        async with self.active_connection() as connection:
            home, _ = await self.resolve_path(".")
            path = PurePosixPath(home) / ".galaris" / "exec" / authorization.connection_directory / "releases" / str(authorization.installation) / "galaris-exec"
            sftp: asyncssh.SFTPClient = await connection.start_sftp_client()
            try:
                try:
                    info = await sftp.lstat(str(path))
                except asyncssh.SFTPNoSuchFile:
                    return False
                if info.type != FILEXFER_TYPE_REGULAR or str(await sftp.realpath(str(path))) != str(path):
                    raise ValueError("The managed galaris-exec path does not refer to a regular installation")
            finally:
                sftp.exit()
            result = await self._exec(
                f"{shlex.quote(str(path))} authorize", ".", self.config.command_timeout_s,
                stdin=None, respond_to_challenge=signed_reply,
            )
        try:
            removed = json.loads(result.stdout)["removed"]
            if result.exit_code == 0 and not result.stdout_truncated and type(removed) is int and removed > 0:
                return True
        except (ValueError, KeyError, TypeError):
            pass
        raise RuntimeError("The native galaris-exec could not be removed. Close any open Console editor sessions and retry.")

    async def _managed_legacy_editor(self, sftp: asyncssh.SFTPClient, directory: PurePosixPath) -> bool:
        try:
            async for entry in sftp.scandir(str(directory)):
                if entry.filename in ("native.json", "native.pending.json") or re.fullmatch(r"bundle-[a-f0-9]{64}", str(entry.filename)):
                    return True
        except asyncssh.SFTPNoSuchFile:
            pass
        return False

    async def has_managed_legacy_editor(self) -> bool:
        token = self.config.code_runtime_token
        if token is None:
            return False
        async with self.active_connection() as connection:
            home, _ = await self.resolve_path(".")
            sftp: asyncssh.SFTPClient = await connection.start_sftp_client()
            try:
                path = PurePosixPath(home) / ".galaris/code-editor"
                try:
                    info = await sftp.lstat(str(path))
                except asyncssh.SFTPNoSuchFile:
                    return False
                if info.type != FILEXFER_TYPE_DIRECTORY or str(await sftp.realpath(str(path))) != str(path):
                    raise ValueError("The legacy editor directory is outside its managed SSH home")
                if not await self._managed_legacy_editor(sftp, path):
                    return False
                credential = str(path / "credential")
                try:
                    info = await sftp.lstat(credential)
                    if info.type != FILEXFER_TYPE_REGULAR:
                        return False
                    async with sftp.open(credential, "rb", encoding=None) as incoming:
                        retained = cast(bytes, await incoming.read(1024))
                except asyncssh.SFTPNoSuchFile:
                    return False
                return compare_digest(retained.strip(), token.get_secret_value().encode())
            finally:
                sftp.exit()

    async def uninstall_legacy_exec(self, payload: bytes, *, installed_only: bool = False,
                                    force: bool = False) -> tuple[bool, bool]:
        """Stop the managed per-account editor before removing its installed launcher."""
        async with self.active_connection() as connection:
            home, _ = await self.resolve_path(".")
            directory = PurePosixPath(home) / ".galaris"
            helper = directory / "bin/galaris-exec"
            sftp: asyncssh.SFTPClient = await connection.start_sftp_client()
            temporary: str | None = None
            try:
                try:
                    root = await sftp.lstat(str(directory))
                except asyncssh.SFTPNoSuchFile:
                    return False, False
                owner = (await sftp.stat(home)).uid
                if (
                    root.type != FILEXFER_TYPE_DIRECTORY or root.uid != owner or owner is None
                    or root.permissions is None or root.permissions & 0o022
                    or str(await sftp.realpath(str(directory))) != str(directory)
                ):
                    raise ValueError("The managed galaris-exec directory is not owned by the SSH account")
                try:
                    info = await sftp.lstat(str(helper))
                except asyncssh.SFTPNoSuchFile:
                    info = None
                if info is not None and (
                    info.type != FILEXFER_TYPE_REGULAR or info.uid != owner
                    or str(await sftp.realpath(str(helper))) != str(helper)
                ):
                    raise ValueError("The managed galaris-exec launcher is not a regular file in the SSH home")
                if info is None:
                    if installed_only and not await self._managed_legacy_editor(sftp, directory / "code-editor"):
                        return False, False
                    try:
                        await sftp.lstat(str(directory / "code-editor"))
                    except asyncssh.SFTPNoSuchFile:
                        return False, False
                candidate = str(directory / f".galaris-exec-uninstall-{uuid4().hex}")
                async with sftp.open(candidate, "xb", asyncssh.SFTPAttrs(permissions=0o600), encoding=None) as output:
                    temporary = candidate
                    await output.write(payload)
                token = self.config.code_runtime_token
                result = await self._exec(
                    f"/usr/bin/python3 {shlex.quote(candidate)} editor uninstall" + (" --force" if force else ""), ".", 90,
                    stdin=((token.get_secret_value() if token else "") + "\n").encode(),
                )
                try:
                    receipt = cast(dict[str, object], json.loads(result.stdout))
                    editor_removed = receipt.get("removed")
                except (ValueError, AttributeError):
                    receipt = {}
                    editor_removed = None
                if result.exit_code != 0 or result.stdout_truncated or not isinstance(editor_removed, bool):
                    reason = receipt.get("error")
                    messages = {
                        "legacy_python_missing": "The old galaris-exec installation could not be removed because /usr/bin/python3 is unavailable on the SSH Console.",
                        "sessions_active": "Save your files and close the open code editor sessions before uninstalling galaris-exec.",
                        "deployment_path": "The editor files differ from the managed installation on the SSH Console.",
                        "credential_invalid": "The saved editor credential does not match the managed installation on the SSH Console.",
                        "credential_missing": "The managed editor credential is missing on the SSH Console.",
                        "systemd_user": "The SSH account's galaris-exec service could not be stopped through systemd.",
                        "release_cleanup": "The editor service was stopped, but an installed release could not be deleted.",
                        "legacy_network_in_use": "The legacy editor network is still in use or its ownership could not be verified.",
                        "docker_access": "The old deployment could not be inspected with the SSH account's Docker permissions.",
                        "docker_command_failed": "Docker could not remove a resource from the old managed editor deployment.",
                        "home_mismatch": "The detected Docker editor belongs to another SSH home.",
                    }
                    if result.exit_code == 127:
                        reason = "legacy_python_missing"
                    if not isinstance(reason, str) or reason not in messages:
                        raise LegacyExecCleanupError("release_cleanup", "The legacy galaris-exec uninstaller failed on the SSH Console.", result)
                    raise LegacyExecCleanupError(reason, messages[reason], result)
                if info is not None:
                    await sftp.remove(str(helper))
                self._helper_checked = False
                return info is not None, editor_removed
            finally:
                if temporary is not None:
                    try:
                        await sftp.remove(temporary)
                    except (asyncssh.SFTPError, OSError):
                        logger.warning("Could not remove the temporary uninstaller for connection {}", self.config.connection_id)
                sftp.exit()

    async def _require_helper(self) -> str:
        helper = await self._working_helper()
        if helper is None:
            raise ToolCallRejectedError("This SSH target does not provide galaris-exec")
        return helper

    @staticmethod
    def _session_result(
        result: ConsoleResult, expected_run_id: UUID | None = None, *, signed: bool = False,
    ) -> ConsoleResult:
        if result.exit_code != 0:
            raise RuntimeError("The console helper returned no acknowledged operation receipt")
        try:
            payload = cast(dict[str, Any], json.loads(result.stdout))
            if not signed:
                payload.pop("failure_code", None)
            receipt = ConsoleResult.model_validate(payload)
            if receipt.run_id is None or (expected_run_id is not None and receipt.run_id != expected_run_id):
                raise ValueError("The console receipt does not match the requested operation")
            return receipt
        except (AttributeError, json.JSONDecodeError, TypeError, ValueError) as exc:
            raise RuntimeError("Invalid response from galaris-exec") from exc

    @staticmethod
    def _require_command_cwd(result: ConsoleResult) -> ConsoleResult:
        if result.status == "failed" and result.failure_code == "cwd_not_found" and result.exit_code is None:
            raise ToolCallRejectedError(_MISSING_COMMAND_CWD)
        return result

    async def start(
        self,
        command: str,
        cwd: str = ".",
        *,
        work_id: UUID | None = None,
        operation_id: UUID | None = None,
    ) -> ConsoleResult:
        helper_path = await self._require_helper()
        if (authorization := self.native_authorization) is not None:
            run = operation_id or uuid4()
            absolute_cwd, _ = await self._resolve_command_cwd(cwd)
            payload = json.dumps({
                "cwd": absolute_cwd, "command": command, "work": str(work_id) if work_id is not None else None,
            }).encode()
            result = self._session_result(await self.native_command(authorization, ["console", "start", str(run)], payload), run, signed=True)
            if result.status == "running":
                self._active_runs.add(run)
            return self._require_command_cwd(result)
        if operation_id is not None and not await self.supports_recovery():
            raise ToolCallRejectedError("Install galaris-exec version 2 to use recoverable console operations")
        absolute_cwd, _relative = await self._resolve_command_cwd(cwd)
        helper = (
            f"{shlex.quote(helper_path)} start --cwd "
            f"{shlex.quote(absolute_cwd)} "
            f"{'--work-id ' + str(work_id) + ' ' if work_id is not None else ''}"
            f"{'--run-id ' + str(operation_id) + ' ' if operation_id is not None else ''}"
            f"-- {shlex.quote(command)}"
        )
        result = self._session_result(await self.exec(helper, "."), operation_id)
        if result.run_id is not None and result.status == "running":
            self._active_runs.add(result.run_id)
        return result

    async def exec_operation(
        self, command: str, *, operation_id: UUID, work_id: UUID | None,
        cwd: str = ".", timeout_s: float | None = None,
    ) -> ConsoleResult:
        if not await self.supports_recovery():
            # Standard SSH remains available, with conservative unknown-outcome handling.
            return await self.exec(command, cwd, timeout_s, reject_missing_cwd=True)
        result = await self.start(command, cwd, work_id=work_id, operation_id=operation_id)
        deadline = time.monotonic() + max(1.0, min(timeout_s if timeout_s is not None else self.config.command_timeout_s, 86400.0))
        while result.status == "running" and time.monotonic() < deadline:
            await asyncio.sleep(0.1)
            result = await self.poll(operation_id)
        if result.status == "running":
            result = self._require_command_cwd(await self.stop(operation_id))
            if result.status != "outcome_unknown":
                result = result.model_copy(update={"status": "timed_out"})
        return self._require_command_cwd(result)

    async def recover_operation(
        self,
        operation_id: UUID,
        *,
        allow_running: bool = False,
    ) -> ConsoleResult | None:
        if not await self.supports_recovery():
            return None
        result = await self.poll(operation_id)
        if result.run_id != operation_id or result.status == "outcome_unknown":
            return None
        if result.status == "running" and not allow_running:
            return None
        return result

    async def poll(self, run_id: UUID, cursor: int = 0) -> ConsoleResult:
        if (authorization := self.native_authorization) is not None:
            receipt = self._session_result(await self.native_command(
                authorization, ["console", "poll", str(run_id)], str(min(max(0, cursor), (1 << 64) - 1)).encode(),
            ), run_id, signed=True)
            if receipt.status != "running":
                self._active_runs.discard(run_id)
            return receipt
        helper_path = await self._require_helper()
        helper = (
            f"{shlex.quote(helper_path)} poll --run-id {run_id} "
            f"--cursor {max(0, cursor)}"
        )
        result = self._session_result(await self.exec(helper, "."), run_id)
        if result.status != "running":
            self._active_runs.discard(run_id)
        return result

    async def write(self, run_id: UUID, data: str) -> ConsoleResult:
        if (authorization := self.native_authorization) is not None:
            return self._session_result(await self.native_command(
                authorization, ["console", "write", str(run_id)], data.encode(),
            ), run_id)
        helper_path = await self._require_helper()
        helper = f"{shlex.quote(helper_path)} write --run-id {run_id}"
        return self._session_result(
            await self.exec(helper, ".", stdin=data.encode("utf-8")), run_id
        )

    async def stop(self, run_id: UUID) -> ConsoleResult:
        if (authorization := self.native_authorization) is not None:
            try:
                return self._session_result(
                    await self.native_command(authorization, ["console", "stop", str(run_id)]), run_id, signed=True,
                )
            finally:
                self._active_runs.discard(run_id)
        helper_path = await self._require_helper()
        helper = f"{shlex.quote(helper_path)} stop --run-id {run_id}"
        try:
            return self._session_result(await self.exec(helper, "."), run_id)
        finally:
            self._active_runs.discard(run_id)

    async def cancel_active(self) -> None:
        """Best-effort cancellation of enhanced runs started by this work item action."""
        run_ids = tuple(self._active_runs)
        if not run_ids:
            return
        await asyncio.gather(
            *(self.stop(run_id) for run_id in run_ids),
            return_exceptions=True,
        )
