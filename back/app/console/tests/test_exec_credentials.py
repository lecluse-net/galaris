import asyncio
from base64 import urlsafe_b64decode
from datetime import timedelta
from hashlib import sha256
import json
from pathlib import Path
import stat
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock
from uuid import UUID, uuid4

import asyncssh
from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey
from pydantic import SecretStr
import pytest
from sqlalchemy import select

from app.agent import Agent, Title
from app.connection import Connection
from app.console.contracts import ConsoleResult, SshConnectionConfig
from app.console.exec_credentials import (
    ExecAuthorization,
    activate_exec_authorization,
    active_exec_authorization,
    stage_exec_authorization,
)
from app.console import helper_service
from app.console.models import ConsoleExecCredential
from app.console.ssh_client import NativeExecBundleMismatch, NativeExecPreparationError, SshExecutionTransport
from app.services import ServiceModel
from core.util import decrypt_value, encrypt_value


def _decoded(value: str) -> bytes:
    return urlsafe_b64decode(value + "=" * (-len(value) % 4))


@pytest.mark.asyncio
@pytest.mark.parametrize(("failed_mode", "remote_error", "step", "expected"), [
    ("read", "Mapping the SSH account's uid: Operation not permitted (os error 1)", "user_mapping", "l’UID ou le GID"),
    ("edit", "Creating the Landlock scope required for editor network access: Invalid argument (os error 22)",
     "landlock_unavailable", "ABI de niveau 6"),
    ("edit", "Creating the Landlock scope required for editor network access: Not supported (os error 95)",
     "landlock_disabled", "l’ancien binaire exige Landlock"),
])
async def test_normal_installation_retries_failed_preflight_then_rotates_and_purges(
    db, tmp_path, monkeypatch, failed_mode, remote_error, step, expected,
):
    from app.code.models import CodeSession, CodeWorkspace
    from app.code.service import now
    from app.console.contracts import ConsoleStatus
    from app.console.repository import connection_generation
    from bridge.code_server import deployment, native
    from core.user import UserModel

    title = Title(label="Synthetic deployment operator", gender="X")
    tool = ServiceModel(code=f"test_install_{uuid4().hex}", label="Synthetic Console")
    user = UserModel(email=f"installer-{uuid4().hex}@example.test", hashed_password="synthetic")
    db.add_all([title, tool, user])
    await db.flush()
    agent = Agent(
        title_id=title.id, code=f"installer-{uuid4().hex}",
        first_name="Synthetic", last_name="Installer", agent_driver="internal",
    )
    db.add(agent)
    await db.flush()
    connection = Connection(agent_id=agent.id, service_id=tool.id)
    db.add(connection)
    await db.flush()
    connection_id = connection.id
    base = SshConnectionConfig(
        connection_id=connection_id, host="console.example.test", username="existing-account",
        private_key=SecretStr("synthetic"), known_host_key="synthetic-host-key",
    )
    previous = await stage_exec_authorization(base)
    await activate_exec_authorization(base, previous.installation)
    workspace = CodeWorkspace(connection_id=connection_id, agent_id=agent.id, owner_user_id=user.id,
        label="project", root="/home/existing-account/project", home="/home/existing-account",
        git_paths=["/home/existing-account/project/.git"], generation="a" * 64,
        connection_fingerprint=connection_generation(base))
    db.add(workspace)
    await db.flush()
    state = "opening" if failed_mode == "read" else "ready"
    session = CodeSession(workspace_id=workspace.id, user_id=user.id, session_family="synthetic-browser",
        auth_version=user.auth_version, mode="edit", state=state, expires_at=now() + timedelta(minutes=10),
        cookie_digest="a" * 64 if state == "ready" else None, ticket_digest="b" * 64 if state == "opening" else None)
    db.add(session)
    await db.commit()
    session_id = session.id
    (tmp_path / "amd64").write_bytes(b"synthetic binary at the remote boundary")
    (tmp_path / "amd64.tar.gz").write_bytes(b"synthetic runtime at the remote boundary")

    async def resolve(_identifier):
        authorization = await active_exec_authorization(base)
        assert authorization is not None
        return base.model_copy(update={
            "exec_installation": authorization.installation,
            "exec_signing_key": authorization.encrypted_signing_key,
        })

    attempts = []
    events = []
    staged_images = {}
    fail_preflight = True
    sensitive_fragment = "synthetic-token-from-shell-00000000001"
    stderr = f"{remote_error}\nAuthorization: Bearer {sensitive_fragment}\n"

    class RemoteConsole:
        def __init__(self, config):
            assert config.username == "existing-account"

        async def editor_architecture(self):
            return "amd64"

        async def stage_native_exec(self, binary, authorization, *, editor_archive):
            assert binary.startswith(b"synthetic")
            assert editor_archive.is_file()
            events.append("stage")
            if staged_images.setdefault(authorization.installation, binary) != binary:
                raise NativeExecBundleMismatch("synthetic binary was rebuilt after preflight failed")
            attempts.append(authorization)
            return f"/home/existing-account/.galaris/exec/{authorization.installation}/galaris-exec"

        async def native_command(self, authorization, arguments, *, timeout_s):
            events.append("/".join(arguments))
            if arguments == ["prune"]:
                assert await active_exec_authorization(base) == authorization
                return ConsoleResult(status="completed", exit_code=0, stdout='{"removed":1}')
            assert await active_exec_authorization(base) != authorization
            if arguments == ["status"]:
                return ConsoleResult(status="failed", exit_code=1, stderr="The galaris-exec installation is not active")
            if fail_preflight and arguments[-1] == failed_mode:
                return ConsoleResult(status="failed", exit_code=1, stderr=stderr)
            return ConsoleResult(status="completed", exit_code=0, stdout='{"sandbox":"ready"}')

        async def activate_native_exec(self, authorization, *, stop_editors):
            assert stop_editors
            assert await active_exec_authorization(base) != authorization
            assert (await db.get(CodeSession, session_id)).state == state
            events.append("activate")

        async def uninstall_legacy_exec(self, payload, *, installed_only, force):
            assert installed_only and force
            events.append("retire legacy")

        async def uninstall_native_exec(self, authorization):
            assert await active_exec_authorization(base) == authorization
            events.append("uninstall")

        async def status(self):
            return ConsoleStatus(reachable=True, authenticated=True, host_key_verified=True,
                                 galaris_exec_available=True, operation_recovery_available=True)

        async def close(self):
            pass

    # Stale session records must not make an upgrade depend on the old broker.
    close_editor = AsyncMock(side_effect=RuntimeError("code_editor_external_unreachable"))

    monkeypatch.setattr(helper_service, "resolve_connection", resolve)
    monkeypatch.setattr(helper_service, "_native_installer", deployment.install_native_console)
    monkeypatch.setattr(deployment, "resolve_connection", resolve)
    monkeypatch.setattr(deployment, "resolve_active_connection", resolve)
    monkeypatch.setattr(native, "request", close_editor)
    monkeypatch.setattr(deployment, "_NATIVE_HELPER_DIR", tmp_path)
    monkeypatch.setattr(deployment, "_EDITOR_RUNTIME_DIR", tmp_path)
    monkeypatch.setattr(deployment, "current_language", AsyncMock(return_value="fr"))
    diagnostic_root = tmp_path / "diagnostics"
    monkeypatch.setattr("core.update_diagnostics.DIAGNOSTIC_ROOT", diagnostic_root)
    monkeypatch.setattr(deployment, "SshExecutionTransport", RemoteConsole)
    monkeypatch.setattr(deployment, "helper_payload", lambda: b"synthetic legacy cleanup")
    monkeypatch.setattr(deployment, "shared_legacy_helper", AsyncMock(return_value=False))
    with pytest.raises(deployment.EditorDeploymentError, match="native_namespaces") as failure:
        await helper_service.install_connection_helper(connection_id)
    mode_label = "lecture seule" if failed_mode == "read" else "édition"
    assert mode_label in str(failure.value) and expected in str(failure.value)
    assert remote_error not in str(failure.value) and sensitive_fragment not in str(failure.value)
    report, = diagnostic_root.glob("update-*.json")
    raw_diagnostic = report.read_text()
    detail, = json.loads(raw_diagnostic)["details"]
    assert detail["command"] == ["editor", "preflight", failed_mode]
    assert detail["step"] == step
    assert detail["exit_code"] == 1 and remote_error in detail["stderr"]
    assert sensitive_fragment not in raw_diagnostic
    await db.rollback()
    assert events == ["stage", "editor/preflight/read"] + (["editor/preflight/edit"] if failed_mode == "edit" else [])
    assert await active_exec_authorization(base) == previous
    assert (await db.get(CodeSession, session_id)).state == state
    await db.rollback()
    events.clear()
    fail_preflight = False
    updated_bundle = step == "landlock_disabled"
    if updated_bundle:
        (tmp_path / "amd64").write_bytes(b"synthetic rebuilt binary at the remote boundary")
    if updated_bundle:
        result = await deployment.update_connection_code_editor(connection_id)
        assert result is not None and result.version == "3" and result.ready
    else:
        result = await helper_service.install_connection_helper(connection_id)
        assert result.version == "3" and result.status.operation_recovery_available
    assert (attempts[0] != attempts[1]) is updated_bundle
    assert attempts[1].public_identity()[-32:] != previous.public_identity()[-32:]
    assert await active_exec_authorization(base) == attempts[1]
    retries = ["stage", "status"] if updated_bundle else []
    assert events == [*retries, "stage", "editor/preflight/read", "editor/preflight/edit", "activate", "prune", "retire legacy"]
    close_editor.assert_not_awaited()
    retained = await db.get(CodeSession, session_id)
    assert retained.state == "closed" and retained.cookie_digest is None and retained.ticket_digest is None
    monkeypatch.setattr(helper_service, "SshExecutionTransport", RemoteConsole)
    await helper_service.uninstall_connection_helper(connection_id)
    await db.rollback()
    assert await active_exec_authorization(base) is None
    assert events[-1] == "uninstall"


