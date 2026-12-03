"""Activate the Rust-owned Dream maintenance contributions."""

from core.dbadmin import DbAdminRegistry


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_reconcilers("app.dream")


__all__ = ["register_dbadmin"]
