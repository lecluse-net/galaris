"""Activate Rust-owned authorization contributions in the transitional registry."""

from core.dbadmin import DbAdminRegistry


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_datasets("core.authorize")
    registry.register_native_actions("core.authorize")
