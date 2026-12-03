"""Activate the Rust-owned Harness catalogue reconciliation."""

from core.dbadmin import DbAdminRegistry


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_reconcilers("app.harnesses")