@pytest.mark.asyncio
async def test_credentials_rotate_only_after_the_matching_installation_is_verified(db):
    title = Title(label="Synthetic SSH agent", gender="X")
    tool = ServiceModel(code=f"test_console_{uuid4().hex}", label="Synthetic Console")
    db.add_all([title, tool])
    await db.flush()
    agent = Agent(
        title_id=title.id, code=f"synthetic-console-{uuid4().hex}",
        first_name="Synthetic", last_name="Console", agent_driver="internal",
    )
    db.add(agent)
    await db.flush()
    connection = Connection(agent_id=agent.id, service_id=tool.id)
    db.add(connection)
    await db.flush()
    config = SshConnectionConfig(
        connection_id=connection.id, host="console.example.test", username="synthetic",
        private_key=SecretStr("synthetic"), known_host_key="synthetic-host-key",
    )

    original = await stage_exec_authorization(config)
    assert await active_exec_authorization(config) is None
    await activate_exec_authorization(config, original.installation)
    pending = await stage_exec_authorization(config)
    assert original.public_identity()[-32:] != pending.public_identity()[-32:]
    assert await active_exec_authorization(config) == original
    with pytest.raises(ValueError, match="already pending"):
        await stage_exec_authorization(config)
    with pytest.raises(ValueError, match="no longer matches"):
        await activate_exec_authorization(config, uuid4())
    with pytest.raises(ValueError, match="no longer matches"):
        await activate_exec_authorization(config.model_copy(update={"username": "different"}), pending.installation)
    assert await active_exec_authorization(config) == original

    await activate_exec_authorization(config, pending.installation)
    await activate_exec_authorization(config, pending.installation)
    active = await active_exec_authorization(config)
    assert active == pending
    persisted = (await db.scalars(select(ConsoleExecCredential).where(
        ConsoleExecCredential.connection_id == connection.id,
    ))).one()
    assert persisted.id == pending.installation
    assert len(bytes.fromhex(decrypt_value(persisted.encrypted_signing_key))) == 32

    challenge = "A" * 43
    encoded = active.sign_command(challenge, ["prove"]).get_secret_value()
    signed, signature = encoded.rsplit(".", 1)
    active_public_key = Ed25519PublicKey.from_public_bytes(active.public_identity()[-32:])
    active_public_key.verify(_decoded(signature), signed.encode())
    assert json.loads(_decoded(signed.split(".")[1]))["jti"] == challenge
    with pytest.raises(InvalidSignature):
        retired_public_key = Ed25519PublicKey.from_public_bytes(original.public_identity()[-32:])
        retired_public_key.verify(_decoded(signature), signed.encode())


