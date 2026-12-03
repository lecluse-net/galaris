"""Activate the compiled Goal schema actions during hybrid DbAdmin bootstrap."""

from core.dbadmin import DbAdminRegistry


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_actions("app.goal")
