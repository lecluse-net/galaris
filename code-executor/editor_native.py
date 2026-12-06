"""Manage the per-account Linux editor through the galaris-exec entry point."""

import argparse
import errno
import fcntl
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request
from zipfile import ZipFile

from editor_support import credential, diagnostic_text


SERVICE = "galaris-exec.service"
SYSTEM_PYTHON = "/usr/bin/python3"


class EditorFailure(RuntimeError):
    def __init__(self, reason: str, diagnostic: dict | None = None):
        super().__init__(reason)
        self.reason = reason
        self.diagnostic = diagnostic


def command(arguments: list[str], reason: str, *, check: bool = True) -> subprocess.CompletedProcess:
    try:
        result = subprocess.run(arguments, text=True, capture_output=True, timeout=15, check=False)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise EditorFailure(reason, {"command": " ".join(arguments), "error": diagnostic_text(str(error))}) from error
    if check and result.returncode:
        raise EditorFailure(reason, {"command": " ".join(arguments), "exit_code": result.returncode,
                                    "stdout": diagnostic_text(result.stdout), "stderr": diagnostic_text(result.stderr)})
    return result


def systemctl(*arguments: str, check: bool = True) -> subprocess.CompletedProcess:
    return command(["systemctl", "--user", *arguments], "systemd_user", check=check)


def preflight(executable: Path) -> None:
    command([SYSTEM_PYTHON, "-I", "-S", "-c",
             "import sys; sys.path.insert(0, sys.argv[1]); import runtime",
             str(executable)], "editor_python_bundle")
    linger = command(["loginctl", "show-user", str(os.getuid()), "-p", "Linger", "--value"], "systemd_user")
    if linger.stdout.strip() != "yes":
        raise EditorFailure("systemd_linger")
    help_text = command(["bwrap", "--help"], "user_namespaces").stdout
    if "--bind-fd" not in help_text or "--ro-bind-fd" not in help_text:
        raise EditorFailure("bubblewrap_version")
    command(["bwrap", "--unshare-user", "--unshare-pid", "--unshare-net", "--ro-bind", "/usr", "/usr",
             "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64", "--proc", "/proc",
             "--", "/usr/bin/true"], "user_namespaces")


def private_directory(path: Path) -> None:
    if path.resolve() != path:
        raise EditorFailure("deployment_path")
    path.mkdir(mode=0o700, parents=True, exist_ok=True)


def write_atomic(path: Path, data: bytes, mode: int = 0o600) -> None:
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".install-", delete=False) as handle:
        temporary = Path(handle.name)
        try:
            handle.write(data)
            handle.flush()
            os.fchmod(handle.fileno(), mode)
            os.fsync(handle.fileno())
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)


def local_request(port: int, token: str, path: str) -> dict:
    request = urllib.request.Request(f"http://127.0.0.1:{port}{path}", headers={"Authorization": "Bearer " + token})
    with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=3) as response:
        return json.loads(response.read(4096))


def available(port: int, token: str, version: str) -> bool:
    try:
        return local_request(port, token, "/health") == {"ready": True, "protocol": 1, "version": version}
    except (OSError, ValueError):
        return False


def editor_credential(root: Path, *, existing: bool = True) -> str:
    try:
        return credential(root, existing=existing)
    except FileNotFoundError as error:
        raise EditorFailure("credential_missing") from error


def saved_installation(root: Path, name: str = "native.json") -> dict | None:
    path = root / name
    if not path.exists():
        return None
    if path.is_symlink():
        raise EditorFailure("deployment_path")
    value = json.loads(path.read_text())
    if (not re.fullmatch(r"[a-f0-9]{64}", value["revision"]) or not 1 <= value["port"] <= 65535
            or not re.fullmatch(r"\d+\.\d+\.\d+", value["version"])):
        raise EditorFailure("deployment_path")
    return value


def prune_releases(root: Path, *, keep: str | None) -> None:
    """Keep retained editor profiles and remove only owned deployment release directories."""
    releases = root / "releases"
    if not releases.exists() and not releases.is_symlink():
        return
    if releases.is_symlink() or not releases.is_dir() or releases.stat().st_uid != os.getuid():
        raise EditorFailure("deployment_path")
    for candidate in releases.iterdir():
        if candidate.name == keep or not re.fullmatch(r"[a-f0-9]{64}", candidate.name):
            continue
        if candidate.is_symlink() or not candidate.is_dir() or candidate.stat().st_uid != os.getuid():
            raise EditorFailure("deployment_path")
        try:
            shutil.rmtree(candidate)
        except OSError as error:
            raise EditorFailure("release_cleanup", {"error": diagnostic_text(str(error))}) from error


