"""Exercise the low-level packaged Atlas command independently of DbAdmin."""

import json
from pathlib import Path

from core import settings
from core.dbadmin.contracts import DbAdminFatalError
from core.native_runtime import capture_native_command


async def run_atlas_probe(source_url: str, target_url: str) -> None:
    timeout = settings.DBADMIN_COMMAND_TIMEOUT_SECONDS
    payload = json.dumps({
        "source_url": source_url, "target_url": target_url, "phase": "plan",
        "timeout_ms": int(timeout * 1000),
    }).encode() + b"\n"
    code, stdout, stderr = await capture_native_command(
        Path("/usr/local/bin/galaris-runtime"), "dbadmin-atlas", payload,
        env={}, timeout=timeout + 5.0, termination_grace=2.0,
    )
    if code:
        raise DbAdminFatalError(f"Native Atlas probe exited {code}: {stderr.decode().strip()}")
    report = json.loads(stdout)
    if report["failure"] is not None:
        raise DbAdminFatalError(f'{report["failure"]}: {report["stderr"] or report["stdout"]}')
