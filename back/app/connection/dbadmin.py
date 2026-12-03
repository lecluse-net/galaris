"""Activate the compiled migration of Connection function policies."""

from core.dbadmin import DbAdminRegistry


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_actions("app.connection")