def prune_legacy_docker(root: Path, *, allow_running: bool = False) -> bool:
    bundles = [path for path in root.iterdir() if re.fullmatch(r"bundle-[a-f0-9]{64}", path.name)]
    if not bundles:
        return False
    for path in bundles:
        if path.is_symlink() or not path.is_dir() or path.stat().st_uid != os.getuid():
            raise EditorFailure("deployment_path")
    docker = shutil.which("docker")
    if docker is not None:
        project = f"galaris-code-u{os.getuid()}"
        container = f"{project}-runtime"
        home_hash = hashlib.sha256(str(root.parents[1]).encode()).hexdigest()
        found = command([docker, "ps", "-aq", "--no-trunc", "--filter", f"name=^/{container}$"], "docker_access").stdout.split()
        if found:
            if len(found) != 1 or not re.fullmatch(r"[a-f0-9]{64}", found[0]):
                raise EditorFailure("deployment_path")
            identifier = found[0]
            inspections = json.loads(command([docker, "container", "inspect", identifier], "docker_command_failed").stdout)
            if len(inspections) != 1:
                raise EditorFailure("deployment_path")
            details = inspections[0]
            labels = details["Config"].get("Labels") or {}
            if (
                details.get("Id") != identifier or details.get("Name") != f"/{container}"
                or labels.get("galaris.code.home") != home_hash
                or labels.get("com.docker.compose.project") != project
            ):
                raise EditorFailure("home_mismatch")
            if details["State"]["Running"]:
                if not allow_running:
                    raise EditorFailure("legacy_editor_running")
                command([docker, "stop", identifier], "docker_command_failed")
            command([docker, "rm", identifier], "docker_command_failed")
        network = project + "_default"
        found = command([docker, "network", "ls", "-q", "--no-trunc", "--filter", f"name=^{network}$"], "docker_access").stdout.split()
        if found:
            if len(found) != 1 or not re.fullmatch(r"[a-f0-9]{64}", found[0]):
                raise EditorFailure("deployment_path")
            inspections = json.loads(command([docker, "network", "inspect", found[0]], "docker_command_failed").stdout)
            if len(inspections) != 1:
                raise EditorFailure("deployment_path")
            details = inspections[0]
            labels = details.get("Labels") or {}
            if (
                details.get("Id") != found[0] or details.get("Name") != network
                or labels.get("com.docker.compose.project") != project
                or labels.get("com.docker.compose.network") != "default"
                or details.get("Containers")
            ):
                raise EditorFailure("legacy_network_in_use")
            command([docker, "network", "rm", found[0]], "docker_command_failed")
    for path in bundles:
        try:
            shutil.rmtree(path)
        except OSError as error:
            raise EditorFailure("release_cleanup", {"error": diagnostic_text(str(error))}) from error
    return True


def release(root: Path, executable: Path, revision: str) -> Path:
    directory = root / "releases" / revision
    private_directory(directory)
    distribution = directory / "vscode"
    with ZipFile(executable) as bundle:
        if not distribution.exists():
            with tempfile.TemporaryDirectory(dir=directory, prefix=".vscode-") as temporary:
                staged = Path(temporary) / "vscode"
                staged.mkdir()
                with bundle.open("editor-runtime.tar.gz") as compressed, tarfile.open(fileobj=compressed, mode="r|gz") as archive:
                    archive.extractall(staged, filter="data")
                staged.rename(distribution)
        with tempfile.TemporaryDirectory(dir=directory, prefix=".helper-") as temporary:
            staged_helper = Path(temporary) / "galaris-exec"
            with ZipFile(staged_helper, "w") as helper:
                for entry in bundle.infolist():
                    if entry.filename != "editor-runtime.tar.gz":
                        helper.writestr(entry, bundle.read(entry))
            staged_helper.chmod(0o700)
            staged_helper.replace(directory / "galaris-exec")
    return distribution


def unit_contents(revision: str, port: int, version: str) -> bytes:
    return ("[Unit]\nDescription=Galaris code editor\n\n[Service]\nType=simple\n"
            f'ExecStart={SYSTEM_PYTHON} "%h/.galaris/code-editor/releases/{revision}/galaris-exec" '
            f"editor serve --port={port} --version={version}\n"
            "Restart=on-failure\nRestartSec=2s\nNoNewPrivileges=yes\nUmask=0077\n"
            "MemoryMax=8G\nTasksMax=2048\n\n[Install]\nWantedBy=default.target\n").encode()


def unit_path(root: Path) -> Path:
    return root.parents[1] / ".config/systemd/user" / SERVICE


def recover_installation(root: Path) -> None:
    pending = saved_installation(root, "native.pending.json")
    if pending is None:
        return
    unit = unit_path(root)
    if unit.is_symlink():
        raise EditorFailure("deployment_path")
    if unit.exists() and unit.read_bytes() == unit_contents(pending["revision"], pending["port"], pending["version"]):
        (root / "native.pending.json").replace(root / "native.json")
    else:
        (root / "native.pending.json").unlink()
    (root / "upgrade-in-progress").unlink(missing_ok=True)


