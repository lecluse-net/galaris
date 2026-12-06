"""Reconcile configured external editors after the deployed backend becomes ready.

This infrastructure CLI has no HTTP or agent-tool entry point. Initial installation
remains an explicit Console administration action; maintenance never changes access.
"""

import asyncio
import sys

from core.database import get_db_session, load_models
from core.update_diagnostics import record_update_failure


_RECOVERY_INSTRUCTIONS = {
    "editor_missing": "Open the SSH Console in Connections and choose Install or update galaris-exec "
        "to deploy the new version and preserve existing editor profiles.",
    "credential_missing": "Restore the managed editor credential on the Console SSH target from the existing installation's backup.",
    "sessions_active": "Save files and close all editor sessions for this SSH account, including hidden sessions.",
    "docker_missing": "Make Docker available on the configured SSH account's command PATH.",
    "docker_access": "Check that the configured SSH account can access its Docker daemon on the Console target.",
    "compose_unavailable": "Make Docker Compose available to the configured SSH account on the Console target.",
    "user_namespaces": "Check that the Console target allows Bubblewrap to create user namespaces.",
    "native_namespaces": "Correct the isolation failure reported for the Console SSH account.",
    "native_busy": "Let active Console operations finish or recover them before activating the new release.",
    "editor_shutdown": "Use the diagnostic to investigate the editor process that did not stop on the Console.",
    "legacy_python_missing": "Make the old uninstaller available to finish removing the previous deployment. "
        "The new galaris-exec runs independently.",
}


async def update_editors() -> bool:
    # Bootstrap mappers before importing composed application services, as in DbAdmin.
    load_models()
    from app.console import configured_external_editor_connections
    from bridge.code_server.deployment import EditorDeploymentError, update_connection_code_editor

    async with get_db_session():
        connections = await configured_external_editor_connections()
    succeeded = True
    for connection_id in connections:
        try:
            async with get_db_session():
                result = await update_connection_code_editor(connection_id)
            if result is None:
                sys.stdout.write(f"Code editor for Console connection {connection_id}: no managed galaris-exec editor service.\n")
                continue
            action = "verified" if result.already_installed else "updated"
            sys.stdout.write(f"Code editor for Console connection {connection_id}: {action} ({result.version}).\n")
        except Exception as error:
            # SSH/Docker exceptions can contain credentials or remote command output.
            # Report every failed target and still maintain the independent targets.
            succeeded = False
            diagnostic = record_update_failure(error, connection_id=connection_id,
                details=error.diagnostic if isinstance(error, EditorDeploymentError) else None)
            detail, reason = (f" {error}.", error.reason) if isinstance(error, EditorDeploymentError) else ("", "unknown")
            recovery = _RECOVERY_INSTRUCTIONS.get(reason, "Use the diagnostic to correct the failure on this Console target.")
            sys.stderr.write(
                f"Code editor for Console connection {connection_id}: update failed.{detail} "
                f"Diagnostic: {diagnostic or 'storage unavailable; see diagnostic above'}. "
                f"{recovery} Then rerun make update.\n"
            )
    return succeeded


def main() -> int:
    try:
        return 0 if asyncio.run(update_editors()) else 1
    except Exception as error:
        diagnostic = record_update_failure(error)
        sys.stderr.write("Unable to enumerate configured code editors; make update did not complete.\n")
        sys.stderr.write(f"Diagnostic: {diagnostic or 'storage unavailable; see diagnostic above'}.\n")
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
