"""Upload the packaged editor and verify it over the pinned Console transport."""

from errno import EOPNOTSUPP
from pathlib import Path
import shlex
from typing import Literal, cast
from zipfile import ZipFile

import httpx
import asyncssh
from pydantic import BaseModel, Field, SecretStr, ValidationError

from app.code import (CodeConnection, WorkspaceTarget, RUNTIME_CONFIGURATION_LOCK_OFFSET, prepare_runtime_configuration,
    finish_runtime_configuration, invalidate_sessions_for_runtime_upgrade, lock_runtime_upgrade)
from app.console import (HELPER_VERSION, ConsoleEditorInstallResult, ConsoleResult, SshConnectionConfig, SshExecutionTransport, code_runtime_tunnel, helper_payload,
    configure_editor_runtime, connection_generation, discover_repository, resolve_connection, resolve_active_connection,
    ConsoleHelperInstallResult, LegacyExecCleanupError, NativeExecActivationError, NativeExecBundleMismatch, NativeExecPreparationError, NATIVE_HELPER_VERSION,
    activate_exec_authorization, pending_exec_authorization, replace_pending_exec_authorization, shared_legacy_helper)
from core.database import get_db
from core.i18n import current_language, render_prompt, t
from core.update_diagnostics import record_update_failure
from sqlalchemy import text

_EDITOR_RUNTIME_DIR = Path("/opt/galaris-editor-runtime")
_NATIVE_HELPER_DIR = Path("/opt/galaris-exec")


class DeploymentReceipt(BaseModel):
    port: int = Field(ge=1, le=65535)
    version: str
    already_installed: bool


class DeploymentCheck(BaseModel):
    managed: bool = True
    update_required: bool
    port: int | None = Field(default=None, ge=1, le=65535)


class DeploymentFailure(BaseModel):
    error: str
    diagnostic: list[dict[str, object]] = Field(default_factory=list[dict[str, object]], max_length=8)


_FAILURE_MESSAGES = {
    "docker_missing": "Docker is not installed or is absent from the SSH command PATH",
    "docker_timeout": "A Docker command timed out",
    "docker_access": "The SSH account cannot access the Docker daemon",
    "compose_unavailable": "Docker Compose is unavailable to the SSH account",
    "docker_command_failed": "A Docker inspection, build or container command failed",
    "account_home": "The SSH account must be non-system and own its home directory",
    "deployment_path": "The deployment directory leaves the SSH account home",
    "credential_missing": "The managed editor credential file is missing",
    "editor_missing": "The managed editor service is missing or unreachable",
    "credential_invalid": "The retained editor credential is invalid",
    "home_mismatch": "The existing editor belongs to another home directory",
    "upgrade_required": "The existing editor requires an explicit upgrade",
    "sessions_active": "Editor processes are still active; save files and close editor sessions for this SSH account",
    "port_binding": "The editor control port must be bound only to loopback",
    "user_namespaces": "The editor Bubblewrap user namespace check failed",
    "native_namespaces": "Linux refused the native editor isolation for this SSH account. Check user namespaces and Landlock",
    "native_installation": "The signed galaris-exec installation could not be verified or activated",
    "native_busy": "An editor session or Console operation is still running or awaiting recovery",
    "editor_shutdown": "A managed editor did not stop after its lease was revoked; the previous release was not replaced",
    "health_verification": "The editor health response does not match the required protocol/version",
    "health_timeout": "The editor did not become ready",
    "release_cleanup": "The new editor is ready, but an older managed release could not be deleted",
    "legacy_python_missing": "The new version is active. The old installation could not be removed because its uninstaller requires /usr/bin/python3 on the Console host",
    "legacy_network_in_use": "The legacy editor network is still in use or its Compose ownership could not be verified",
    "legacy_editor_running": "The new editor is ready. The legacy Docker editor is still running and needs explicit removal",
    "backend_bundle_missing": "The Galaris backend image is missing galaris-exec or its VS Code archive. Rebuild and recreate the Galaris backend, then retry",
    "editor_bundle": "The VS Code runtime bundled in galaris-exec could not run on the Console host",
    "editor_python_bundle": "The Python components bundled in galaris-exec could not run with /usr/bin/python3 on the Console host",
    "systemd_user": "The account's systemd user service could not be inspected or started",
    "systemd_linger": "Enable systemd lingering for the SSH account so its editor stays running after logout",
    "bubblewrap_version": "Install a Bubblewrap release that supports --bind-fd and --ro-bind-fd",
    "port_in_use": "The saved editor port is in use; close the editor and free the port before updating galaris-exec",
}


