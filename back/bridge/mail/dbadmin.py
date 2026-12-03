"""Activate the compiled migrations for the outbound Mail journal."""

from core.dbadmin import DbAdminRegistry


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_actions("bridge.mail")
