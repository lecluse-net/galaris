"""DbAdmin initialization and transitions owned by the agent domain."""

import os

from core.dbadmin import DbAdminRegistry


def _schedule_environment() -> dict[str, str]:
    zone = os.environ.get("TZ")
    return {"TZ": zone} if zone is not None else {}


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_reconcilers("app.agent", protected_environment=_schedule_environment)
    registry.register_native_actions("app.agent")
    from .html_migration import register_html_conversion
    register_html_conversion(registry)