def deploy(root: Path, args: argparse.Namespace) -> dict:
    if not args.check:
        recover_installation(root)
    saved = saved_installation(root)
    if args.check and saved is None:
        return {"managed": False, "update_required": False, "port": None}
    if args.require_existing and saved is None:
        raise EditorFailure("editor_missing")
    if args.restore_port is not None and not 1 <= args.restore_port <= 65535:
        raise EditorFailure("port_binding")
    if saved and args.restore_port is not None and saved["port"] != args.restore_port:
        raise EditorFailure("port_binding")
    executable = Path(sys.argv[0]).resolve()
    with executable.open("rb") as payload:
        revision = hashlib.file_digest(payload, "sha256").hexdigest()
    with ZipFile(executable) as archive:
        version = archive.read("editor-version").decode("ascii")
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise EditorFailure("editor_bundle")
    token = editor_credential(root, existing=bool(saved or args.restore_port is not None))
    ready = bool(saved and available(saved["port"], token, saved["version"]))
    current = bool(saved and saved["revision"] == revision and saved["version"] == version)
    if args.check:
        return {"managed": True, "update_required": not (ready and current), "port": saved["port"]}
    if ready and current:
        prune_releases(root, keep=revision)
        prune_legacy_docker(root)
        (root / "uninstalled").unlink(missing_ok=True)
        return {"port": saved["port"], "version": version, "already_installed": True}
    if saved and ready and not args.upgrade and args.restore_port is None:
        raise EditorFailure("upgrade_required")
    preflight(executable)
    port = saved["port"] if saved else args.restore_port
    if not ready:
        try:
            with socket.socket() as listener:
                listener.bind(("127.0.0.1", port or 0))
                port = listener.getsockname()[1]
        except OSError as error:
            reason = "port_in_use" if error.errno == errno.EADDRINUSE else "port_binding"
            raise EditorFailure(reason, {"error": diagnostic_text(str(error))}) from error

    unit = unit_path(root)
    private_directory(unit.parent)
    if unit.is_symlink():
        raise EditorFailure("deployment_path")
    previous_unit = unit.read_bytes() if unit.exists() else None
    if previous_unit is not None and (saved is None or previous_unit != unit_contents(saved["revision"], saved["port"], saved["version"])):
        raise EditorFailure("deployment_path")

    distribution = release(root, executable, revision)
    started_version = command([str(distribution / "bin/code-server"), "--config", "/dev/null", "--version"], "editor_bundle").stdout.strip()
    if started_version.split(maxsplit=1)[:1] != [version]:
        raise EditorFailure("editor_bundle")
    marker = root / "upgrade-in-progress"
    pending = root / "native.pending.json"
    write_atomic(pending, json.dumps({"revision": revision, "port": port, "version": version}).encode())
    changed = False
    try:
        write_atomic(marker, b"")
        if ready:
            try:
                sessions = local_request(port, token, "/deployment-status")["sessions"]
            except (OSError, ValueError, KeyError) as error:
                raise EditorFailure("health_verification") from error
            if sessions != 0:
                raise EditorFailure("sessions_active")
        changed = True
        write_atomic(unit, unit_contents(revision, port, version))
        systemctl("daemon-reload")
        systemctl("enable", SERVICE)
        systemctl("restart", SERVICE)
        for _attempt in range(30):
            if available(port, token, version):
                pending.replace(root / "native.json")
                break
            time.sleep(1)
        else:
            raise EditorFailure("health_timeout")
    except Exception as error:
        if changed:
            try:
                if previous_unit is None:
                    systemctl("disable", "--now", SERVICE)
                    unit.unlink(missing_ok=True)
                    systemctl("daemon-reload")
                else:
                    write_atomic(unit, previous_unit)
                    systemctl("daemon-reload")
                    systemctl("restart", SERVICE)
            except EditorFailure as cleanup:
                raise error from cleanup
        pending.unlink(missing_ok=True)
        raise
    finally:
        marker.unlink(missing_ok=True)
    prune_releases(root, keep=revision)
    prune_legacy_docker(root)
    (root / "uninstalled").unlink(missing_ok=True)
    return {"port": port, "version": version, "already_installed": False}


