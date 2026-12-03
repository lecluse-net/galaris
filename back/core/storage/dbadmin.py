"""Activate the Rust-owned managed-volume maintenance contributions."""

from core.dbadmin import DbAdminRegistry


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_reconcilers("core.storage")