@pytest.mark.asyncio
@pytest.mark.parametrize("valid_challenge", [True, False])
@pytest.mark.parametrize("editor_channel", [True, False])
async def test_ssh_sends_a_token_only_after_a_valid_challenge(monkeypatch, valid_challenge, editor_channel):
    config = SshConnectionConfig(
        connection_id=42, host="console.example.test", username="synthetic",
        private_key=SecretStr("synthetic"), known_host_key="synthetic-host-key",
    )
    seed = Ed25519PrivateKey.generate().private_bytes_raw()
    authorization = ExecAuthorization(uuid4(), config.recovery_scope, SecretStr(encrypt_value(seed.hex())))
    transport = SshExecutionTransport(config)
    challenge = "A" * 43 if valid_challenge else ";" * 43
    stdout = asyncio.StreamReader()
    stdout.feed_data((challenge + "\n").encode())
    stdout.feed_data(b"OK\neditor-data" if editor_channel else json.dumps(
        {"installation": str(authorization.installation)}
    ).encode())
    stdout.feed_eof()
    stderr = asyncio.StreamReader()
    stderr.feed_eof()
    stdin = SimpleNamespace(write=Mock(), write_eof=Mock())
    process = SimpleNamespace(stdout=stdout, stderr=stderr, stdin=stdin,
                              exit_status=0, wait_closed=AsyncMock(), close=Mock())
    connection = SimpleNamespace(is_closed=lambda: False, close=Mock(), wait_closed=AsyncMock(),
                                 create_process=AsyncMock(return_value=process))
    session = uuid4()
    monkeypatch.setattr(transport, "_new_connection", AsyncMock(return_value=connection))
    monkeypatch.setattr(transport, "resolve_path", AsyncMock(return_value=("/home/synthetic", ".")))

    async def open_channel():
        if editor_channel:
            async with transport.open_authenticated_editor(authorization, session=session) as (output, writer):
                assert await output.read() == b"editor-data"
                assert writer is stdin
                stdin.write_eof.assert_not_called()
        else:
            await transport.verify_exec_installation("/home/synthetic/.galaris/galaris-exec", authorization)

    try:
        if valid_challenge:
            await open_channel()
            stdin.write.assert_called_once()
            signed, signature = stdin.write.call_args.args[0].decode().strip().rsplit(".", 1)
            public_key = Ed25519PublicKey.from_public_bytes(authorization.public_identity()[-32:])
            public_key.verify(_decoded(signature), signed.encode())
            claims = json.loads(_decoded(signed.split(".")[1]))
            assert claims["jti"] == challenge
            assert claims["argv"] == (["editor", "proxy", str(session)] if editor_channel else ["prove"])
            command = connection.create_process.call_args.args[0]
            assert "prove" not in command
            if editor_channel:
                assert command == (
                    f"/home/synthetic/.galaris/exec/{authorization.connection_directory}"
                    f"/releases/{authorization.installation}/galaris-exec authorize"
                )
        else:
            with pytest.raises(RuntimeError, match="valid authorization challenge"):
                await open_channel()
            stdin.write.assert_not_called()
            process.close.assert_called_once()
    finally:
        await transport.close()