class EditorDeploymentError(ValueError):
    """A fixed diagnostic safe to print without exposing remote output."""

    def __init__(self, stage: Literal["inspection", "upgrade", "installation"], reason: str = "unknown",
                 diagnostic: list[dict[str, object]] | None = None, *, message: str | None = None) -> None:
        if reason not in _FAILURE_MESSAGES:
            reason = "unknown"
        message = message or _FAILURE_MESSAGES.get(reason, "The remote controller failed without a recognized diagnostic")
        super().__init__(f"{stage} [{reason}]: {message}")
        self.reason = reason
        self.diagnostic = diagnostic


def _deployment_error(result: ConsoleResult, stage: Literal["inspection", "upgrade", "installation"]) -> EditorDeploymentError:
    reason = "unknown"
    diagnostic: list[dict[str, object]] | None = None
    if not result.stdout_truncated:
        try:
            failure = DeploymentFailure.model_validate_json(result.stdout)
            reason, diagnostic = failure.error, failure.diagnostic
        except ValidationError:
            pass
    if not diagnostic:
        diagnostic = [{"type": "RemoteControllerFailure", "exit_code": result.exit_code,
                       "status": result.status, "stdout_truncated": result.stdout_truncated,
                       "stdout": result.stdout, "stderr": result.stderr}]
    return EditorDeploymentError(stage, reason, diagnostic)


_ISOLATION_FAILURES = (
    ("Creating the editor user namespace:", "user_namespace"),
    ("Disabling supplementary group changes:", "user_mapping"),
    ("Mapping the SSH account's uid:", "user_mapping"),
    ("Mapping the SSH account's gid:", "user_mapping"),
    ("Creating the editor mount and process namespaces:", "process_namespaces"),
    ("Separating the editor mount namespace from its supervisor:", "process_namespaces"),
    ("Mounting sandbox path ", "sandbox_mount"),
    ("Cloning the approved mount at ", "sandbox_mount"),
    ("Restricting a sandbox mount:", "sandbox_mount"),
    ("Installing an approved sandbox mount:", "sandbox_mount"),
    ("Verifying a read-only editor mount:", "sandbox_mount"),
    ("Creating the Landlock scope required for editor network access:", "landlock_unavailable"),
    ("Applying the editor Landlock scope:", "landlock_apply"),
)


async def _native_preflight_error(probe: ConsoleResult, mode: Literal["read", "edit"]) -> EditorDeploymentError:
    # Match the helper's step names. Arbitrary SSH output belongs only in the private diagnostic.
    fallback = "unconfirmed" if probe.status == "outcome_unknown" else "unrecognized"
    cause, line = next(((name, line) for line in probe.stderr.splitlines() for prefix, name in _ISOLATION_FAILURES
                        if line.startswith(prefix)), (fallback, ""))
    if cause == "landlock_unavailable" and line.endswith(f" (os error {EOPNOTSUPP})"):
        cause = "landlock_disabled"
    language = await current_language()
    message = render_prompt(t("console.isolation.failed", language), mode=t(f"console.isolation.{mode}", language),
                            cause=t(f"console.isolation.{cause}", language))
    return EditorDeploymentError("installation", "native_namespaces", [{
        "command": ["editor", "preflight", mode], "mode": mode, "step": cause, "exit_code": probe.exit_code,
        "status": probe.status, "stdout": probe.stdout, "stderr": probe.stderr,
        "stdout_truncated": probe.stdout_truncated, "stderr_truncated": probe.stderr_truncated,
    }], message=message)