def uninstall(root: Path, expected_credential: str, *, force: bool = False) -> dict:
    unit = unit_path(root)
    if unit.resolve() != unit or unit.is_symlink():
        raise EditorFailure("deployment_path")
    saved = saved_installation(root)
    pending = saved_installation(root, "native.pending.json")
    records = [record for record in (saved, pending) if record is not None]
    releases = root / "releases"
    if releases.is_symlink():
        raise EditorFailure("deployment_path")
    remaining = releases.is_dir() and any(
        re.fullmatch(r"[a-f0-9]{64}", candidate.name) for candidate in releases.iterdir()
    )
    legacy = any(re.fullmatch(r"bundle-[a-f0-9]{64}", path.name) for path in root.iterdir())
    receipt = root / "uninstalled"
    if receipt.is_symlink():
        raise EditorFailure("deployment_path")
    digest = hashlib.sha256(expected_credential.encode()).hexdigest().encode()
    if not records and not unit.exists() and not remaining and not legacy:
        return {"removed": bool(expected_credential and receipt.is_file() and hmac.compare_digest(receipt.read_bytes(), digest))}
    if not expected_credential or not hmac.compare_digest(editor_credential(root), expected_credential):
        raise EditorFailure("credential_invalid")
    if unit.exists() and unit.read_bytes() not in {
        unit_contents(record["revision"], record["port"], record["version"]) for record in records
    }:
        raise EditorFailure("deployment_path")
    marker = root / "upgrade-in-progress"
    write_atomic(marker, b"")
    try:
        # A verified systemd unit can be stopped even if its broker no longer
        # responds. With no unit, an answering broker is still unmanaged.
        if not (force and unit.exists()):
            for record in records:
                if available(record["port"], expected_credential, record["version"]):
                    if not unit.exists():
                        raise EditorFailure("systemd_user")
                    if local_request(record["port"], expected_credential, "/deployment-status")["sessions"]:
                        raise EditorFailure("sessions_active")
        if unit.exists():
            systemctl("disable", "--now", SERVICE)
            unit.unlink()
            systemctl("daemon-reload")
        prune_releases(root, keep=None)
        if legacy:
            prune_legacy_docker(root, allow_running=True)
        for name in ("native.json", "native.pending.json"):
            (root / name).unlink(missing_ok=True)
        write_atomic(receipt, digest)
    finally:
        marker.unlink(missing_ok=True)
    return {"removed": True}


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="galaris-exec editor")
    subcommands = parser.add_subparsers(dest="operation", required=True)
    install = subcommands.add_parser("install")
    install.add_argument("--upgrade", action="store_true")
    install.add_argument("--check", action="store_true")
    install.add_argument("--require-existing", action="store_true")
    install.add_argument("--restore-port", type=int)
    subcommands.add_parser("uninstall").add_argument("--force", action="store_true")
    serve = subcommands.add_parser("serve")
    serve.add_argument("--port", required=True, type=int)
    serve.add_argument("--version", required=True)
    args = parser.parse_args(argv)
    home = Path.home().resolve()
    root = home / ".galaris/code-editor"
    os.environ.setdefault("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
    try:
        if os.getuid() < 1000 or home.stat().st_uid != os.getuid():
            raise EditorFailure("account_home")
        if root.resolve() != root:
            raise EditorFailure("deployment_path")
        if args.operation == "serve":
            os.environ.update(CODE_ACCOUNT_HOME=str(home), CODE_STATE_ROOT=str(root / "state"),
                              CODE_TOKEN_FILE=str(root / "credential"), CODE_BIND_HOST="127.0.0.1", CODE_BIND_PORT=str(args.port),
                              CODE_EDITOR_VERSION=args.version, CODE_UPGRADE_LOCK_FILE=str(root / "upgrade-in-progress"),
                              CODE_EDITOR_DISTRIBUTION=str(Path(sys.argv[0]).resolve().parent / "vscode"))
            try:
                from runtime import main as serve_editor
            except ImportError as error:
                raise EditorFailure("editor_python_bundle") from error
            serve_editor()
        else:
            if args.operation == "install" and args.check and not root.exists():
                print(json.dumps({"managed": False, "update_required": False, "port": None}))
                return 0
            if args.operation == "uninstall" and not root.exists() and not unit_path(root).exists():
                print(json.dumps({"removed": False}))
                return 0
            private_directory(root)
            descriptor = os.open(root / "deploy.lock", os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW, 0o600)
            with os.fdopen(descriptor, "w") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                if args.operation == "uninstall":
                    print(json.dumps(uninstall(root, sys.stdin.readline(1024).strip(), force=args.force)))
                    return 0
                print(json.dumps(deploy(root, args)))
    except Exception as error:
        reason = error.reason if isinstance(error, EditorFailure) else "unknown"
        causes = []
        cause = error
        while cause is not None and len(causes) < 3:
            causes.append({"type": type(cause).__name__, "message": diagnostic_text(str(cause)),
                           "command": cause.diagnostic if isinstance(cause, EditorFailure) else None})
            cause = cause.__cause__
        print(json.dumps({"error": reason, "diagnostic": causes}))
        return 1
    return 0
