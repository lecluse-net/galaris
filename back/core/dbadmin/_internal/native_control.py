"""Transport for the packaged binary's local, database-free DbAdmin commands."""

import json
import subprocess

from core.update_diagnostics import diagnostic_text

from ..contracts import DbAdminFatalError
from .native_postgres import NATIVE_RUNTIME


def local_command(command: str, payload: dict[str, object] | None = None) -> bytes:
    try:
        if payload is None:
            output = subprocess.run(
                [NATIVE_RUNTIME, command], stdin=subprocess.DEVNULL, capture_output=True, timeout=5,
            )
        else:
            output = subprocess.run(
                [NATIVE_RUNTIME, command], input=(json.dumps(payload) + "\n").encode(),
                capture_output=True, timeout=5,
            )
    except (OSError, subprocess.SubprocessError) as exc:
        message = diagnostic_text(str(exc))
        stderr = diagnostic_text(exc.stderr.decode("utf-8", errors="replace")) if (
            isinstance(exc, subprocess.TimeoutExpired) and exc.stderr
        ) else ""
        raise DbAdminFatalError(f"Could not run packaged {command}: {message}\n{stderr}") from exc
    if output.returncode != 0:
        detail = diagnostic_text(output.stderr.decode("utf-8", errors="replace"))
        raise DbAdminFatalError(f"{command} exited with status {output.returncode}: {detail}")
    return output.stdout