def editor_assets(architecture: str | None) -> dict[str, bytes]:
    source = Path("/opt/galaris-code-deployment")
    if not source.is_dir():
        source = Path(__file__).resolve().parents[3] / "code-executor"
    paths = ["editor_native.py", "editor_support.py", "runtime.py", "profiles.py"]
    files = {name: (source / name).read_bytes() for name in paths}
    if architecture is not None:
        if architecture not in {"amd64", "arm64"}:
            raise ValueError("The bundled VS Code runtime requires a Linux amd64 or arm64 Console")
        files["editor-version"] = b"4.144.0"
        component = f"VS Code archive for {architecture}"
        try:
            files["editor-runtime.tar.gz"] = (_EDITOR_RUNTIME_DIR / f"{architecture}.tar.gz").read_bytes()
            component = "Python archive for the code editor"
            with ZipFile(_EDITOR_RUNTIME_DIR / "python.zip") as dependencies:
                files.update({name: dependencies.read(name) for name in dependencies.namelist()})
        except FileNotFoundError as exc:
            raise RuntimeError(
                f"The Galaris backend image is missing the bundled {component}. "
                "Rebuild and recreate the Galaris backend container, then retry installing galaris-exec."
            ) from exc
    return files


async def _deployment_credential(sftp: asyncssh.SFTPClient, home: str) -> str:
    path = home + "/.galaris/code-editor/credential"
    if str(await sftp.realpath(path)) != path:
        raise ValueError("The editor credential must stay in the deployment directory")
    async with sftp.open(path, "rb", encoding=None) as secret:
        payload = cast(object, await secret.read(129))
        if not isinstance(payload, bytes):
            raise RuntimeError("Invalid editor deployment credential encoding")
        try:
            token = payload.decode("ascii").strip()
        except UnicodeError:
            raise RuntimeError("Invalid editor deployment credential") from None
    if not 32 <= len(token) <= 128 or any(character not in "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_" for character in token):
        raise RuntimeError("Invalid editor deployment credential")
    return token


async def update_connection_code_editor(connection_id: int) -> ConsoleEditorInstallResult | None:
    """Maintain an already configured managed service without changing its access."""
    config = await resolve_active_connection(connection_id)
    if config.exec_installation is None:
        transport = SshExecutionTransport(config)
        try:
            if not await transport.has_managed_legacy_editor():
                return await _deploy(connection_id, upgrade=True, update_only=True, config=config, transport=transport)
        finally:
            await transport.close()
    result = await install_native_console(connection_id, require_active=True)
    return ConsoleEditorInstallResult(
        connection_id=connection_id, version=result.version, ready=True, already_installed=False,
    )