@pytest.mark.asyncio
async def test_stages_per_connection_over_sftp_and_keeps_old_release_if_proof_fails(tmp_path, monkeypatch):
    class SyntheticServer(asyncssh.SSHServer):
        def begin_auth(self, username):
            assert username == "synthetic"
            return False

    async def process(session):
        assert session.command == "printf '%s' \"$HOME\""
        session.stdout.write(str(tmp_path))
        session.exit(0)

    # The legacy installation may share the same home and use this ancestor.
    (tmp_path / ".galaris").mkdir(mode=0o755)
    key = asyncssh.generate_private_key("ssh-ed25519")
    server = await asyncssh.create_server(
        SyntheticServer, "127.0.0.1", 0, server_host_keys=[key],
        process_factory=process, sftp_factory=asyncssh.SFTPServer,
    )
    config = SshConnectionConfig(
        connection_id=42, host="127.0.0.1", port=server.get_port(),
        username="synthetic", private_key=SecretStr(key.export_private_key().decode()),
        known_host_key=key.export_public_key().decode().strip(),
    )
    def candidate(scope):
        key = Ed25519PrivateKey.generate()
        return ExecAuthorization(uuid4(), scope, SecretStr(encrypt_value(key.private_bytes_raw().hex())))

    transport = SshExecutionTransport(config)
    other = SshExecutionTransport(config.model_copy(update={"connection_id": 43}))
    binary = b"\x7fELF synthetic test payload"
    first = candidate(config.recovery_scope)
    next_release = candidate(config.recovery_scope)
    other_release = candidate(other.config.recovery_scope)
    bundled = candidate(config.recovery_scope)
    archive = tmp_path / "synthetic-vscode.tar.gz"
    archive_contents = b"synthetic VS Code archive"
    archive.write_bytes(archive_contents)
    archive_footer = len(archive_contents).to_bytes(8, "big") + b"GALXVS01"

    async def verify(path, authorization):
        staged = Path(path)
        payload = binary + (archive_contents + archive_footer if authorization == bundled else b"")
        assert staged.read_bytes() == payload + authorization.public_identity()
        assert stat.S_IMODE(staged.stat().st_mode) == 0o700
        if authorization == next_release:
            raise RuntimeError("synthetic proof failure")

    monkeypatch.setattr(transport, "verify_exec_installation", verify)
    monkeypatch.setattr(other, "verify_exec_installation", verify)
    preparation = ConsoleResult(status="failed", exit_code=1, stderr="synthetic archive extraction failure")

    async def prepare(command, _cwd, _timeout, *, stdin, respond_to_challenge):
        assert command.endswith("/galaris-exec authorize")
        assert stdin is None
        token = respond_to_challenge("A" * 43).decode().strip()
        signed, signature = token.rsplit(".", 1)
        key = Ed25519PublicKey.from_public_bytes(bundled.public_identity()[-32:])
        key.verify(_decoded(signature), signed.encode())
        claims = json.loads(_decoded(signed.split(".")[1]))
        assert claims["argv"] == ["editor", "prepare"]
        assert _decoded(claims["stdin"]) == sha256(archive_contents).digest()
        return preparation

    monkeypatch.setattr(transport, "_exec", prepare)
    try:
        original = Path(await transport.stage_native_exec(binary, first))
        assert original.name == "galaris-exec"
        assert original.parent.name == str(first.installation)
        assert await transport.stage_native_exec(binary, first) == str(original)

        with pytest.raises(RuntimeError, match="synthetic proof failure"):
            await transport.stage_native_exec(binary, next_release)
        assert not list((original.parent.parent / str(next_release.installation)).iterdir())
        assert original.read_bytes() == binary + first.public_identity()

        other_file = Path(await other.stage_native_exec(binary, other_release))
        assert other_file.parents[2] != original.parents[2]
        with pytest.raises(ValueError, match="does not match the Console connection"):
            await other.stage_native_exec(binary, first)

        with pytest.raises(NativeExecPreparationError, match="VS Code could not be prepared") as failure:
            await transport.stage_native_exec(binary, bundled, editor_archive=archive)
        assert failure.value.result.stderr == "synthetic archive extraction failure"
        assert original.read_bytes() == binary + first.public_identity()
        preparation = ConsoleResult(status="completed", exit_code=0, stdout='{"editor":"prepared"}')
        bundled_path = await transport.stage_native_exec(binary, bundled, editor_archive=archive)
        assert await transport.stage_native_exec(binary, bundled, editor_archive=archive) == bundled_path
        assert Path(bundled_path).read_bytes() == binary + archive_contents + archive_footer + bundled.public_identity()

        original.write_bytes(b"X" * original.stat().st_size)
        with pytest.raises(ValueError, match="does not match the selected release"):
            await transport.stage_native_exec(binary, first)

        blocked_directory = original.parent.parent / str(uuid4())
        blocked_directory.symlink_to(other_file.parent, target_is_directory=True)
        with pytest.raises(ValueError, match="directory must be private"):
            await transport.stage_native_exec(
                binary, ExecAuthorization(
                    UUID(blocked_directory.name), first.connection_scope, first.encrypted_signing_key,
                )
            )
    finally:
        await transport.close()
        await other.close()
        server.close()
        await server.wait_closed()
