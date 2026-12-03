"""Activate Calendar's Rust-owned function defaults in the transitional registry."""

from core.dbadmin import DbAdminRegistry


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_datasets("app.calendar")