async def install_native_console(connection_id: int, *, require_active: bool = False) -> ConsoleHelperInstallResult:
    resolver = resolve_active_connection if require_active else resolve_connection
    config = await resolver(connection_id)
    reference = CodeConnection(connection_id=connection_id, fingerprint=connection_generation(config))
    await lock_runtime_upgrade(reference, require_idle=False)
    authorization = await pending_exec_authorization(config)

    async def retain_pending_key() -> None:
        # A resumed installation must be able to sign the staged release after a process crash.
        await get_db().commit()
        await lock_runtime_upgrade(reference, require_idle=False)
        if await resolver(connection_id) != config or await pending_exec_authorization(config) != authorization:
            raise ValueError("The Console configuration or pending release changed during installation")

    await retain_pending_key()
    transport = SshExecutionTransport(config)
    try:
        architecture = await transport.editor_architecture()
        binary = _NATIVE_HELPER_DIR / architecture
        runtime = _EDITOR_RUNTIME_DIR / (architecture + ".tar.gz")
        if not binary.is_file() or not runtime.is_file():
            raise EditorDeploymentError("installation", "backend_bundle_missing", [{
                "message": f"The backend image is missing the Linux {architecture} helper or VS Code archive",
            }])
        image = binary.read_bytes()
        try:
            path = await transport.stage_native_exec(image, authorization, editor_archive=runtime)
        except NativeExecBundleMismatch:
            previous = await transport.native_command(authorization, ["status"], timeout_s=config.connect_timeout_s)
            if (previous.exit_code != 1 or previous.stderr_truncated
                    or previous.stderr.strip() != "The galaris-exec installation is not active"):
                raise ValueError("The previous galaris-exec release could not be verified as inactive. Its deployment was kept") from None
            authorization = await replace_pending_exec_authorization(config, authorization.installation)
            await retain_pending_key()
            path = await transport.stage_native_exec(image, authorization, editor_archive=runtime)
        for mode in ("read", "edit"):
            probe = await transport.native_command(authorization, ["editor", "preflight", mode], timeout_s=30)
            if probe.exit_code != 0 or probe.stdout_truncated or probe.stdout.strip() != '{"sandbox":"ready"}':
                raise await _native_preflight_error(probe, mode)
        # The verified candidate can stop editors in its own connection scope
        # even if the old executable or its HTTP broker is already gone.
        await transport.activate_native_exec(authorization, stop_editors=True)
        await invalidate_sessions_for_runtime_upgrade(reference)
        await activate_exec_authorization(config, authorization.installation)
        await get_db().commit()

        # Retire prior releases only after the new key and its target have been verified and published.
        await lock_runtime_upgrade(reference, require_idle=False)
        pruned = await transport.native_command(authorization, ["prune"], timeout_s=90)
        if pruned.exit_code != 0:
            raise EditorDeploymentError("upgrade", "release_cleanup", [{
                "exit_code": pruned.exit_code, "stdout": pruned.stdout, "stderr": pruned.stderr,
            }])
        if not await shared_legacy_helper(config):
            await transport.uninstall_legacy_exec(helper_payload(), installed_only=True, force=True)
    except EditorDeploymentError as exc:
        if exc.reason == "native_namespaces" and not require_active:
            record_update_failure(exc, connection_id=connection_id, details=exc.diagnostic)
        raise
    except LegacyExecCleanupError as exc:
        raise EditorDeploymentError("upgrade", exc.reason, [{
            "message": str(exc), "exit_code": exc.result.exit_code, "status": exc.result.status,
            "stdout": exc.result.stdout, "stderr": exc.result.stderr,
        }]) from exc
    except NativeExecPreparationError as exc:
        reason = "native_installation"
        message = None
        if isinstance(exc, NativeExecActivationError) and not exc.result.stderr_truncated:
            detail = exc.result.stderr.strip()
            if detail == "A managed editor did not stop after its lease was revoked":
                reason = "editor_shutdown"
                message = t("console.errors.editor_shutdown", await current_language())
            elif detail in {
                "Another Console editor operation is still running",
                "A legacy Console operation is still running or awaiting recovery",
            }:
                reason = "native_busy"
        error = EditorDeploymentError("upgrade" if isinstance(exc, NativeExecActivationError) else "installation", reason, [{
            "message": str(exc), "exit_code": exc.result.exit_code, "status": exc.result.status,
            "stdout": exc.result.stdout, "stderr": exc.result.stderr,
        }], message=message)
        if not require_active:
            record_update_failure(error, connection_id=connection_id, details=error.diagnostic)
        raise error from exc
    finally:
        await transport.close()
    active = SshExecutionTransport(await resolver(connection_id))
    try:
        status = await active.status()
        if not status.operation_recovery_available:
            raise EditorDeploymentError("installation", "native_installation")
    finally:
        await active.close()
    return ConsoleHelperInstallResult(connection_id=connection_id, path=path, version=NATIVE_HELPER_VERSION, status=status)


async def setup_helper_editor(connection_id: int, installed_helper: str) -> None:
    config = await resolve_connection(connection_id)
    await _deploy(connection_id, upgrade=False, reinstall=bool(config.code_runtime_port or config.code_runtime_token),
                  config=config, installed_helper=installed_helper)


async def deploy_connection_code_editor(connection_id: int, upgrade: bool = False) -> ConsoleEditorInstallResult:
    result = await _deploy(connection_id, upgrade=upgrade)
    assert result is not None
    return result


