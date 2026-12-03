"""Task data convergence contributions."""

from core.dbadmin import DbAdminRegistry
from .html_migration import register_html_conversion


def register_dbadmin(registry: DbAdminRegistry) -> None:
    if "app.task.editorial_html" in registry.native_action_keys("app.task"):
        registry.register_native_actions("app.task")
    else:
        register_html_conversion(registry)
