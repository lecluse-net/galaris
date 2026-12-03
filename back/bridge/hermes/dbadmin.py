"""Activate the bridge's compiled migration and credential reconciliation."""

from core import settings
from core.dbadmin import DbAdminRegistry


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_actions("bridge.hermes")
    registry.register_native_reconcilers(
        "bridge.hermes",
        protected_environment=lambda: {"ENCRYPTION_MASTER_KEY": settings.ENCRYPTION_MASTER_KEY},
    )