async def _deploy(connection_id: int, *, upgrade: bool, update_only: bool = False, reinstall: bool = False,
                  config: SshConnectionConfig | None = None, installed_helper: str | None = None,
                  transport: SshExecutionTransport | None = None) -> ConsoleEditorInstallResult | None:
    if config is None:
        config = await (resolve_active_connection(connection_id) if update_only else resolve_connection(connection_id))
    if config.host == "ssh-executor":
        raise ValueError("The embedded Console editor is deployed with Galaris")
    preserve_access = update_only or reinstall
    if preserve_access and (config.code_runtime_port is None or config.code_runtime_token is None):
        raise ValueError("This operation requires configured editor access")
    previous = CodeConnection(connection_id=connection_id, fingerprint=connection_generation(config))
    original_config = config
    async def original_target(path: str) -> WorkspaceTarget:
        return WorkspaceTarget.model_validate((await discover_repository(original_config, path)).model_dump())
    verified = {} if preserve_access else await prepare_runtime_configuration(previous, original_target)
    await get_db().commit()
    owns_transport = transport is None
    transport = transport or SshExecutionTransport(config)
    try:
        status = await transport.status()
        if not (status.reachable and status.authenticated and status.host_key_verified
                and status.home_writable and status.sftp_available):
            raise ValueError("Test the SSH Console successfully before deploying its editor")
        connection = await transport.connection()
        sftp = await connection.start_sftp_client()
        try:
            home = str(await sftp.realpath(await transport.home())).rstrip("/")
            if reinstall:
                try:
                    retained_token = await _deployment_credential(sftp, home)
                except asyncssh.SFTPNoSuchFile:
                    raise EditorDeploymentError("installation", "credential_missing") from None
                if SecretStr(retained_token) != config.code_runtime_token:
                    raise ValueError("The retained editor credential does not match the saved Console access")
            if update_only:
                try:
                    await sftp.lstat(home + "/.galaris/code-editor/native.json")
                except asyncssh.SFTPNoSuchFile:
                    # Preserve manually managed and legacy runtimes until an explicit native deployment.
                    return None
            helper = installed_helper
            if helper is None:
                helper = await transport.install_helper(helper_payload(await transport.editor_architecture()), expected_version=HELPER_VERSION)
            command = shlex.quote(helper) + " editor install"
            if upgrade:
                checked = await transport.exec(command + " --check --require-existing", timeout_s=30)
                if checked.exit_code != 0 or checked.stdout_truncated:
                    raise _deployment_error(checked, "inspection")
                check = DeploymentCheck.model_validate_json(checked.stdout)
                if not check.managed:
                    if update_only:
                        return None
                    raise ValueError("This editor is administered manually")
                if check.port is None:
                    raise ValueError("Invalid managed editor port")
                if update_only and check.port != config.code_runtime_port:
                    raise ValueError("The managed editor does not match its configured port")
                if update_only and SecretStr(await _deployment_credential(sftp, home)) != config.code_runtime_token:
                    raise ValueError("The managed editor does not match its configured credential")
                if check.update_required:
                    await lock_runtime_upgrade(previous)
            result = await transport.exec(command + (" --upgrade" if upgrade else "")
                + (" --require-existing" if update_only else "")
                + (f" --restore-port {config.code_runtime_port}" if reinstall else ""), timeout_s=960)
            if result.exit_code != 0 or result.stdout_truncated:
                raise _deployment_error(result, "upgrade" if upgrade else "installation")
            try:
                receipt = DeploymentReceipt.model_validate_json(result.stdout)
            except ValidationError:
                raise RuntimeError("Invalid editor deployment receipt") from None
            token = await _deployment_credential(sftp, home)
        finally:
            sftp.exit()
        candidate = config.model_copy(update={"code_runtime_port": receipt.port, "code_runtime_token": SecretStr(token)})
        if preserve_access and candidate != config:
            raise ValueError("The editor does not match its saved port or credential")
        async with code_runtime_tunnel(candidate) as endpoint:
            async with httpx.AsyncClient(timeout=10, trust_env=False) as client:
                response = await client.get(endpoint + "/health", headers={"Authorization": "Bearer " + token})
                if response.status_code != 200 or response.json() != {"ready": True, "protocol": 1, "version": receipt.version}:
                    raise ValueError("The editor was installed but SSH forwarding verification failed")
        # Coordinate with session creation before publishing a new runtime.
        await get_db().execute(text("SELECT pg_advisory_xact_lock(:key)"), {
            "key": RUNTIME_CONFIGURATION_LOCK_OFFSET + connection_id,
        })
        if preserve_access:
            current_config = await (resolve_active_connection(connection_id) if update_only else resolve_connection(connection_id))
            if current_config != config:
                raise ValueError("Console configuration changed during the editor operation")
        else:
            await configure_editor_runtime(config, receipt.port, token)
        current = CodeConnection(connection_id=connection_id, fingerprint=connection_generation(candidate))
        if current.fingerprint != previous.fingerprint:
            async def configured_target(path: str) -> WorkspaceTarget:
                return WorkspaceTarget.model_validate((await discover_repository(candidate, path)).model_dump())
            await finish_runtime_configuration(current, verified, configured_target)
        await get_db().commit()
        return ConsoleEditorInstallResult(connection_id=connection_id, port=receipt.port, version=receipt.version,
            ready=True, already_installed=receipt.already_installed)
    except httpx.HTTPError:
        raise RuntimeError("Editor verification transport unavailable") from None
    finally:
        if owns_transport:
            await transport.close()
